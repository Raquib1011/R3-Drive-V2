//! Small shared pieces: formatting, icons and the fingerprint grid.

use leptos::prelude::*;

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

// ---------- icons (fixed SVG markup, never user data) ----------

pub mod icons {
    pub const SHARE: &str = r#"<path d="M4 7.5A2.5 2.5 0 0 1 6.5 5H10l2 2h5.5A2.5 2.5 0 0 1 20 9.5v7a2.5 2.5 0 0 1-2.5 2.5h-11A2.5 2.5 0 0 1 4 16.5z"/><path d="M12 15.5v-5m-2.2 2.2L12 10.5l2.2 2.2"/>"#;
    pub const PC: &str = r#"<rect x="3.5" y="5" width="17" height="11" rx="2"/><path d="M8 19.5h8M12 16v3.5"/>"#;
    pub const FOLDER: &str = r#"<path d="M4 7.5A2.5 2.5 0 0 1 6.5 5H10l2 2h5.5A2.5 2.5 0 0 1 20 9.5v7a2.5 2.5 0 0 1-2.5 2.5h-11A2.5 2.5 0 0 1 4 16.5z"/>"#;
    pub const FILE: &str = r#"<path d="M7 3.5h6.5L18 8v11a1.5 1.5 0 0 1-1.5 1.5h-9A1.5 1.5 0 0 1 6 19V5a1.5 1.5 0 0 1 1-1.5z"/><path d="M13 3.5V8h5"/>"#;
    pub const VIDEO: &str = r#"<rect x="3.5" y="6" width="12" height="12" rx="2"/><path d="M15.5 10.5l5-3v9l-5-3"/>"#;
    pub const AUDIO: &str = r#"<path d="M9 17.5V6l10-2v11.5"/><circle cx="6.5" cy="17.5" r="2.5"/><circle cx="16.5" cy="15.5" r="2.5"/>"#;
    pub const IMAGE: &str = r#"<rect x="3.5" y="4.5" width="17" height="15" rx="2"/><circle cx="9" cy="10" r="1.6"/><path d="M20.5 16l-5-5-9 8.5"/>"#;
    pub const UP: &str = r#"<path d="M12 19V6m-5 5l5-5 5 5"/>"#;
    pub const LOCK: &str = r#"<rect x="5" y="10.5" width="14" height="9.5" rx="2"/><path d="M8.5 10.5V8a3.5 3.5 0 0 1 7 0v2.5"/>"#;
    pub const CLOSE: &str = r#"<path d="M6 6l12 12M18 6L6 18"/>"#;
    pub const PLUS: &str = r#"<path d="M12 5v14M5 12h14"/>"#;
    pub const REFRESH: &str = r#"<path d="M19 12a7 7 0 1 1-2.05-4.95M19 5v4h-4"/>"#;
    pub const SIGNAL: &str = r#"<path d="M5 12.5a7 7 0 0 1 14 0M8 12.5a4 4 0 0 1 8 0"/><circle cx="12" cy="12.5" r="1.2"/>"#;
    pub const BACK: &str = r#"<path d="M15 5l-7 7 7 7"/>"#;
    pub const CHEVRON: &str = r#"<path d="M9.5 5.5L16 12l-6.5 6.5"/>"#;
    pub const DOWNLOAD: &str = r#"<path d="M12 4v11m-5-5l5 5 5-5"/><path d="M5 19.5h14"/>"#;
    pub const SCAN: &str = r#"<path d="M4 8.5v-3A1.5 1.5 0 0 1 5.5 4h3M15.5 4h3A1.5 1.5 0 0 1 20 5.5v3M20 15.5v3a1.5 1.5 0 0 1-1.5 1.5h-3M8.5 20h-3A1.5 1.5 0 0 1 4 18.5v-3"/><rect x="8" y="8" width="3" height="3" rx=".5"/><rect x="13" y="8" width="3" height="3" rx=".5"/><rect x="8" y="13" width="3" height="3" rx=".5"/><path d="M13.5 13.5h2v2"/>"#;
    pub const PLAY: &str = r#"<path d="M8.5 5.8v12.4a.8.8 0 0 0 1.2.7l9.6-6.2a.8.8 0 0 0 0-1.4L9.7 5.1a.8.8 0 0 0-1.2.7z"/>"#;
    pub const OPEN_APP: &str = r#"<path d="M14 4.5h5.5V10M19.5 4.5L11 13"/><path d="M18 14v4a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h4"/>"#;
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
