//! Turns a client-supplied relative path into a real path that is guaranteed
//! to be inside the share root. This is the most security-critical code in
//! the server: every file access must go through `resolve`.

use std::path::{Component, Path, PathBuf};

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
    if canonical.starts_with(root) {
        Ok(canonical)
    } else {
        Err(PathError::OutsideRoot)
    }
}
