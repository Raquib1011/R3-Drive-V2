//! Small shared pieces: formatting, icons and the fingerprint grid.

use leptos::prelude::*;

use crate::api::Entry;

/// The folder above ("" is the shared folder itself, which has none).
pub fn parent(path: &str) -> Option<&str> {
    (!path.is_empty()).then(|| path.rsplit_once('/').map_or("", |(above, _)| above))
}

/// The folders passed through on the way to the open one, as last seen. Going
/// back shows them at once, without waiting for a PC that may be gone.
#[derive(Default)]
pub struct Trail(Vec<(String, Vec<Entry>)>);

impl Trail {
    /// Notes the folder now open; only it and those above it are kept.
    pub fn enter(&mut self, path: &str, entries: Vec<Entry>) {
        let above = |p: &str| p.is_empty() || path.strip_prefix(p).is_some_and(|rest| rest.starts_with('/'));
        self.0.retain(|(p, _)| p != path && above(p));
        self.0.push((path.to_string(), entries));
    }

    pub fn get(&self, path: &str) -> Option<Vec<Entry>> {
        self.0.iter().find(|(p, _)| p == path).map(|(_, e)| e.clone())
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }
}

/// A name inside a folder ("" is the shared folder itself).
pub fn join(folder: &str, name: &str) -> String {
    if folder.is_empty() { name.to_string() } else { format!("{folder}/{name}") }
}

/// "Can't reach ...: timed out" and the like: the PC never answered.
pub fn unreachable(msg: &str) -> bool {
    let m = msg.to_lowercase();
    // "not permitted": Android blocking the local network for this app.
    ["timed out", "refused", "unreachable", "no route", "network error", "not permitted", "permission denied"]
        .iter()
        .any(|s| m.contains(s))
}

/// The PC answered, but this device is no longer logged in to the folder.
pub fn logged_out(msg: &str) -> bool {
    let m = msg.to_lowercase();
    m.contains("not logged in") || m.contains("session expired")
}

/// Said when a PC that was open stops answering.
pub const PC_GONE: &str = "The PC stopped sharing, or one of you left the Wi-Fi. Open it again when it's back.";
/// Said when the PC ended the login (sharing was restarted or changed).
pub const LOGGED_OUT: &str = "This folder was closed on the PC. Enter its password to open it again.";

pub fn human(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = bytes as f64;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 { format!("{bytes} B") } else { format!("{v:.1} {}", UNITS[i]) }
}

/// "9 Dec 2026, 19:13" in local time.
pub fn when(secs: Option<u64>) -> String {
    let Some(secs) = secs else { return String::new() };
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let d = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(secs as f64 * 1000.0));
    format!(
        "{} {} {}, {:02}:{:02}",
        d.get_date(),
        MONTHS[d.get_month() as usize % 12],
        d.get_full_year(),
        d.get_hours(),
        d.get_minutes()
    )
}

/// Strips quotes that Windows' "Copy as path" adds.
pub fn clean_path(s: &str) -> String {
    s.trim().trim_matches('"').to_string()
}

/// Adds a pointer to the firewall script when a PC can't be reached.
pub fn with_hint(msg: String) -> String {
    let lower = msg.to_lowercase();
    if lower.contains("timed out") || lower.contains("refused") {
        format!("{msg}\nOn the sharing PC, run Allow-LAN-Access.cmd once and check that sharing is on.")
    } else {
        msg
    }
}

/// Seconds as m:ss, for countdowns ("4:05").
pub fn clock(secs: u64) -> String {
    format!("{}:{:02}", secs / 60, secs % 60)
}

/// Seconds as m:ss or h:mm:ss, for a place in a film ("1:04:05").
pub fn clock_long(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    if s < 3600 { clock(s) } else { format!("{}:{:02}:{:02}", s / 3600, s % 3600 / 60, s % 60) }
}

/// Roughly how long is left, in words ("about 3 min").
pub fn time_left(secs: f64) -> String {
    let s = secs.max(0.0).round() as u64;
    if s < 60 {
        "under a minute".into()
    } else if s < 3600 {
        format!("{} min", (s + 30) / 60)
    } else {
        format!("{} h {} min", s / 3600, (s % 3600) / 60)
    }
}

/// Shortens a long path in the middle, keeping its start and more of its
/// end (the folder's own name): `F:\Media\…\Avatar Seven Havens S01`.
pub fn middle_ellipsis(s: &str, max: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max || max < 5 {
        return s.to_string();
    }
    let keep = max - 1;
    let head = keep * 2 / 5;
    let tail = keep - head;
    let mut out: String = chars[..head].iter().collect();
    out.push('…');
    out.extend(&chars[chars.len() - tail..]);
    out
}

// ---------- folder colours ----------

/// A shared folder's colour, 1 to 6 (CSS classes `.fc1` to `.fc6`): the first
/// byte of the share's id, modulo 6. The sharing PC and every device that
/// connects work it out from the id they already have, so a folder has the
/// same colour everywhere without anything new on the network.
pub fn folder_colour(id: &str) -> u8 {
    let first: String = id.trim().chars().take(2).collect();
    u8::from_str_radix(&first, 16).map(|b| b % 6 + 1).unwrap_or(1)
}

/// `fc1` to `fc6`: sets `--fc` (the colour) and `--fc-edge` (its edge).
pub fn folder_class(id: &str) -> String {
    format!("fc{}", folder_colour(id))
}

// ---------- file types ----------

/// What a file is, for its icon tile and for whether it can be played.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Folder,
    Video,
    Image,
    Audio,
    Text,
    Other,
}

const VIDEO_EXT: &[&str] = &[
    "mp4", "m4v", "webm", "mov", "mkv", "avi", "wmv", "flv", "ts", "m2ts", "mts", "mpg", "mpeg", "3gp", "ogv",
];
const AUDIO_EXT: &[&str] = &["mp3", "m4a", "aac", "ogg", "oga", "opus", "wav", "flac", "wma", "alac", "aiff"];
const IMAGE_EXT: &[&str] = &["jpg", "jpeg", "png", "gif", "webp", "bmp", "heic", "heif", "avif", "tif", "tiff"];
const TEXT_EXT: &[&str] = &[
    "txt", "md", "srt", "ass", "ssa", "vtt", "sub", "nfo", "log", "csv", "json", "xml", "ini", "cfg", "yaml", "yml",
    "toml", "html", "css", "js", "rs", "py", "c", "cpp", "h", "java", "kt", "sh", "bat", "cmd", "ps1", "pdf", "doc", "docx",
    "odt", "rtf",
];
/// Documents that aren't plain text.
const NOT_PLAIN: &[&str] = &["pdf", "doc", "docx", "odt", "rtf"];
const SUBTITLE_EXT: &[&str] = &["srt", "vtt", "ass", "ssa"];

fn ext(name: &str) -> String {
    name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default()
}

/// How the app shows a file itself, without saving it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewAs {
    Photo,
    Text,
    Pdf,
}

pub fn view_as(name: &str) -> Option<ViewAs> {
    let ext = ext(name);
    match Kind::of(name, false) {
        Kind::Image => Some(ViewAs::Photo),
        Kind::Text if ext == "pdf" => Some(ViewAs::Pdf),
        Kind::Text if !NOT_PLAIN.contains(&ext.as_str()) => Some(ViewAs::Text),
        _ => None,
    }
}

// ---------- order ----------

#[derive(Clone, Copy, PartialEq)]
pub enum Sort {
    Name,
    Size,
    Newest,
}

impl Sort {
    pub fn from_value(v: &str) -> Self {
        match v {
            "size" => Sort::Size,
            "newest" => Sort::Newest,
            _ => Sort::Name,
        }
    }
}

/// Letters and numbers in turn: "E10" is "E", 10.
fn parts(s: &str) -> Vec<Result<u64, String>> {
    let mut out: Vec<Result<u64, String>> = Vec::new();
    for c in s.chars().flat_map(char::to_lowercase) {
        match (c.to_digit(10), out.last_mut()) {
            (Some(d), Some(Ok(n))) => *n = n.saturating_mul(10).saturating_add(d as u64),
            (Some(d), _) => out.push(Ok(d as u64)),
            (None, Some(Err(t))) => t.push(c),
            (None, _) => out.push(Err(c.to_string())),
        }
    }
    out
}

/// The order people expect: "Episode 2" before "Episode 10".
pub fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    parts(a).cmp(&parts(b)).then_with(|| a.cmp(b))
}

/// Is `next` a later one of the same series? Up to the first difference the
/// names are the same, and that difference is a bigger number.
pub fn same_series(name: &str, next: &str) -> bool {
    let (a, b) = (parts(name), parts(next));
    match a.iter().zip(&b).find(|(x, y)| x != y) {
        Some((Ok(x), Ok(y))) => x < y,
        _ => false,
    }
}

/// The episode that comes after this one in its folder.
pub fn episode_after(name: &str, entries: &[Entry]) -> Option<String> {
    entries
        .iter()
        .filter(|e| !e.is_dir && Kind::of(&e.name, false) == Kind::Video && same_series(name, &e.name))
        .map(|e| e.name.clone())
        .min_by(|a, b| natural_cmp(a, b))
}

/// A folder's entries: folders first, then in this order, only those whose
/// name contains `filter`.
pub fn arrange(entries: &[Entry], filter: &str, sort: Sort) -> Vec<Entry> {
    let filter = filter.trim().to_lowercase();
    let mut list: Vec<Entry> =
        entries.iter().filter(|e| filter.is_empty() || e.name.to_lowercase().contains(&filter)).cloned().collect();
    list.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| match sort {
                Sort::Name => std::cmp::Ordering::Equal,
                Sort::Size => b.size.cmp(&a.size),
                Sort::Newest => b.modified.cmp(&a.modified),
            })
            .then_with(|| natural_cmp(&a.name, &b.name))
    });
    list
}

// ---------- subtitles ----------

/// A subtitle file that belongs to a film.
#[derive(Clone, Debug, PartialEq)]
pub struct Subtitle {
    pub name: String,
    pub label: String,
    /// "en", if the name says so.
    pub lang: String,
}

const LANGUAGES: &[(&str, &str, &str)] = &[
    ("en", "eng", "English"), ("es", "spa", "Spanish"), ("fr", "fre", "French"), ("de", "ger", "German"),
    ("it", "ita", "Italian"), ("pt", "por", "Portuguese"), ("nl", "dut", "Dutch"), ("sv", "swe", "Swedish"),
    ("pl", "pol", "Polish"), ("ru", "rus", "Russian"), ("uk", "ukr", "Ukrainian"), ("tr", "tur", "Turkish"),
    ("ar", "ara", "Arabic"), ("fa", "per", "Persian"), ("hi", "hin", "Hindi"), ("bn", "ben", "Bengali"),
    ("ur", "urd", "Urdu"), ("ta", "tam", "Tamil"), ("id", "ind", "Indonesian"), ("ms", "may", "Malay"),
    ("vi", "vie", "Vietnamese"), ("th", "tha", "Thai"), ("ja", "jpn", "Japanese"), ("ko", "kor", "Korean"),
    ("zh", "chi", "Chinese"),
];

/// "s02e05" in a name.
fn episode_tag(name: &str) -> Option<(u64, u64)> {
    parts(name).windows(4).find_map(|w| match w {
        [Err(s), Ok(season), Err(e), Ok(episode)] if s.ends_with('s') && e == "e" => Some((*season, *episode)),
        _ => None,
    })
}

/// The subtitle files in the folder that belong to a film: the same name
/// (with a language after it), or the same episode.
pub fn subtitles_for(film: &str, entries: &[Entry]) -> Vec<Subtitle> {
    let stem = |n: &str| n.rsplit_once('.').map_or(n, |(s, _)| s).to_lowercase();
    let film_stem = stem(film);
    let tag = episode_tag(film);
    let mut list: Vec<Subtitle> = entries
        .iter()
        .filter(|e| !e.is_dir && SUBTITLE_EXT.contains(&ext(&e.name).as_str()))
        .filter_map(|e| {
            let s = stem(&e.name);
            let rest = match s.strip_prefix(&film_stem) {
                Some(rest) if rest.chars().next().is_none_or(|c| !c.is_alphanumeric()) => rest.to_string(),
                _ if tag.is_some() && tag == episode_tag(&e.name) => {
                    s.rsplit_once(['.', '_']).map(|(_, last)| last.to_string()).unwrap_or_default()
                }
                _ => return None,
            };
            let words: Vec<&str> = rest.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
            let known = LANGUAGES.iter().find(|(a, b, n)| words.iter().any(|w| w == a || w == b || n.eq_ignore_ascii_case(w)));
            let extra = ["forced", "sdh"].iter().find(|x| words.contains(x));
            let label = known.map_or("Subtitles", |l| l.2).to_string();
            let label = extra.map_or(label.clone(), |x| format!("{label} ({x})"));
            Some(Subtitle { name: e.name.clone(), label, lang: known.map_or("", |l| l.0).to_string() })
        })
        .collect();
    list.sort_by(|a, b| natural_cmp(&a.name, &b.name));
    // Two with the same label: tell them apart.
    for i in 1..list.len() {
        let same = list[..i].iter().filter(|s| s.label.split(" #").next() == Some(list[i].label.as_str())).count();
        if same > 0 {
            list[i].label = format!("{} #{}", list[i].label, same + 1);
        }
    }
    list
}

impl Kind {
    pub fn of(name: &str, is_dir: bool) -> Self {
        if is_dir {
            return Kind::Folder;
        }
        let ext = ext(name);
        let is = |list: &[&str]| list.contains(&ext.as_str());
        if is(VIDEO_EXT) {
            Kind::Video
        } else if is(AUDIO_EXT) {
            Kind::Audio
        } else if is(IMAGE_EXT) {
            Kind::Image
        } else if is(TEXT_EXT) {
            Kind::Text
        } else {
            Kind::Other
        }
    }

    /// Video and sound can be streamed (Play).
    pub fn playable(self) -> bool {
        matches!(self, Kind::Video | Kind::Audio)
    }

    pub fn icon(self) -> &'static str {
        match self {
            Kind::Folder => icons::FOLDER,
            Kind::Video => icons::VIDEO,
            Kind::Image => icons::IMAGE,
            Kind::Audio => icons::AUDIO,
            Kind::Text => icons::TEXT,
            Kind::Other => icons::FILE,
        }
    }

    /// CSS class of its icon tile (style.css: `.tile.t-*`).
    pub fn class(self) -> &'static str {
        match self {
            Kind::Folder => "t-folder",
            Kind::Video => "t-video",
            Kind::Image => "t-image",
            Kind::Audio => "t-audio",
            Kind::Text => "t-text",
            Kind::Other => "t-other",
        }
    }
}

/// The coloured square with a file's type icon.
#[component]
pub fn KindTile(kind: Kind) -> impl IntoView {
    view! { <span class=format!("tile {}", kind.class()) aria-hidden="true"><Icon d=kind.icon() /></span> }
}

// ---------- icons (fixed SVG markup, never user data) ----------

/// 24px line icons, drawn with a 2px stroke (style.css `svg`).
pub mod icons {
    pub const SHARE: &str = r#"<path d="M12 15V4m0 0L8 8m4-4 4 4M5 14v4a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2v-4"/>"#;
    pub const PC: &str = r#"<path d="M4 5h16v11H4zM9 20h6M12 16v4"/>"#;
    pub const FOLDER: &str = r#"<path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/>"#;
    pub const FILE: &str = r#"<path d="M6 3h8l4 4v14H6zM14 3v4h4"/>"#;
    pub const VIDEO: &str = r#"<path d="M4 4h16v16H4zM8 4v16M16 4v16M4 9h4M4 15h4M16 9h4M16 15h4"/>"#;
    pub const AUDIO: &str = r#"<path d="M9 18V5l11-2v13"/><circle cx="6" cy="18" r="3"/><circle cx="17" cy="16" r="3"/>"#;
    pub const IMAGE: &str = r#"<path d="M4 5h16v14H4zM4 16l5-5 4 4 3-3 4 4"/>"#;
    pub const TEXT: &str = r#"<path d="M4 6h16v12H4zM7 11h4M13 11h4M7 14h7"/>"#;
    pub const UP: &str = r#"<path d="M12 19V6m-5 5l5-5 5 5"/>"#;
    pub const CLOSE: &str = r#"<path d="M6 6l12 12M18 6L6 18"/>"#;
    pub const PLUS: &str = r#"<path d="M12 5v14M5 12h14"/>"#;
    pub const MINUS: &str = r#"<path d="M5 12h14"/>"#;
    pub const FORWARD: &str = r#"<path d="M9 6l6 6-6 6"/>"#;
    pub const PREVIOUS: &str = r#"<path d="M18 6v12l-9-6zM6 6v12"/>"#;
    pub const NEXT: &str = r#"<path d="M6 6v12l9-6zM18 6v12"/>"#;
    pub const CHECK: &str = r#"<path d="M5 12.5l4.5 4.5L19 7.5"/>"#;
    pub const REFRESH: &str = r#"<path d="M19 12a7 7 0 1 1-2.05-4.95M19 5v4h-4"/>"#;
    pub const SIGNAL: &str = r#"<path d="M5 12.5a7 7 0 0 1 14 0M8 12.5a4 4 0 0 1 8 0"/><circle cx="12" cy="12.5" r="1.2"/>"#;
    pub const BACK: &str = r#"<path d="M15 6l-6 6 6 6"/>"#;
    pub const DOWNLOAD: &str = r#"<path d="M12 4v11m0 0-4-4m4 4 4-4M5 20h14"/>"#;
    pub const SCAN: &str = r#"<path d="M4 8V4h4M16 4h4v4M20 16v4h-4M8 20H4v-4M8 8h3v3H8zM13 13h3v3h-3z"/>"#;
    pub const PLAY: &str = r#"<path d="M8 5v14l11-7z"/>"#;
    pub const OPEN_APP: &str = r#"<path d="M14 4h6v6M20 4l-9 9M18 14v5H5V6h5"/>"#;
    pub const SEARCH: &str = r#"<path d="M11 18a7 7 0 1 0 0-14 7 7 0 0 0 0 14zM20 20l-4-4"/>"#;
    pub const EYE: &str = r#"<path d="M2.5 12S6 5.5 12 5.5 21.5 12 21.5 12 18 18.5 12 18.5 2.5 12 2.5 12z"/><circle cx="12" cy="12" r="3"/>"#;
    pub const EYE_OFF: &str = r#"<path d="M4 4l16 16M10 6a9.5 9.5 0 0 1 2-.5c6 0 9.5 6.5 9.5 6.5a17 17 0 0 1-2.6 3.4M6.6 6.6A17 17 0 0 0 2.5 12S6 18.5 12 18.5a9 9 0 0 0 4.4-1.1M9.9 9.9a3 3 0 0 0 4.2 4.2"/>"#;
    pub const GRID: &str = r#"<path d="M4 4h7v7H4zM13 4h7v7h-7zM4 13h7v7H4zM13 13h7v7h-7z"/>"#;
    pub const LIST: &str = r#"<path d="M8 6h12M8 12h12M8 18h12M4 6h.01M4 12h.01M4 18h.01"/>"#;
    pub const EDIT: &str = r#"<path d="M4 20h4L19 9l-4-4L4 16zM13.5 6.5l4 4"/>"#;
    pub const WIFI: &str = r#"<path d="M3.5 9.5a12 12 0 0 1 17 0M6.5 12.8a7.5 7.5 0 0 1 11 0M9.5 16a3.2 3.2 0 0 1 5 0"/><circle cx="12" cy="19" r="1"/>"#;
}

#[component]
pub fn Icon(d: &'static str) -> impl IntoView {
    view! { <svg viewBox="0 0 24 24" inner_html=d></svg> }
}

/// The certificate fingerprint as an 8x4 grid of tiles. Both PCs show the
/// same grid, so people compare it tile by tile.
#[component]
pub fn Fingerprint(#[prop(into)] fp: Signal<String>) -> impl IntoView {
    view! {
        <div class="fp-grid" aria-label=move || format!("Fingerprint {}", fp.get())>
            {move || fp.get().split(':').map(|b| view! { <span>{b.to_string()}</span> }).collect_view()}
        </div>
    }
}

/// A password box with a key that shows or hides what was typed. The text
/// stays in this signal only: it is never saved or logged.
#[component]
pub fn PasswordInput(
    value: RwSignal<String>,
    #[prop(into)] placeholder: Signal<String>,
    #[prop(into)] label: String,
    #[prop(optional)] node_ref: Option<NodeRef<leptos::html::Input>>,
    #[prop(optional, into)] autocomplete: Option<String>,
) -> impl IntoView {
    let shown = RwSignal::new(false);
    let node_ref = node_ref.unwrap_or_default();
    // Shown as text, a phone keyboard must not learn or correct it.
    Effect::new(move |_| {
        if let Some(el) = node_ref.get() {
            let _ = el.set_attribute("autocorrect", "off");
        }
    });
    view! {
        <div class="pw-field">
            <input type=move || if shown.get() { "text" } else { "password" }
                node_ref=node_ref
                autocomplete=autocomplete.unwrap_or_else(|| "off".into())
                spellcheck="false"
                autocapitalize="off"
                aria-label=label
                placeholder=move || placeholder.get()
                prop:value=move || value.get()
                on:input=move |ev| value.set(event_target_value(&ev)) />
            <button type="button" class="icon-btn pw-eye"
                aria-pressed=move || shown.get().to_string()
                aria-label=move || if shown.get() { "Hide password" } else { "Show password" }
                title=move || if shown.get() { "Hide password" } else { "Show password" }
                on:click=move |_| shown.update(|s| *s = !*s)>
                {move || if shown.get() { view! { <Icon d=icons::EYE_OFF /> } } else { view! { <Icon d=icons::EYE /> } }}
            </button>
        </div>
    }
}

/// A centered message with an icon, for empty states.
#[component]
pub fn Empty(icon: &'static str, text: &'static str) -> impl IntoView {
    view! {
        <div class="empty-state">
            <Icon d=icon />
            <p>{text}</p>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn going_back_needs_no_pc() {
        assert_eq!((parent("a/b/c"), parent("a"), parent("")), (Some("a/b"), Some(""), None));
        let list = |n: &str| vec![Entry { name: n.into(), is_dir: true, size: 0, modified: None }];
        let mut t = Trail::default();
        t.enter("", list("a"));
        t.enter("a", list("b"));
        t.enter("a/b", list("c"));
        assert!(t.get("a") == Some(list("b")) && t.get("") == Some(list("a")));
        // Another branch: what isn't above it is dropped ("a" isn't above "ab").
        t.enter("ab", list("x"));
        assert!(t.get("a").is_none() && t.get("a/b").is_none() && t.get("").is_some());
    }

    #[test]
    fn tells_a_missing_pc_from_a_closed_folder() {
        assert!(unreachable("network error: timed out") && !logged_out("network error: timed out"));
        assert!(logged_out("not logged in, or the session expired") && logged_out("Not logged in."));
        assert!(!unreachable("not found") && !logged_out("not found"));
    }

    #[test]
    fn a_folder_colour_comes_from_the_first_byte_of_its_id() {
        // 0x7e = 126, 126 % 6 = 0 -> colour 1
        assert_eq!(folder_colour("7e3ac109-f452-4b8d-a7e2-3f98050ebb4d"), 1);
        // 0x8b = 139, 139 % 6 = 1 -> colour 2
        assert_eq!(folder_colour("8B000000-0000-4000-8000-000000000000"), 2);
        // 0xff = 255, 255 % 6 = 3 -> colour 4
        assert_eq!(folder_colour("ff000000-0000-4000-8000-000000000000"), 4);
        assert_eq!(folder_class("05000000-0000-4000-8000-000000000000"), "fc6");
        // Never fails: anything odd gets the first colour.
        assert_eq!(folder_colour(""), 1);
        assert_eq!(folder_colour("zz"), 1);
    }

    #[test]
    fn long_paths_lose_their_middle() {
        assert_eq!(middle_ellipsis("F:\\Movies", 20), "F:\\Movies");
        let p = "F:\\Media\\Series\\2026\\Avatar Seven Havens S01";
        let short = middle_ellipsis(p, 24);
        assert_eq!(short.chars().count(), 24);
        assert!(short.starts_with("F:\\Med") && short.ends_with("Havens S01") && short.contains('…'));
    }

    #[test]
    fn countdowns_and_time_left_read_naturally() {
        assert_eq!(clock(299), "4:59");
        assert_eq!(clock(600), "10:00");
        assert_eq!(time_left(20.0), "under a minute");
        assert_eq!(time_left(95.0), "2 min");
        assert_eq!(time_left(3725.0), "1 h 2 min");
    }

    fn files(names: &[&str]) -> Vec<Entry> {
        names.iter().map(|n| Entry { name: n.to_string(), is_dir: false, size: 1, modified: None }).collect()
    }

    #[test]
    fn episodes_come_in_order() {
        let mut v = ["E10", "e2", "E1", "E02b", "Extra"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, ["E1", "e2", "E02b", "E10", "Extra"]);
        assert!(same_series("Show.S01E09.1080p.mkv", "Show.S01E10.1080p.mkv"));
        assert!(same_series("01 - Pilot.mkv", "02 - Later.mkv"));
        assert!(!same_series("Alien (1979).mkv", "Aliens (1986).mkv"));
        assert!(!same_series("E02.mkv", "E01.mkv") && !same_series("a.mkv", "a.mkv"));
        let list = files(&["S01E03.mkv", "S01E02.srt", "S01E02.mkv", "S01E01.mkv"]);
        assert_eq!(episode_after("S01E01.mkv", &list).as_deref(), Some("S01E02.mkv"));
        assert_eq!(episode_after("S01E03.mkv", &list), None);
    }

    #[test]
    fn lists_are_searched_and_sorted() {
        let mut v = files(&["b.txt", "a10.txt", "a9.txt"]);
        v.push(Entry { name: "Z".into(), is_dir: true, size: 0, modified: None });
        v[0].size = 50;
        let names = |f: &str, s: Sort| arrange(&v, f, s).into_iter().map(|e| e.name).collect::<Vec<_>>();
        assert_eq!(names("", Sort::Name), ["Z", "a9.txt", "a10.txt", "b.txt"]);
        assert_eq!(names("", Sort::Size), ["Z", "b.txt", "a9.txt", "a10.txt"]);
        assert_eq!(names(" A1 ", Sort::Newest), ["a10.txt"]);
    }

    #[test]
    fn finds_the_subtitles_of_a_film() {
        let list = files(&[
            "Film (2020).mkv", "Film (2020).srt", "Film (2020).en.srt", "Film (2020).eng.forced.srt", "Film (2020).bn.ass",
            "Film (2020) 2.srt", "Film (2020)b.srt", "Other.srt", "Film (2020).nfo",
        ]);
        let found: Vec<(String, String)> = subtitles_for("Film (2020).mkv", &list).into_iter().map(|s| (s.label, s.lang)).collect();
        let want = [("Subtitles", ""), ("Bengali", "bn"), ("English", "en"), ("English (forced)", "en"), ("Subtitles #2", "")];
        for (label, lang) in want {
            assert!(found.contains(&(label.into(), lang.into())), "{label} in {found:?}");
        }
        assert_eq!(found.len(), want.len());
        let show = files(&["Show.S01E02.WEB.mkv", "show_s01e02_english.srt", "show_s01e03_english.srt"]);
        let found = subtitles_for("Show.S01E02.WEB.mkv", &show);
        assert!(found.len() == 1 && found[0].label == "English");
    }

    #[test]
    fn knows_what_it_can_show() {
        assert_eq!(view_as("IMG_1.HEIC"), Some(ViewAs::Photo));
        assert_eq!(view_as("Manual.pdf"), Some(ViewAs::Pdf));
        assert_eq!(view_as("notes.md"), Some(ViewAs::Text));
        for other in ["letter.docx", "setup.exe", "film.mkv", "README"] {
            assert_eq!(view_as(other), None, "{other}");
        }
        assert_eq!((clock_long(65.4), clock_long(3845.0)), ("1:05".into(), "1:04:05".into()));
        assert_eq!((join("", "a"), join("x/y", "a")), ("a".into(), "x/y/a".into()));
    }

    #[test]
    fn files_get_a_type_from_their_extension() {
        assert_eq!(Kind::of("Extras", true), Kind::Folder);
        assert_eq!(Kind::of("Thunderbolts (2025).MKV", false), Kind::Video);
        assert_eq!(Kind::of("song.flac", false), Kind::Audio);
        assert_eq!(Kind::of("poster.jpg", false), Kind::Image);
        assert_eq!(Kind::of("Thunderbolts (2025).en.srt", false), Kind::Text);
        assert_eq!(Kind::of("setup.exe", false), Kind::Other);
        assert_eq!(Kind::of("no extension", false), Kind::Other);
        assert!(Kind::of("a.mp4", false).playable() && Kind::of("a.mp3", false).playable());
        assert!(!Kind::of("a.jpg", false).playable());
    }
}

// ---------- hold to confirm ----------

/// How long a destructive key must be held.
pub const HOLD_MS: u64 = 1000;

/// Press and hold to confirm: `done` runs only if the press lasts `HOLD_MS`.
/// Letting go earlier, or moving off, does nothing. All signals: `Copy`.
#[derive(Clone, Copy)]
pub struct Hold {
    pub holding: RwSignal<bool>,
    timer: StoredValue<Option<TimeoutHandle>>,
    done: Callback<()>,
}

impl Hold {
    pub fn new(done: impl Fn() + Send + Sync + 'static) -> Self {
        Self { holding: RwSignal::new(false), timer: StoredValue::new(None), done: Callback::new(move |_| done()) }
    }

    pub fn start(self) {
        if self.holding.get_untracked() {
            return;
        }
        self.holding.set(true);
        let handle = set_timeout_with_handle(
            move || {
                self.timer.set_value(None);
                if self.holding.get_untracked() {
                    self.holding.set(false);
                    self.done.run(());
                }
            },
            std::time::Duration::from_millis(HOLD_MS),
        );
        self.timer.set_value(handle.ok());
    }

    pub fn stop(self) {
        self.holding.set(false);
        if let Some(h) = self.timer.get_value() {
            h.clear();
        }
        self.timer.set_value(None);
    }

    /// Space or Enter held on the keyboard works like a press.
    pub fn key_down(self, ev: &leptos::ev::KeyboardEvent) -> bool {
        if matches!(ev.key().as_str(), " " | "Enter") {
            ev.prevent_default();
            if !ev.repeat() {
                self.start();
            }
            return true;
        }
        false
    }

    pub fn key_up(self, ev: &leptos::ev::KeyboardEvent) {
        if matches!(ev.key().as_str(), " " | "Enter") {
            ev.prevent_default();
            self.stop();
        }
    }
}

/// A key that must be held to act (stop sharing, remove a shared folder).
/// A darker fill sweeps across it while held; the label says to keep holding.
/// With `icon`, the key shows the icon and `label` is its name.
#[component]
pub fn HoldButton(
    #[prop(into)] class: String,
    #[prop(into)] label: String,
    #[prop(optional)] icon: Option<&'static str>,
    #[prop(into)] on_done: Callback<()>,
) -> impl IntoView {
    let hold = Hold::new(move || on_done.run(()));
    let name = format!("{label} (press and hold)");
    let shown = label.clone();
    view! {
        <button type="button" class=format!("{class} hold") class:holding=move || hold.holding.get()
            aria-label=name.clone() title=name
            on:pointerdown=move |ev| if ev.button() == 0 { hold.start() }
            on:pointerup=move |_| hold.stop()
            on:pointerleave=move |_| hold.stop()
            on:pointercancel=move |_| hold.stop()
            on:blur=move |_| hold.stop()
            on:contextmenu=|ev| ev.prevent_default()
            on:keydown=move |ev| { hold.key_down(&ev); }
            on:keyup=move |ev| hold.key_up(&ev)>
            <span class="hold-fill" aria-hidden="true"></span>
            {match icon {
                Some(d) => view! { <Icon d=d /> }.into_any(),
                None => view! {
                    <span class="hold-label" aria-hidden="true">
                        {move || if hold.holding.get() { "Keep holding…".to_string() } else { shown.clone() }}
                    </span>
                }.into_any(),
            }}
        </button>
    }
}
