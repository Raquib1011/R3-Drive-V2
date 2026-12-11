//! Where downloaded files are saved.
//!
//! File names come from the server, so they are untrusted: a server could
//! send `C:evil.exe` (on Windows that would land outside the downloads
//! folder), `..`, a device name like `CON`, `x.txt:hidden` (a hidden stream
//! of another file), or invisible characters that disguise the extension.
//! `safe_file_name` turns any of these into a plain file name, and
//! `pick_destination` never picks a name that would overwrite a file.

use std::path::{Path, PathBuf};

/// Suffix of a download in progress. A file gets its real name only once it
/// is complete, so a half-finished download never looks finished, and
/// downloading the same file again continues where it stopped.
pub const PARTIAL_SUFFIX: &str = ".r3part";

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
    if name.to_ascii_lowercase().ends_with(PARTIAL_SUFFIX) {
        name.push('_');
    }
    Some(shorten(&name))
}

/// `dest` + `.r3part`: where a download is written until it is complete.
pub fn partial_path(dest: &Path) -> PathBuf {
    let mut s = dest.as_os_str().to_owned();
    s.push(PARTIAL_SUFFIX);
    PathBuf::from(s)
}

/// `dir/name`, or `dir/name (1).ext`, `dir/name (2).ext`, ... if that is
/// taken. A name with an unfinished download is picked again, so the
/// download continues. `name` should come from `safe_file_name`.
pub fn pick_destination(dir: &Path, name: &str) -> Option<PathBuf> {
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    for n in 0..1000u32 {
        let candidate = if n == 0 { dir.join(name) } else { dir.join(format!("{stem} ({n}){ext}")) };
        // symlink_metadata: a broken link still counts as taken.
        let taken = candidate.symlink_metadata().is_ok();
        match partial_path(&candidate).symlink_metadata() {
            Ok(m) if m.is_file() && !taken => return Some(candidate),
            Ok(_) => continue,
            Err(_) if !taken => return Some(candidate),
            Err(_) => continue,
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
    }

    #[test]
    fn long_names_keep_their_extension() {
        let long = format!("{}.mp4", "é".repeat(300));
        let s = safe_file_name(&long).unwrap();
        assert!(s.len() <= MAX_NAME_BYTES && s.ends_with(".mp4"), "{s}");
    }
}
