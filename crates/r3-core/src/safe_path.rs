//! Turns a client-supplied relative path into a real path that is guaranteed
//! to be inside the share root. This is the most security-critical code in
//! the server: every file access must go through `resolve`.

use std::path::{Component, Path, PathBuf};

use crate::portable::DATA_DIR_NAME;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum PathError {
    #[error("invalid path")]
    Invalid,
    #[error("not found")]
    NotFound,
    #[error("path escapes the shared folder")]
    OutsideRoot,
}

/// `root` must already be canonical (see `Share::new`).
///
/// Rules:
/// - `/` and `\` are both separators; empty and `.` segments are ignored.
/// - `..`, drive prefixes (`C:`), roots and any `:` (Windows alternate data
///   streams) are rejected outright.
/// - The final path is canonicalized (symlinks/junctions followed) and must
///   still be inside `root`, so a link pointing outside the share is blocked.
/// - R3-Drive's own data folder (`r3-data`, with the private key) looks as if
///   it weren't there, even when a folder or drive containing it is shared.
pub fn resolve(root: &Path, requested: &str) -> Result<PathBuf, PathError> {
    if requested.contains('\0') {
        return Err(PathError::Invalid);
    }

    let mut candidate = root.to_path_buf();
    for seg in requested.split(['/', '\\']) {
        if seg.is_empty() {
            continue;
        }
        if seg.contains(':') {
            return Err(PathError::Invalid);
        }
        let mut comps = Path::new(seg).components();
        match (comps.next(), comps.next()) {
            (Some(Component::Normal(name)), None) => candidate.push(name),
            (Some(Component::CurDir), None) => {}
            _ => return Err(PathError::Invalid),
        }
    }

    let canonical = std::fs::canonicalize(&candidate).map_err(|_| PathError::NotFound)?;
    let inside = canonical.strip_prefix(root).map_err(|_| PathError::OutsideRoot)?;
    if is_app_data(inside) {
        return Err(PathError::NotFound);
    }
    Ok(canonical)
}

/// Is this R3-Drive's own data folder (of any copy of the app), or something
/// in it? Expects a canonical path, so short names and links don't hide it.
pub fn is_app_data(path: &Path) -> bool {
    path.components()
        .any(|c| matches!(c, Component::Normal(n) if n.to_str().is_some_and(|n| n.eq_ignore_ascii_case(DATA_DIR_NAME))))
}
