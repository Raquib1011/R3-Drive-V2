//! Files sent to this PC by people in a shared folder. Off unless the owner
//! turns it on for that folder.
//!
//! - Everything lands in one folder of the owner's, never in the shared
//!   folder, so nobody else sees it and nothing shared can be changed.
//! - The name is made safe, an existing file is never replaced, and a file
//!   gets its real name only once it has arrived whole.
//! - Windows is told the file came from another computer, so it warns before
//!   running a program.
//! - The disk is never filled: some space always stays free.

use std::{
    collections::HashSet,
    net::IpAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};

use axum::body::Body;
use http_body_util::BodyExt;
use serde::Serialize;
use tokio::io::AsyncWriteExt;

use crate::downloads::{partial_path, pick_destination, safe_file_name};

/// Files arriving at the same time.
const MAX_AT_ONCE: usize = 8;
/// Always left free on the disk.
const KEEP_FREE: u64 = 1024 * 1024 * 1024;
/// A sender that is silent this long is gone.
const STALL: Duration = Duration::from_secs(30);
/// How many arrivals the owner's screen can list.
const REMEMBER: usize = 50;

#[derive(Debug, PartialEq, Eq)]
pub enum InboxError {
    /// Too many at once.
    Busy,
    /// Not enough free space.
    Full,
    BadName,
    /// The sender stopped, or the owner turned it off.
    Cut,
    Disk,
}

/// A file that has arrived, for the owner's own screen.
#[derive(Debug, Clone, Serialize)]
pub struct Received {
    pub name: String,
    pub size: u64,
    pub from: IpAddr,
    /// Seconds since 1970.
    pub at: u64,
}

#[derive(Default)]
struct Inner {
    arriving: HashSet<PathBuf>,
    received: Vec<Received>,
}

#[derive(Clone, Default)]
pub struct Inbox(Arc<Mutex<Inner>>);

/// A name being written; freed when dropped, and what is unfinished removed.
struct Arriving {
    inbox: Inbox,
    dest: PathBuf,
}

impl Drop for Arriving {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(partial_path(&self.dest));
        self.inbox.lock().arriving.remove(&self.dest);
    }
}

impl Inbox {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The latest arrivals, newest first.
    pub fn received(&self) -> Vec<Received> {
        self.lock().received.iter().rev().cloned().collect()
    }

    fn reserve(&self, dir: &Path, name: &str) -> Result<Arriving, InboxError> {
        let mut inner = self.lock();
        if inner.arriving.len() >= MAX_AT_ONCE {
            return Err(InboxError::Busy);
        }
        // What an earlier run left unfinished is never continued.
        let taken = |p: &Path| inner.arriving.contains(p) || partial_path(p).symlink_metadata().is_ok();
        let dest = pick_destination(dir, name, "", taken).ok_or(InboxError::BadName)?;
        inner.arriving.insert(dest.clone());
        Ok(Arriving { inbox: self.clone(), dest })
    }

    /// Writes `body` (which must be exactly `len` bytes) into `dir` and
    /// returns the name it got. `wanted` is asked again and again: once it
    /// says no, the rest is refused.
    pub async fn receive(
        &self,
        dir: &Path,
        name: &str,
        len: u64,
        from: IpAddr,
        mut body: Body,
        wanted: impl Fn() -> bool,
    ) -> Result<String, InboxError> {
        let name = safe_file_name(name).ok_or(InboxError::BadName)?;
        std::fs::create_dir_all(dir).map_err(|_| InboxError::Disk)?;
        let room = |more: u64| free_space(dir).is_none_or(|free| free >= more.saturating_add(KEEP_FREE));
        if !room(len) {
            return Err(InboxError::Full);
        }
        let slot = self.reserve(dir, &name)?;
        let part = partial_path(&slot.dest);
        let mut file =
            tokio::fs::OpenOptions::new().write(true).create_new(true).open(&part).await.map_err(|_| InboxError::Disk)?;
        let (mut done, mut checked) = (0u64, 0u64);
        while let Some(frame) = tokio::time::timeout(STALL, body.frame()).await.map_err(|_| InboxError::Cut)? {
            let Ok(data) = frame.map_err(|_| InboxError::Cut)?.into_data() else { continue };
            done += data.len() as u64;
            if done > len || !wanted() {
                return Err(InboxError::Cut);
            }
            // Others may be filling the disk as well.
            if done - checked > 64 * 1024 * 1024 {
                checked = done;
                if !room(len - done) {
                    return Err(InboxError::Full);
                }
            }
            file.write_all(&data).await.map_err(|_| InboxError::Disk)?;
        }
        if done != len {
            return Err(InboxError::Cut);
        }
        file.sync_all().await.map_err(|_| InboxError::Disk)?;
        drop(file);
        if slot.dest.symlink_metadata().is_ok() {
            return Err(InboxError::Disk); // someone put a file there meanwhile
        }
        std::fs::rename(&part, &slot.dest).map_err(|_| InboxError::Disk)?;
        mark_from_elsewhere(&slot.dest);
        let name = slot.dest.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or(name);
        let at = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let mut inner = self.lock();
        inner.received.push(Received { name: name.clone(), size: len, from, at });
        if inner.received.len() > REMEMBER {
            inner.received.remove(0);
        }
        Ok(name)
    }
}

/// The mark browsers put on downloads: Windows then warns before it runs a
/// program, and Office opens documents protected. (NTFS only; elsewhere this
/// does nothing.)
fn mark_from_elsewhere(file: &Path) {
    if cfg!(windows) {
        let mut stream = file.as_os_str().to_owned();
        stream.push(":Zone.Identifier");
        let _ = std::fs::write(stream, "[ZoneTransfer]\r\nZoneId=3\r\n");
    }
}

/// Free space on the disk holding `dir`, if it can be told.
#[cfg(windows)]
fn free_space(dir: &Path) -> Option<u64> {
    use windows::{core::HSTRING, Win32::Storage::FileSystem::GetDiskFreeSpaceExW};
    let mut free = 0u64;
    // SAFETY: the path and the result both outlive the call.
    unsafe { GetDiskFreeSpaceExW(&HSTRING::from(dir.as_os_str()), Some(&mut free), None, None) }.ok()?;
    Some(free)
}

#[cfg(not(windows))]
fn free_space(_dir: &Path) -> Option<u64> {
    None
}
