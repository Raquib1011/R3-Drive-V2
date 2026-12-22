//! Saving a whole shared folder, file by file.
//!
//! Names come from the other PC, so each one is made safe on its own and
//! nothing can land outside the new folder. Interrupted, it continues: what
//! is already there is kept, and only the rest is fetched. A folder that
//! happens to have the same name is never written into (see `pick_folder`).

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use crate::{
    client::{Client, ClientError, Session, Stop},
    downloads::{info_path, partial_path, pick_destination, safe_file_name, PartInfo},
};

/// More than any folder people share; a broken PC can't keep us listing.
const MAX_FILES: usize = 50_000;
const MAX_DEPTH: usize = 32;

/// How far a folder download is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FolderProgress {
    pub done: u64,
    pub total: u64,
    pub files_done: usize,
    pub files: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FolderSaved {
    pub bytes: u64,
    pub files: usize,
    /// Files that couldn't be saved (gone meanwhile, or with a name that
    /// can't be used here).
    pub skipped: usize,
}

struct Item {
    remote: String,
    /// The folder it goes into, and its name there.
    dir: PathBuf,
    name: String,
    size: u64,
}

/// `dir/name` for a new folder, or `dir/name (1)` and so on if that exists.
/// A folder left unfinished by an earlier download of the same `source` is
/// picked again. Leaves a note beside it that says so.
pub fn pick_folder(dir: &Path, name: &str, source: &str, in_use: impl Fn(&Path) -> bool) -> std::io::Result<PathBuf> {
    for n in 0..1000u32 {
        let candidate = if n == 0 { dir.join(name) } else { dir.join(format!("{name} ({n})")) };
        if in_use(&candidate) {
            continue;
        }
        let taken = candidate.symlink_metadata().is_ok();
        let ours = PartInfo::read(&candidate).is_some_and(|i| i.source == source);
        if taken && !(ours && candidate.is_dir()) {
            continue;
        }
        if !ours {
            // An unfinished single file of that name uses the same note.
            if partial_path(&candidate).symlink_metadata().is_ok() {
                continue;
            }
            let note = PartInfo { source: source.to_string(), total: None, modified: None };
            std::fs::write(info_path(&candidate), serde_json::to_vec(&note)?)?;
        }
        std::fs::create_dir_all(&candidate)?;
        return Ok(candidate);
    }
    Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "too many folders with that name already"))
}

/// Everything in `remote`, and where it goes under `dest`.
async fn plan(client: &Client, session: &Session, remote: &str, dest: &Path) -> Result<(Vec<Item>, Vec<PathBuf>, usize), ClientError> {
    let (mut items, mut dirs, mut skipped) = (Vec::new(), vec![dest.to_path_buf()], 0);
    let mut todo = vec![(remote.trim_matches('/').to_string(), dest.to_path_buf(), 0usize)];
    while let Some((path, dir, depth)) = todo.pop() {
        let mut entries = client.list(session, &path).await?;
        // Always the same order, so the same names are chosen when it continues.
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        let mut used = HashSet::new();
        for e in entries {
            let Some(name) = safe_file_name(&e.name) else {
                skipped += 1;
                continue;
            };
            // Two names there can be one name here ("a:b" and "a?b", or
            // "File" and "file" from a Linux PC).
            let name = (0..1000)
                .map(|n| if n == 0 { name.clone() } else { numbered(&name, n) })
                .find(|n| used.insert(n.to_lowercase()))
                .unwrap_or(name);
            let there = if path.is_empty() { e.name.clone() } else { format!("{path}/{}", e.name) };
            if e.is_dir {
                if depth + 1 >= MAX_DEPTH {
                    skipped += 1;
                    continue;
                }
                dirs.push(dir.join(&name));
                todo.push((there, dir.join(&name), depth + 1));
            } else {
                items.push(Item { remote: there, dir: dir.clone(), name, size: e.size });
            }
            if items.len() + dirs.len() > MAX_FILES {
                return Err(ClientError::Protocol(format!("that folder has more than {MAX_FILES} files")));
            }
        }
    }
    items.sort_by(|a, b| a.remote.cmp(&b.remote));
    Ok((items, dirs, skipped))
}

fn numbered(name: &str, n: u32) -> String {
    match name.rfind('.') {
        Some(i) if i > 0 => format!("{} ({n}){}", &name[..i], &name[i..]),
        _ => format!("{name} ({n})"),
    }
}

impl Client {
    /// Saves everything in the shared folder `remote` into `dest`, which
    /// `pick_folder` chose. Call it again after an error to continue.
    pub async fn download_folder(
        &self,
        session: &Session,
        remote: &str,
        dest: &Path,
        stop: &Stop,
        mut progress: impl FnMut(FolderProgress),
    ) -> Result<FolderSaved, ClientError> {
        let (items, dirs, mut skipped) = tokio::select! {
            planned = plan(self, session, remote, dest) => planned?,
            _ = stop.wait() => return Err(ClientError::Stopped),
        };
        for d in &dirs {
            tokio::fs::create_dir_all(d).await.map_err(ClientError::Disk)?;
        }
        let mut now =
            FolderProgress { total: items.iter().map(|i| i.size).sum(), files: items.len(), ..Default::default() };
        let mut bytes = 0;
        progress(now);
        for item in &items {
            let source = self.source_id(session.share_id, &item.remote);
            let there = tokio::fs::metadata(item.dir.join(&item.name)).await;
            if there.is_ok_and(|m| m.is_file() && m.len() == item.size) {
                bytes += item.size; // saved before it was interrupted
            } else {
                let dest = pick_destination(&item.dir, &item.name, &source, |_| false)
                    .ok_or_else(|| ClientError::Exists(item.dir.join(&item.name)))?;
                let before = now;
                let saved = self
                    .download_until(session, &item.remote, &dest, stop, |done, _| {
                        progress(FolderProgress { done: before.done + done.min(item.size), ..before })
                    })
                    .await;
                match saved {
                    Ok(n) => bytes += n,
                    // Deleted, or no longer readable, since it was listed.
                    Err(ClientError::NotFound | ClientError::Server(..)) => skipped += 1,
                    Err(e) => return Err(e),
                }
            }
            now.done += item.size;
            now.files_done += 1;
            progress(now);
        }
        let _ = tokio::fs::remove_file(info_path(dest)).await;
        Ok(FolderSaved { bytes, files: items.len(), skipped })
    }
}

/// Gives up on an unfinished download: removes only what is unfinished.
/// Files of a folder that had arrived whole are kept.
pub fn discard(dest: &Path) {
    fn unfinished(dir: &Path, depth: usize) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for e in entries.flatten() {
            let Ok(kind) = e.file_type() else { continue };
            let path = e.path();
            if kind.is_dir() && depth < MAX_DEPTH {
                unfinished(&path, depth + 1);
                let _ = std::fs::remove_dir(&path); // only if it is empty
            } else if kind.is_file() {
                if let Some(whole) = path.to_str().and_then(|p| p.strip_suffix(crate::downloads::PARTIAL_SUFFIX)) {
                    remove_part(Path::new(whole));
                }
            }
        }
    }
    let folder = dest.is_dir() && PartInfo::read(dest).is_some();
    if folder {
        unfinished(dest, 0);
        let _ = std::fs::remove_dir(dest);
    }
    remove_part(dest);
}

fn remove_part(dest: &Path) {
    let _ = std::fs::remove_file(partial_path(dest));
    let _ = std::fs::remove_file(info_path(dest));
}
