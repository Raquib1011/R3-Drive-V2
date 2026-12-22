//! "Who's here": which devices are using the shares right now, for the
//! sharing PC's own screen.
//!
//! - Kept in memory only: never saved, logged or sent over the network.
//!   The desktop app reads it through a local command.
//! - Records only what a device did after its session was checked:
//!   its IP, the share, what it opened, and when.
//! - Holds no tokens, passwords or device names.
//! - An entry ends when the device logs out, or after `IDLE` without a request
//!   (which is also how an expired session drops out: its requests fail, so it
//!   goes idle).

use std::{
    collections::HashMap,
    net::IpAddr,
    sync::Mutex,
    time::{Duration, Instant},
};

use serde::Serialize;
use uuid::Uuid;

/// A device that made no request for this long is no longer listed.
pub const IDLE: Duration = Duration::from_secs(2 * 60);
/// At most this many devices and shares at once; the least recent go first.
pub const MAX_ENTRIES: usize = 256;
/// Longest folder path or file name kept, in characters.
pub const MAX_TEXT: usize = 160;

/// What a device did last.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Doing {
    /// Listed a folder: `path` inside the share, "" for its top.
    Browsing { path: String },
    /// Read a file (playing or saving it): its name.
    File { name: String },
    /// Sent a file to this PC: its name.
    Sending { name: String },
}

impl Doing {
    pub fn browsing(path: &str) -> Self {
        Self::Browsing { path: tidy(path.trim_matches('/')) }
    }

    pub fn file(path: &str) -> Self {
        let name = path.trim_end_matches('/').rsplit('/').next().unwrap_or_default();
        Self::File { name: tidy(name) }
    }

    pub fn sending(name: &str) -> Self {
        Self::Sending { name: tidy(name) }
    }
}

/// Characters that flip the direction text is shown in: a name could use
/// them to look like something else.
fn is_direction_mark(c: char) -> bool {
    matches!(c, '\u{200E}' | '\u{200F}' | '\u{061C}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// No control or direction characters, and at most `MAX_TEXT` characters
/// (with "…").
fn tidy(s: &str) -> String {
    let clean: String = s.chars().filter(|c| !c.is_control() && !is_direction_mark(*c)).collect();
    if clean.chars().count() <= MAX_TEXT {
        clean
    } else {
        let mut cut: String = clean.chars().take(MAX_TEXT - 1).collect();
        cut.push('…');
        cut
    }
}

/// One device using one share.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Visitor {
    pub ip: IpAddr,
    pub share_id: Uuid,
    pub doing: Doing,
    /// Seconds since its last request.
    pub idle_secs: u64,
}

#[derive(Default)]
pub struct Activity {
    seen: Mutex<HashMap<(IpAddr, Uuid), (Doing, Instant)>>,
}

impl Activity {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<(IpAddr, Uuid), (Doing, Instant)>> {
        self.seen.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Notes a checked request from `ip` in `share_id`.
    pub fn record(&self, ip: IpAddr, share_id: Uuid, doing: Doing, now: Instant) {
        let mut seen = self.lock();
        if !seen.contains_key(&(ip, share_id)) && seen.len() >= MAX_ENTRIES {
            seen.retain(|_, (_, at)| now.saturating_duration_since(*at) < IDLE);
            if seen.len() >= MAX_ENTRIES {
                if let Some(oldest) = seen.iter().min_by_key(|(_, (_, at))| *at).map(|(k, _)| *k) {
                    seen.remove(&oldest);
                }
            }
        }
        seen.insert((ip, share_id), (doing, now));
    }

    /// Forgets everyone in a share (it was removed, or closed to them).
    pub fn end_share(&self, share_id: Uuid) {
        self.lock().retain(|(_, id), _| *id != share_id);
    }

    /// The device logged out of the share.
    pub fn end(&self, ip: IpAddr, share_id: Uuid) {
        self.lock().remove(&(ip, share_id));
    }

    /// Who is here now, most recent first. Forgets idle devices.
    pub fn now(&self, now: Instant) -> Vec<Visitor> {
        let mut seen = self.lock();
        seen.retain(|_, (_, at)| now.saturating_duration_since(*at) < IDLE);
        let mut list: Vec<Visitor> = seen
            .iter()
            .map(|((ip, share_id), (doing, at))| Visitor {
                ip: *ip,
                share_id: *share_id,
                doing: doing.clone(),
                idle_secs: now.saturating_duration_since(*at).as_secs(),
            })
            .collect();
        list.sort_by(|a, b| a.idle_secs.cmp(&b.idle_secs).then_with(|| a.ip.cmp(&b.ip)));
        list
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(last: u8) -> IpAddr {
        IpAddr::from([192, 168, 1, last])
    }

    #[test]
    fn a_device_is_listed_until_two_minutes_idle() {
        let a = Activity::default();
        let share = Uuid::new_v4();
        let t0 = Instant::now();
        a.record(ip(5), share, Doing::browsing("/Marvel/"), t0);
        let list = a.now(t0 + Duration::from_secs(30));
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].doing, Doing::Browsing { path: "Marvel".into() });
        assert_eq!(list[0].idle_secs, 30);
        assert!(a.now(t0 + IDLE).is_empty());
    }

    #[test]
    fn each_device_and_share_is_one_entry_with_its_latest_action() {
        let a = Activity::default();
        let (s1, s2) = (Uuid::new_v4(), Uuid::new_v4());
        let t0 = Instant::now();
        a.record(ip(5), s1, Doing::browsing(""), t0);
        a.record(ip(5), s1, Doing::file("Marvel/Thunderbolts.mkv"), t0 + Duration::from_secs(5));
        a.record(ip(5), s2, Doing::browsing(""), t0 + Duration::from_secs(1));
        a.record(ip(9), s1, Doing::browsing(""), t0 + Duration::from_secs(2));
        let list = a.now(t0 + Duration::from_secs(6));
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].doing, Doing::File { name: "Thunderbolts.mkv".into() });
        a.end(ip(5), s1);
        assert_eq!(a.now(t0 + Duration::from_secs(6)).len(), 2);
    }

    #[test]
    fn the_list_stays_small_and_clean() {
        let a = Activity::default();
        let share = Uuid::new_v4();
        let t0 = Instant::now();
        for i in 0..(MAX_ENTRIES as u32 + 20) {
            let ip = IpAddr::from((0x0A00_0000 + i).to_be_bytes());
            a.record(ip, share, Doing::browsing(""), t0 + Duration::from_millis(i as u64));
        }
        let list = a.now(t0 + Duration::from_secs(1));
        assert_eq!(list.len(), MAX_ENTRIES);
        // The newest stayed, the oldest went.
        assert!(list.iter().any(|v| v.ip == IpAddr::from((0x0A00_0000 + MAX_ENTRIES as u32 + 19).to_be_bytes())));
        assert!(!list.iter().any(|v| v.ip == IpAddr::from(0x0A00_0000u32.to_be_bytes())));

        let long = format!("bad\u{7}\u{202e}{}", "x".repeat(400));
        let Doing::File { name } = Doing::file(&long) else { panic!() };
        assert_eq!(name.chars().count(), MAX_TEXT);
        assert!(name.ends_with('…') && !name.contains('\u{7}') && !name.contains('\u{202e}'));
    }
}
