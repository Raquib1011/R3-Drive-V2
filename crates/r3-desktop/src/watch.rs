//! How far each film was watched, so it can continue there. Kept only on
//! this device (`r3-data/watch.json`), never sent to anyone.

use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

/// Films remembered in all; the ones watched longest ago go first.
const KEEP: usize = 1000;
/// A few seconds in isn't "started".
const STARTED: f64 = 15.0;
/// Songs aren't remembered, audiobooks and long mixes are.
const LONG_AUDIO: f64 = 20.0 * 60.0;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
struct Seen {
    pos: f64,
    dur: f64,
    at: u64,
}

/// For the interface. `pos == dur`: watched to the end.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Watched {
    pub path: String,
    pub pos: f64,
    pub dur: f64,
    pub at: u64,
}

/// By shared folder (see `Conn::key`), then by path in it.
type Map = BTreeMap<String, BTreeMap<String, Seen>>;

pub struct Watch {
    file: PathBuf,
    map: Mutex<Map>,
}

/// The credits count as the end.
fn finished(pos: f64, dur: f64) -> bool {
    dur - pos < (dur * 0.05).clamp(10.0, 180.0)
}

impl Watch {
    pub fn load(data_dir: &std::path::Path) -> Self {
        let file = data_dir.join("watch.json");
        let map = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Self { file, map: Mutex::new(map) }
    }

    /// Playing `path` got to `pos` of `dur` seconds.
    pub fn note(&self, share: &str, path: &str, pos: f64, dur: f64, audio: bool) {
        if !pos.is_finite() || !dur.is_finite() || pos < 0.0 || dur < 30.0 || (audio && dur < LONG_AUDIO) {
            return;
        }
        let at = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        self.change(|map| {
            let films = map.entry(share.to_string()).or_default();
            if finished(pos, dur) {
                films.insert(path.to_string(), Seen { pos: dur, dur, at });
            } else if pos >= STARTED {
                films.insert(path.to_string(), Seen { pos, dur, at });
            } else if films.get(path).is_some_and(|s| s.pos < s.dur) {
                films.remove(path); // started over
            }
            while map.values().map(BTreeMap::len).sum::<usize>() > KEEP {
                let oldest = map
                    .iter()
                    .flat_map(|(s, films)| films.iter().map(move |(p, seen)| (seen.at, s.clone(), p.clone())))
                    .min();
                let Some((_, s, p)) = oldest else { break };
                map.get_mut(&s).map(|films| films.remove(&p));
            }
        });
    }

    pub fn forget(&self, share: &str, path: &str) {
        self.change(|map| {
            map.get_mut(share).map(|films| films.remove(path));
        });
    }

    fn change(&self, f: impl FnOnce(&mut Map)) {
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut map);
        map.retain(|_, films| !films.is_empty());
        // Whole or not at all. Not being able to save it is no reason to
        // stop a film.
        let temp = self.file.with_extension("json.new");
        if let Ok(json) = serde_json::to_vec(&*map) {
            let _ = std::fs::write(&temp, json).and_then(|_| std::fs::rename(&temp, &self.file));
        }
    }

    /// What was watched in a shared folder, latest first.
    pub fn list(&self, share: &str) -> Vec<Watched> {
        let map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        let mut list: Vec<Watched> = map
            .get(share)
            .into_iter()
            .flatten()
            .map(|(path, s)| Watched { path: path.clone(), pos: s.pos, dur: s.dur, at: s.at })
            .collect();
        list.sort_by(|a, b| b.at.cmp(&a.at));
        list
    }

    /// Where to continue, in seconds (0 for the start). The PC's window
    /// reads it from `list`.
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub fn position(&self, share: &str, path: &str) -> f64 {
        let map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        map.get(share).and_then(|films| films.get(path)).filter(|s| s.pos < s.dur).map_or(0.0, |s| s.pos)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembers_where_a_film_was_left() {
        let tmp = tempfile::tempdir_in(crate::test_dir()).unwrap();
        let w = Watch::load(tmp.path());
        w.note("pc/films", "a.mkv", 5.0, 6000.0, false);
        assert!(w.list("pc/films").is_empty()); // barely started
        w.note("pc/films", "a.mkv", 1200.0, 6000.0, false);
        w.note("pc/films", "song.mp3", 100.0, 200.0, true);
        w.note("pc/films", "book.mp3", 100.0, 9000.0, true);
        w.note("pc/films", "bad.mkv", f64::NAN, 6000.0, false);
        // Read back from the file, as after a restart.
        let w = Watch::load(tmp.path());
        assert_eq!(w.position("pc/films", "a.mkv"), 1200.0);
        assert_eq!(w.position("pc/films", "book.mp3"), 100.0);
        assert_eq!(w.position("other pc/films", "a.mkv"), 0.0);
        assert_eq!(w.list("pc/films").len(), 2);
        // In the credits: watched, and it starts from the beginning again.
        w.note("pc/films", "a.mkv", 5900.0, 6000.0, false);
        assert_eq!(w.position("pc/films", "a.mkv"), 0.0);
        assert!(w.list("pc/films").iter().any(|f| f.path == "a.mkv" && f.pos == f.dur));
        // Opening a watched film for a moment doesn't lose that.
        w.note("pc/films", "a.mkv", 3.0, 6000.0, false);
        assert_eq!(w.list("pc/films").len(), 2);
        w.forget("pc/films", "a.mkv");
        w.forget("pc/films", "book.mp3");
        assert!(w.list("pc/films").is_empty());
    }

    #[test]
    fn keeps_a_bounded_list() {
        let tmp = tempfile::tempdir_in(crate::test_dir()).unwrap();
        let w = Watch::load(tmp.path());
        {
            let mut map = w.map.lock().unwrap();
            let films = map.entry("s".into()).or_default();
            for i in 0..KEEP as u64 {
                films.insert(format!("{i}.mkv"), Seen { pos: 50.0, dur: 6000.0, at: i });
            }
        }
        w.note("s", "new.mkv", 50.0, 6000.0, false);
        let list = w.list("s");
        assert_eq!((list.len(), list[0].path.as_str()), (KEEP, "new.mkv"));
        assert!(!list.iter().any(|f| f.path == "0.mkv"));
    }
}
