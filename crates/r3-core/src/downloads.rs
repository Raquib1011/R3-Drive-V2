//! Where downloaded files are saved.
//!
//! File names come from the server, so they are untrusted: a server could
//! send `C:evil.exe` (on Windows that would land outside the downloads
//! folder), `..`, a device name like `CON`, `x.txt:hidden` (a hidden stream
//! of another file), or invisible characters that disguise the extension.
//! `safe_file_name` turns any of these into a plain file name, and
//! `pick_destination` never picks a name that would overwrite a file.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Suffix of a download in progress. A file gets its real name only once it
/// is complete, so a half-finished download never looks finished, and
/// downloading the same file again continues where it stopped.
pub const PARTIAL_SUFFIX: &str = ".r3part";

/// Suffix of the note kept beside an unfinished download, saying which file
/// it is a part of (see `PartInfo`).
pub const INFO_SUFFIX: &str = ".r3info";

/// Leaves room for " (12)" and `PARTIAL_SUFFIX` within common 255-byte limits.
const MAX_NAME_BYTES: usize = 200;

fn forbidden(c: char) -> bool {
    c.is_control()
        // Not allowed in Windows names, or path separators.
        || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
        // Invisible characters that reorder text: "photo\u{202E}gpj.exe"
        // would show as "photoexe.jpg".
        || matches!(c, '\u{200E}' | '\u{200F}' | '\u{061C}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// Windows device names, also with an extension (`CON.txt`, `com1.log`).
fn is_reserved(name: &str) -> bool {
    let base = name.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    if matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") {
        return true;
    }
    if !(base.starts_with("COM") || base.starts_with("LPT")) {
        return false;
    }
    let mut rest = base[3..].chars();
    matches!((rest.next(), rest.next()), (Some('0'..='9' | '¹' | '²' | '³'), None))
}

fn shorten(name: &str) -> String {
    if name.len() <= MAX_NAME_BYTES {
        return name.to_string();
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 && name.len() - i <= 16 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    let mut cut = MAX_NAME_BYTES - ext.len();
    while !stem.is_char_boundary(cut) {
        cut -= 1;
    }
    let out = format!("{}{}", stem[..cut].trim_end_matches(['.', ' ']), ext);
    if out.is_empty() { "download".to_string() } else { out }
}

/// The last part of a server path, made safe to use as a local file name on
/// Windows and Android. `None` if nothing usable is left (`..`, `/`, ...).
pub fn safe_file_name(remote: &str) -> Option<String> {
    let last = remote.rsplit(['/', '\\']).find(|s| !s.is_empty())?;
    let cleaned: String = last.chars().map(|c| if forbidden(c) { '_' } else { c }).collect();
    // Windows silently drops trailing dots and spaces.
    let mut name = cleaned.trim_start_matches(' ').trim_end_matches(['.', ' ']).to_string();
    if name.is_empty() {
        return None;
    }
    if is_reserved(&name) {
        name.insert(0, '_');
    }
    // Never look like one of our own unfinished downloads.
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(PARTIAL_SUFFIX) || lower.ends_with(INFO_SUFFIX) {
        name.push('_');
    }
    Some(shorten(&name))
}

/// `dest` + `.r3part`: where a download is written until it is complete.
pub fn partial_path(dest: &Path) -> PathBuf {
    with_suffix(dest, PARTIAL_SUFFIX)
}

/// `dest` + `.r3info`.
pub fn info_path(dest: &Path) -> PathBuf {
    with_suffix(dest, INFO_SUFFIX)
}

fn with_suffix(dest: &Path, suffix: &str) -> PathBuf {
    let mut s = dest.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

/// Which file an unfinished download belongs to. Many files share a name
/// ("Episode 01.mkv" in every season), so the name alone must never decide
/// that a download can be continued.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartInfo {
    /// PC, share and path in one hash (`Client::source_id`).
    pub source: String,
    /// The file's size and date on that PC, to notice when it has changed.
    pub total: Option<u64>,
    pub modified: Option<String>,
}

impl PartInfo {
    /// `None` if there is no readable note (a download started by R3-Drive
    /// 0.3.0 has none): then nothing is known about the part.
    pub fn read(dest: &Path) -> Option<Self> {
        serde_json::from_slice(&std::fs::read(info_path(dest)).ok()?).ok()
    }
}

/// `dir/name`, or `dir/name (1).ext`, `dir/name (2).ext`, ... if that is
/// taken by a file, by an unfinished download of a different file, or by one
/// running now (`in_use`). An unfinished download of the same `source` is
/// picked again, so it continues. `name` should come from `safe_file_name`.
pub fn pick_destination(dir: &Path, name: &str, source: &str, in_use: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    for n in 0..1000u32 {
        let candidate = if n == 0 { dir.join(name) } else { dir.join(format!("{stem} ({n}){ext}")) };
        // symlink_metadata: a broken link still counts as taken.
        if candidate.symlink_metadata().is_ok() || in_use(&candidate) {
            continue;
        }
        match partial_path(&candidate).symlink_metadata() {
            Ok(m) if !m.is_file() => continue,
            Ok(_) if PartInfo::read(&candidate).is_some_and(|i| i.source != source) => continue,
            _ => return Some(candidate),
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_names_are_kept() {
        assert_eq!(safe_file_name("Movies/Film (2020).mkv").as_deref(), Some("Film (2020).mkv"));
        assert_eq!(safe_file_name("a\\b\\photo.jpg").as_deref(), Some("photo.jpg"));
        assert_eq!(safe_file_name("notes.txt/").as_deref(), Some("notes.txt"));
        assert_eq!(safe_file_name(".hidden").as_deref(), Some(".hidden"));
        assert_eq!(safe_file_name("ünïcode 日本.txt").as_deref(), Some("ünïcode 日本.txt"));
    }

    #[test]
    fn dangerous_names_are_neutralised() {
        assert_eq!(safe_file_name("C:evil.exe").as_deref(), Some("C_evil.exe"));
        assert_eq!(safe_file_name("x.txt:hidden").as_deref(), Some("x.txt_hidden"));
        assert_eq!(safe_file_name("..").as_deref(), None);
        assert_eq!(safe_file_name("dir/..").as_deref(), None);
        assert_eq!(safe_file_name(".").as_deref(), None);
        assert_eq!(safe_file_name("/").as_deref(), None);
        assert_eq!(safe_file_name("").as_deref(), None);
        assert_eq!(safe_file_name("CON").as_deref(), Some("_CON"));
        assert_eq!(safe_file_name("nul.txt").as_deref(), Some("_nul.txt"));
        assert_eq!(safe_file_name("COM1.log").as_deref(), Some("_COM1.log"));
        assert_eq!(safe_file_name("COM10.log").as_deref(), Some("COM10.log"));
        assert_eq!(safe_file_name("console.txt").as_deref(), Some("console.txt"));
        assert_eq!(safe_file_name("file. . ").as_deref(), Some("file"));
        assert_eq!(safe_file_name("photo\u{202E}gpj.exe").as_deref(), Some("photo_gpj.exe"));
        assert_eq!(safe_file_name("a\u{0007}b?.txt").as_deref(), Some("a_b_.txt"));
        assert_eq!(safe_file_name("x.R3PART").as_deref(), Some("x.R3PART_"));
        assert_eq!(safe_file_name("x.r3info").as_deref(), Some("x.r3info_"));
    }

    #[test]
    fn long_names_keep_their_extension() {
        let long = format!("{}.mp4", "é".repeat(300));
        let s = safe_file_name(&long).unwrap();
        assert!(s.len() <= MAX_NAME_BYTES && s.ends_with(".mp4"), "{s}");
    }
}
