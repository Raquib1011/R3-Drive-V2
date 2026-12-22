//! What can be done with the files of an open folder, the same on the PC and
//! the phone: play (with what comes next and its subtitles), look at photos,
//! text and PDFs, save, send, choose several, and continue watching.

use std::{
    collections::{BTreeSet, HashMap},
    time::Duration,
};

use leptos::{prelude::*, task::spawn_local};

use crate::{
    api::{self, call, ConnArgs, ConnPathArgs, Entry, NativePlayArgs, NoArgs, PlayItem, SaveArgs, SaveItem, SubFile, Watched},
    player::Playing,
    transfers::Transfers,
    util::{episode_after, join, natural_cmp, parent, same_series, subtitles_for, view_as, Kind, KindTile, Subtitle, ViewAs},
    viewer::Showing,
};

/// A film to go on with, on the first screen of a folder.
#[derive(Clone, PartialEq)]
pub struct Continue {
    pub path: String,
    /// Seconds; both 0 for an episode not started yet.
    pub pos: f64,
    pub dur: f64,
}

/// Shown at most.
const MAX_CONTINUE: usize = 6;
/// The phone gets this many films before and after the chosen one.
const AROUND: usize = 50;

/// All signals, so it is `Copy`.
#[derive(Clone, Copy)]
pub struct Library {
    /// The open folder's login.
    pub conn: RwSignal<Option<u64>>,
    /// Where to say what went wrong.
    pub problem: RwSignal<String>,
    /// Start of the links to previews; empty until known.
    previews: RwSignal<String>,
    pub watch: RwSignal<HashMap<String, Watched>>,
    pub cont: RwSignal<Vec<Continue>>,
    /// Files and folders chosen, by path (true: a folder).
    pub marked: RwSignal<BTreeSet<(String, bool)>>,
    /// Tapping chooses instead of opening.
    pub marking: RwSignal<bool>,
    pub viewer: RwSignal<Option<Showing>>,
    pub player: RwSignal<Option<Playing>>,
    /// There is another player to hand films to (on a PC: VLC).
    pub other_player: RwSignal<bool>,
    pub transfers: Transfers,
    mobile: bool,
}

impl Library {
    pub fn new(conn: RwSignal<Option<u64>>, problem: RwSignal<String>, mobile: bool) -> Self {
        let lib = Self {
            conn,
            problem,
            previews: RwSignal::new(String::new()),
            watch: RwSignal::new(HashMap::new()),
            cont: RwSignal::new(Vec::new()),
            marked: RwSignal::new(BTreeSet::new()),
            marking: RwSignal::new(false),
            viewer: RwSignal::new(None),
            player: RwSignal::new(None),
            other_player: RwSignal::new(false),
            transfers: Transfers::new(),
            mobile,
        };
        spawn_local(async move {
            lib.other_player.set(call("has_other_player", NoArgs {}).await.unwrap_or(false));
        });
        // The phone's player says how far it got.
        api::listen::<()>("watched", move |_| lib.refresh_watch());
        // Another folder, or none: start over.
        Effect::new(move |_| {
            let conn = lib.conn.get();
            lib.previews.set(String::new());
            lib.watch.set(HashMap::new());
            lib.cont.set(Vec::new());
            lib.clear_marks();
            lib.viewer.set(None);
            lib.player.set(None);
            let Some(conn_id) = conn else { return };
            spawn_local(async move {
                if let Ok(url) = call::<String>("previews", ConnArgs { conn_id }).await {
                    if lib.conn.get_untracked() == Some(conn_id) {
                        lib.previews.set(url);
                    }
                }
            });
            lib.refresh_watch();
        });
        lib
    }

    // ---------- opening ----------

    /// Plays or shows a file, with the others around it. False if this app
    /// can't (then it is saved instead).
    pub fn open(self, folder: &str, entries: &[Entry], name: &str) -> bool {
        if Kind::of(name, false).playable() {
            self.play(folder, entries, name);
            return true;
        }
        let Some(how) = view_as(name) else { return false };
        let Some(conn) = self.conn.get_untracked() else { return true };
        // Photos: swipe through all of the folder, in the order on screen.
        let names: Vec<String> = match how {
            ViewAs::Photo => entries
                .iter()
                .filter(|e| !e.is_dir && view_as(&e.name) == Some(ViewAs::Photo))
                .map(|e| e.name.clone())
                .collect(),
            _ => vec![name.to_string()],
        };
        let at = names.iter().position(|n| n == name).unwrap_or(0);
        self.viewer.set(Some(Showing { conn, how, folder: folder.to_string(), names, at }));
        true
    }

    fn play(self, folder: &str, entries: &[Entry], name: &str) {
        let Some(conn) = self.conn.get_untracked() else { return };
        let language = window().navigator().language().unwrap_or_default();
        let (mut items, mut at, music) = playlist(folder, entries, name, &language);
        if !self.mobile {
            self.player.set(Some(Playing { conn, items, at }));
            return;
        }
        let from = at.saturating_sub(AROUND);
        items = items.into_iter().skip(from).take(2 * AROUND + 1).collect();
        at -= from;
        spawn_local(async move {
            let args = NativePlayArgs { conn_id: conn, items, index: at, music };
            if let Err(e) = call::<()>("play_native", args).await {
                self.problem.set(e);
            }
        });
    }

    /// Plays a file from "Continue watching": looks up what is around it.
    pub fn play_path(self, path: String) {
        let Some(conn_id) = self.conn.get_untracked() else { return };
        spawn_local(async move {
            let folder = parent(&path).unwrap_or_default().to_string();
            match call::<Vec<Entry>>("list_dir", ConnPathArgs { conn_id, path: folder.clone() }).await {
                Ok(entries) if self.conn.get_untracked() == Some(conn_id) => {
                    self.play(&folder, &entries, path.rsplit('/').next().unwrap_or_default());
                }
                Ok(_) => {}
                Err(e) => self.problem.set(e),
            }
        });
    }

    /// VLC on a PC; on the phone, whichever app the person picks.
    pub fn open_elsewhere(self, path: String) {
        let Some(conn_id) = self.conn.get_untracked() else { return };
        spawn_local(async move {
            if let Err(e) = call::<()>("open_in_app", ConnPathArgs { conn_id, path }).await {
                self.problem.set(e);
            }
        });
    }

    // ---------- saving and sending ----------

    pub fn save(self, items: Vec<SaveItem>, folder: Option<String>) {
        let Some(conn_id) = self.conn.get_untracked() else { return };
        self.clear_marks();
        spawn_local(async move {
            if let Err(e) = call::<()>("save", SaveArgs { conn_id, items, folder }).await {
                self.problem.set(e);
            }
        });
    }

    /// Asks for files and sends them to the PC.
    pub fn send(self) {
        let Some(conn_id) = self.conn.get_untracked() else { return };
        spawn_local(async move {
            match call::<usize>("send_files", ConnArgs { conn_id }).await {
                Ok(0) => {}
                Ok(_) => self.transfers.shown.set(true),
                Err(e) => self.problem.set(e),
            }
        });
    }

    // ---------- choosing several ----------

    pub fn mark(self, path: String, is_dir: bool) {
        self.marking.set(true);
        self.marked.update(|m| {
            let key = (path, is_dir);
            if !m.remove(&key) {
                m.insert(key);
            }
        });
    }

    pub fn clear_marks(self) {
        self.marking.set(false);
        self.marked.set(BTreeSet::new());
    }

    pub fn is_marked(self, path: &str, is_dir: bool) -> bool {
        self.marked.with(|m| m.contains(&(path.to_string(), is_dir)))
    }

    pub fn marked_items(self) -> Vec<SaveItem> {
        self.marked.with_untracked(|m| m.iter().map(|(path, is_dir)| SaveItem { path: path.clone(), is_dir: *is_dir }).collect())
    }

    // ---------- continue watching ----------

    pub fn refresh_watch(self) {
        let Some(conn_id) = self.conn.get_untracked() else { return };
        spawn_local(async move {
            let Ok(list) = call::<Vec<Watched>>("watch_list", ConnArgs { conn_id }).await else { return };
            let current = move || self.conn.get_untracked() == Some(conn_id);
            if !current() {
                return;
            }
            let map: HashMap<String, Watched> = list.iter().map(|w| (w.path.clone(), w.clone())).collect();
            self.watch.set(map.clone());
            let mut cont: Vec<Continue> = Vec::new();
            let mut folders = BTreeSet::new();
            for w in &list {
                if cont.len() >= MAX_CONTINUE || folders.len() >= 2 * MAX_CONTINUE {
                    break;
                }
                let folder = parent(&w.path).unwrap_or_default().to_string();
                let latest_here = folders.insert(folder.clone());
                if !w.finished() {
                    cont.push(Continue { path: w.path.clone(), pos: w.pos, dur: w.dur });
                } else if latest_here {
                    // Watched to the end: the next episode, if there is one.
                    let args = ConnPathArgs { conn_id, path: folder.clone() };
                    let Ok(entries) = call::<Vec<Entry>>("list_dir", args).await else { continue };
                    let name = w.path.rsplit('/').next().unwrap_or_default();
                    let next = episode_after(name, &entries).map(|n| join(&folder, &n));
                    if let Some(path) = next.filter(|p| !map.contains_key(p)) {
                        cont.push(Continue { path, pos: 0.0, dur: 0.0 });
                    }
                }
            }
            if current() {
                self.cont.set(cont);
            }
        });
    }

    pub fn forget(self, path: String) {
        let Some(conn_id) = self.conn.get_untracked() else { return };
        self.cont.update(|c| c.retain(|x| x.path != path));
        spawn_local(async move {
            let _ = call::<()>("forget_watch", ConnPathArgs { conn_id, path }).await;
            self.refresh_watch();
        });
    }

    /// Link to a small picture of a file.
    fn preview(self, path: &str, version: u64) -> Option<String> {
        self.previews.with(|base| (!base.is_empty()).then(|| format!("{base}/{}?{version}", encode_path(path))))
    }
}

fn encode_path(path: &str) -> String {
    path.split('/').map(|p| String::from(js_sys::encode_uri_component(p))).collect::<Vec<_>>().join("/")
}

/// Everything of the same sort in the folder, in natural order, with
/// subtitles; where the chosen one is; and whether it is music. The first
/// subtitles are shown by themselves: those in this device's `language`,
/// else ones that don't say, else English.
fn playlist(folder: &str, entries: &[Entry], name: &str, language: &str) -> (Vec<PlayItem>, usize, bool) {
    let kind = Kind::of(name, false);
    let mut names: Vec<&str> =
        entries.iter().filter(|e| !e.is_dir && Kind::of(&e.name, false) == kind).map(|e| e.name.as_str()).collect();
    names.sort_by(|a, b| natural_cmp(a, b));
    if names.is_empty() {
        names.push(name);
    }
    let music = kind == Kind::Audio;
    let language = language.split('-').next().unwrap_or_default().to_lowercase();
    let wish = |s: &Subtitle| {
        let place = [language.as_str(), "", "en"].iter().position(|l| *l == s.lang).unwrap_or(3);
        (place, s.label.contains('('))
    };
    let items = names
        .iter()
        .enumerate()
        .map(|(i, n)| {
            let mut subs = subtitles_for(n, entries);
            subs.sort_by_key(wish);
            PlayItem {
                path: join(folder, n),
                subs: subs.into_iter().map(|s| SubFile { path: join(folder, &s.name), label: s.label, lang: s.lang }).collect(),
                // Songs follow each other; films only if they are episodes.
                then_next: names.get(i + 1).is_some_and(|next| music || same_series(n, next)),
            }
        })
        .collect();
    (items, names.iter().position(|n| *n == name).unwrap_or(0), music)
}

/// A file's picture: its icon, and over it a small preview once there is one.
#[component]
pub fn Thumb(lib: Library, path: String, kind: Kind, modified: Option<u64>) -> impl IntoView {
    if !matches!(kind, Kind::Video | Kind::Image) {
        return view! { <KindTile kind=kind /> }.into_any();
    }
    let failed = RwSignal::new(false);
    let loaded = RwSignal::new(false);
    let p = path.clone();
    let seen = move || lib.watch.with(|w| w.get(&p).map(|w| (w.finished(), w.pos / w.dur.max(1.0) * 100.0)));
    view! {
        <span class="thumb" class:loaded=move || loaded.get() aria-hidden="true">
            <KindTile kind=kind />
            {move || lib.preview(&path, modified.unwrap_or(0)).filter(|_| !failed.get()).map(|src| view! {
                <img src=src loading="lazy" decoding="async" alt="" draggable="false"
                    on:load=move |_| loaded.set(true) on:error=move |_| failed.set(true) />
            })}
            {move || seen().map(|(finished, percent)| if finished {
                view! { <span class="seen">"Watched"</span> }.into_any()
            } else {
                view! { <span class="so-far"><span style:width=format!("{percent}%")></span></span> }.into_any()
            })}
        </span>
    }
    .into_any()
}

/// "Continue watching", at the top of a shared folder.
#[component]
pub fn ContinueRow(lib: Library) -> impl IntoView {
    view! {
        <Show when=move || !lib.cont.with(Vec::is_empty)>
            <section class="cont" aria-label="Continue watching">
                <h2>"Continue watching"</h2>
                <div class="cont-row">
                    <For each=move || lib.cont.get() key=|c| (c.path.clone(), c.pos as u64) children=move |c| {
                        let name = c.path.rsplit('/').next().unwrap_or_default().to_string();
                        let kind = Kind::of(&name, false);
                        let (play, forget) = (c.path.clone(), c.path.clone());
                        let left = if c.dur > 0.0 {
                            format!("{} left", crate::util::time_left(c.dur - c.pos))
                        } else {
                            "Next episode".to_string()
                        };
                        view! {
                            <div class="cont-card">
                                <button class="cont-open" on:click=move |_| lib.play_path(play.clone())>
                                    <Thumb lib=lib path=c.path.clone() kind=kind modified=None />
                                    <span class="fname">{name.clone()}</span>
                                    <span class="fmeta">{left}</span>
                                </button>
                                {(c.dur > 0.0).then(|| view! {
                                    <button class="cont-x" title="Take off this list" aria-label=format!("Take {name} off this list")
                                        on:click=move |_| lib.forget(forget.clone())>
                                        <crate::util::Icon d=crate::util::icons::CLOSE />
                                    </button>
                                })}
                            </div>
                        }
                    } />
                </div>
            </section>
        </Show>
    }
}

/// Runs `f` when a press lasts half a second without moving away.
#[derive(Clone, Copy)]
pub struct LongPress {
    timer: StoredValue<Option<TimeoutHandle>>,
    from: StoredValue<(i32, i32)>,
    /// The press did its work: the click that ends it does nothing.
    fired: StoredValue<bool>,
}

impl LongPress {
    pub fn new() -> Self {
        Self { timer: StoredValue::new(None), from: StoredValue::new((0, 0)), fired: StoredValue::new(false) }
    }

    pub fn down(self, x: i32, y: i32, f: impl FnOnce() + 'static) {
        self.cancel();
        self.fired.set_value(false);
        self.from.set_value((x, y));
        let fire = move || {
            self.timer.set_value(None);
            self.fired.set_value(true);
            f();
        };
        self.timer.set_value(set_timeout_with_handle(fire, Duration::from_millis(500)).ok());
    }

    pub fn moved(self, x: i32, y: i32) {
        let (a, b) = self.from.get_value();
        if (x - a).abs() + (y - b).abs() > 12 {
            self.cancel();
        }
    }

    pub fn cancel(self) {
        if let Some(h) = self.timer.get_value() {
            h.clear();
        }
        self.timer.set_value(None);
    }

    pub fn took_the_click(self) -> bool {
        let fired = self.fired.get_value();
        self.fired.set_value(false);
        fired
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_playlist_is_the_same_sort_of_file_in_natural_order() {
        let e = |n: &str| Entry { name: n.into(), is_dir: false, size: 1, modified: None };
        let list = [e("E10.mkv"), e("E2.mkv"), e("E2.en.srt"), e("song.mp3"), e("E1.mkv"), e("Trailer.mkv"), e("E2.bn.srt")];
        let first = |lang: &str| playlist("", &list, "E2.mkv", lang).0[1].subs[0].label.clone();
        assert_eq!((first("bn-BD"), first("de")), ("Bengali".into(), "English".into()));
        let (items, at, music) = playlist("Show/S1", &list, "E2.mkv", "en-US");
        let paths: Vec<&str> = items.iter().map(|i| i.path.as_str()).collect();
        assert_eq!(paths, ["Show/S1/E1.mkv", "Show/S1/E2.mkv", "Show/S1/E10.mkv", "Show/S1/Trailer.mkv"]);
        assert_eq!((at, music), (1, false));
        assert_eq!(items[1].subs[0].path, "Show/S1/E2.en.srt");
        assert!(items[0].subs.is_empty());
        let follow: Vec<bool> = items.iter().map(|i| i.then_next).collect();
        assert_eq!(follow, [true, true, false, false]);
        assert!(playlist("", &list, "song.mp3", "").2);
    }
}
