//! Small previews of shared photos, films and PDFs, made on the sharing PC
//! when a logged-in device asks for one.
//!
//! - Kept in memory only (a limited amount), never written to disk.
//! - Only for common picture, film and PDF types, so a request can't make
//!   Windows run its preview code on just any file.
//! - Two at a time, so browsing a big folder doesn't slow the PC down.

use std::path::Path;
#[cfg(windows)]
use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
    sync::{mpsc, Arc, Mutex},
    time::{Duration, SystemTime},
};

use axum::body::Bytes;

/// Pixels along the longest side.
pub const SIZE: u32 = 320;

const TYPES: &[&str] = &[
    "jpg", "jpeg", "png", "gif", "bmp", "webp", "heic", "heif", "avif", "tif", "tiff", "mp4", "m4v", "mkv", "avi", "mov",
    "wmv", "webm", "mpg", "mpeg", "ts", "m2ts", "3gp", "flv", "pdf",
];

/// Can files with this name have a preview at all?
pub fn has_preview(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| TYPES.contains(&e.to_ascii_lowercase().as_str()))
}

#[cfg(not(windows))]
#[derive(Default)]
pub struct Thumbs;

#[cfg(not(windows))]
impl Thumbs {
    pub async fn get(&self, _path: &Path) -> Option<Bytes> {
        None
    }
}

/// Previews kept: about 20 MB.
#[cfg(windows)]
const KEEP: usize = 1000;
/// Requests waiting their turn; more than that are turned down.
#[cfg(windows)]
const QUEUE: usize = 256;
/// Some files make Windows think for very long.
#[cfg(windows)]
const PATIENCE: Duration = Duration::from_secs(20);

#[cfg(windows)]
type Key = (PathBuf, Option<SystemTime>, u64);
#[cfg(windows)]
type Job = (PathBuf, tokio::sync::oneshot::Sender<Option<Bytes>>);

#[cfg(windows)]
#[derive(Default)]
struct Kept {
    /// `None`: Windows has no preview for that file.
    made: HashMap<Key, Option<Bytes>>,
    order: VecDeque<Key>,
}

#[cfg(windows)]
#[derive(Default)]
pub struct Thumbs {
    kept: Mutex<Kept>,
    /// Started with the first request.
    workers: Mutex<Option<mpsc::SyncSender<Job>>>,
}

#[cfg(windows)]
impl Thumbs {
    pub async fn get(&self, path: &Path) -> Option<Bytes> {
        let meta = tokio::fs::metadata(path).await.ok().filter(|m| m.is_file())?;
        let key: Key = (path.to_path_buf(), meta.modified().ok(), meta.len());
        if let Some(known) = self.kept.lock().unwrap_or_else(|e| e.into_inner()).made.get(&key) {
            return known.clone();
        }
        let (reply, answer) = tokio::sync::oneshot::channel();
        self.queue().try_send((path.to_path_buf(), reply)).ok()?;
        let made = tokio::time::timeout(PATIENCE, answer).await.ok()?.ok()?;
        let mut kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        if kept.made.insert(key.clone(), made.clone()).is_none() {
            kept.order.push_back(key);
            if kept.order.len() > KEEP {
                if let Some(old) = kept.order.pop_front() {
                    kept.made.remove(&old);
                }
            }
        }
        made
    }

    fn queue(&self) -> mpsc::SyncSender<Job> {
        let mut workers = self.workers.lock().unwrap_or_else(|e| e.into_inner());
        workers
            .get_or_insert_with(|| {
                let (send, jobs) = mpsc::sync_channel::<Job>(QUEUE);
                let jobs = Arc::new(Mutex::new(jobs));
                for _ in 0..2 {
                    let jobs = jobs.clone();
                    std::thread::spawn(move || work(&jobs));
                }
                send
            })
            .clone()
    }
}

/// Runs until sharing ends (the sending side is dropped).
#[cfg(windows)]
fn work(jobs: &Mutex<mpsc::Receiver<Job>>) {
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
    // Not a single-threaded apartment: those wait forever without a window
    // loop. SAFETY: balanced by CoUninitialize below, on the same thread.
    let ready = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    loop {
        let job = jobs.lock().unwrap_or_else(|e| e.into_inner()).recv();
        let Ok((path, reply)) = job else { break };
        if reply.is_closed() {
            continue; // the device scrolled on
        }
        let made = crate::winimg::thumbnail(&path, SIZE).ok().map(Bytes::from);
        let _ = reply.send(made);
    }
    if ready {
        unsafe { CoUninitialize() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_pictures_films_and_pdfs_have_previews() {
        for yes in ["a.JPG", "b.mkv", "c/d.pdf", "e.heic"] {
            assert!(has_preview(Path::new(yes)), "{yes}");
        }
        for no in ["a.exe", "a.lnk", "a.url", "a", "a.docx", "a.html", "jpg"] {
            assert!(!has_preview(Path::new(no)), "{no}");
        }
    }
}
