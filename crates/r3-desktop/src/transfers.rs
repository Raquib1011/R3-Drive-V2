//! Files and folders being saved to this device, and files being sent to a
//! PC. A few at a time, the rest wait their turn. Each can be stopped and
//! continued, and one that loses the PC (Wi-Fi gone, PC asleep) tries again
//! by itself for a while.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

use r3_core::{
    client::{ClientError, Stop},
    downloads::{pick_destination, safe_file_name},
    folders::{discard, pick_folder},
    tls::Fingerprint,
};
use serde::Serialize;
use uuid::Uuid;

use crate::proxy::{Conn, Conns};

/// Running at the same time.
const AT_ONCE: usize = 2;
/// Keeps trying this long after the PC was last heard from.
const PATIENCE: Duration = Duration::from_secs(10 * 60);
/// Rows kept in the list; the oldest finished ones go first.
const KEEP: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    /// Waiting for its turn.
    Queued,
    Running,
    /// The PC doesn't answer; trying again.
    Waiting,
    Stopped,
    Failed,
    Done,
    /// Taken off the list.
    Removed,
}

impl State {
    fn is_active(self) -> bool {
        matches!(self, State::Queued | State::Running | State::Waiting)
    }
}

/// One row of the list, as the interface shows it.
#[derive(Debug, Clone, Serialize)]
pub struct Transfer {
    pub id: u64,
    pub name: String,
    /// "file", "folder" or "send".
    pub kind: &'static str,
    /// Where it is saved.
    pub dest: String,
    pub state: State,
    pub done: u64,
    pub total: Option<u64>,
    pub files_done: usize,
    pub files: usize,
    /// Why it failed, or something to know about it.
    pub message: Option<String>,
}

/// What is being saved: enough to find it again on a new login.
#[derive(Clone)]
struct Source {
    fingerprint: Fingerprint,
    share_id: Uuid,
    path: String,
    is_dir: bool,
    /// All of the above in one (`Client::source_id`).
    id: String,
}

struct Job {
    view: Transfer,
    /// `None`: a file being sent (that can't be continued).
    source: Option<Source>,
    dest: PathBuf,
    stop: Stop,
    /// Clean up what is unfinished once it has stopped.
    remove: bool,
}

type OnChange = Box<dyn Fn(&Transfer) + Send + Sync>;

struct Inner {
    jobs: Mutex<BTreeMap<u64, Job>>,
    next: AtomicU64,
    turn: tokio::sync::Semaphore,
    conns: Conns,
    on_change: OnChange,
    patience: Duration,
}

#[derive(Clone)]
pub struct Transfers(Arc<Inner>);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// All transfers together, for the phone's notification.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Summary {
    pub active: usize,
    pub name: String,
    pub done: u64,
    pub total: u64,
}

impl Transfers {
    pub fn new(conns: Conns, on_change: impl Fn(&Transfer) + Send + Sync + 'static) -> Self {
        Self::with_patience(conns, PATIENCE, on_change)
    }

    pub fn with_patience(
        conns: Conns,
        patience: Duration,
        on_change: impl Fn(&Transfer) + Send + Sync + 'static,
    ) -> Self {
        Self(Arc::new(Inner {
            jobs: Mutex::new(BTreeMap::new()),
            next: AtomicU64::new(1),
            turn: tokio::sync::Semaphore::new(AT_ONCE),
            conns,
            on_change: Box::new(on_change),
            patience,
        }))
    }

    pub fn list(&self) -> Vec<Transfer> {
        lock(&self.0.jobs).values().map(|j| j.view.clone()).collect()
    }

    pub fn summary(&self) -> Summary {
        let jobs = lock(&self.0.jobs);
        let mut s = Summary::default();
        for v in jobs.values().map(|j| &j.view).filter(|v| v.state.is_active()) {
            if s.active == 0 || v.state == State::Running {
                s.name = v.name.clone();
            }
            s.active += 1;
            s.done += v.done;
            s.total += v.total.unwrap_or(0);
        }
        s
    }

    /// Saves a file or folder into `dir`.
    pub fn save(&self, conn: Arc<Conn>, path: &str, is_dir: bool, name: Option<&str>, dir: &Path) -> Result<(), String> {
        // The name comes from the other PC: make it a plain, safe one.
        let name = safe_file_name(name.unwrap_or(path)).ok_or("That has a name that can't be used here.")?;
        std::fs::create_dir_all(dir).map_err(|e| format!("Can't use {}: {e}", dir.display()))?;
        let source = Source {
            fingerprint: conn.client.fingerprint(),
            share_id: conn.session.share_id,
            path: path.to_string(),
            is_dir,
            id: conn.client.source_id(conn.session.share_id, path),
        };
        let mut jobs = lock(&self.0.jobs);
        let unfinished = jobs.iter().find(|(_, j)| {
            j.view.state != State::Done
                && j.dest.parent() == Some(dir)
                && j.source.as_ref().is_some_and(|s| s.id == source.id && s.is_dir == is_dir)
        });
        if let Some((&id, job)) = unfinished {
            let running = job.view.state.is_active();
            drop(jobs);
            return if running { Err(format!("{name} is already being saved.")) } else { self.resume(id) };
        }
        // Never over something that exists: "name (1)" and so on.
        let in_use = |p: &Path| jobs.values().any(|j| j.view.state != State::Done && j.source.is_some() && j.dest == p);
        let dest = if is_dir {
            pick_folder(dir, &name, &source.id, in_use).map_err(|e| format!("Can't make a folder for {name}: {e}"))?
        } else {
            pick_destination(dir, &name, &source.id, in_use)
                .ok_or_else(|| format!("Too many files named {name} already."))?
        };
        let kind = if is_dir { "folder" } else { "file" };
        let id = self.add(&mut jobs, name, kind, Some(source), dest);
        drop(jobs);
        self.start(id, Some(conn));
        Ok(())
    }

    fn add(
        &self,
        jobs: &mut BTreeMap<u64, Job>,
        name: String,
        kind: &'static str,
        source: Option<Source>,
        dest: PathBuf,
    ) -> u64 {
        while jobs.len() >= KEEP {
            let Some(id) = jobs.iter().find(|(_, j)| j.view.state == State::Done).map(|(id, _)| *id) else { break };
            if let Some(mut old) = jobs.remove(&id) {
                old.view.state = State::Removed;
                (self.0.on_change)(&old.view);
            }
        }
        let id = self.0.next.fetch_add(1, Ordering::Relaxed);
        let view = Transfer {
            id,
            name,
            kind,
            dest: dest.display().to_string(),
            state: State::Queued,
            done: 0,
            total: None,
            files_done: 0,
            files: 0,
            message: None,
        };
        (self.0.on_change)(&view);
        jobs.insert(id, Job { view, source, dest, stop: Stop::default(), remove: false });
        id
    }

    /// Sends a file to the PC's inbox.
    pub fn send(&self, conn: Arc<Conn>, name: String, file: std::fs::File, len: u64) {
        let id = {
            let mut jobs = lock(&self.0.jobs);
            let id = self.add(&mut jobs, name.clone(), "send", None, PathBuf::new());
            if let Some(j) = jobs.get_mut(&id) {
                j.view.total = Some(len);
            }
            id
        };
        let this = self.clone();
        tauri::async_runtime::spawn(async move {
            let Some(stop) = this.stop_of(id) else { return };
            let result = {
                let turn = tokio::select! { t = this.0.turn.acquire() => t.ok(), _ = stop.wait() => None };
                if turn.is_none() {
                    Err(ClientError::Stopped)
                } else {
                    this.change(id, |v| v.state = State::Running);
                    let file = tokio::fs::File::from_std(file);
                    let sending = conn.client.send_file(&conn.session, &name, file, len, |done, _| {
                        this.change(id, |v| v.done = done);
                    });
                    tokio::select! { r = sending => r, _ = stop.wait() => Err(ClientError::Stopped) }
                }
            };
            this.change(id, |v| match &result {
                Ok(saved_as) => {
                    v.state = State::Done;
                    v.done = len;
                    v.message = (*saved_as != name).then(|| format!("Saved there as {saved_as}"));
                }
                Err(ClientError::Stopped) => v.state = State::Stopped,
                Err(e) => {
                    v.state = State::Failed;
                    v.message = Some(match e {
                        ClientError::NotFound => "This PC doesn't take files for this folder any more.".into(),
                        e if e.is_offline() => "Lost the connection to the PC. Send it again when it's back.".into(),
                        e => e.to_string(),
                    });
                }
            });
            this.ended(id);
            log_out_if_left(conn).await;
        });
    }

    pub fn stop(&self, id: u64) {
        if let Some(stop) = self.stop_of(id) {
            stop.stop();
        }
    }

    /// Continues a stopped or failed download.
    pub fn resume(&self, id: u64) -> Result<(), String> {
        let source = {
            let mut jobs = lock(&self.0.jobs);
            let Some(job) = jobs.get_mut(&id) else { return Ok(()) };
            if job.view.state.is_active() || job.view.state == State::Done {
                return Ok(());
            }
            let source = job.source.clone().ok_or("Choose the file again to send it.")?;
            if self.login_for(&source).is_none() {
                return Err("Open that folder on the PC again first, then tap Continue.".into());
            }
            job.stop = Stop::default();
            job.remove = false;
            job.view.state = State::Queued;
            job.view.message = None;
            (self.0.on_change)(&job.view);
            source
        };
        let conn = self.login_for(&source);
        self.start(id, conn);
        Ok(())
    }

    /// Takes a row off the list. If it isn't finished, it is stopped and
    /// what was unfinished is deleted.
    pub fn remove(&self, id: u64) {
        let mut jobs = lock(&self.0.jobs);
        let Some(job) = jobs.get_mut(&id) else { return };
        if job.view.state.is_active() {
            job.remove = true;
            job.stop.stop();
            return;
        }
        let Some(mut job) = jobs.remove(&id) else { return };
        drop(jobs);
        if job.view.state != State::Done && job.source.is_some() {
            discard(&job.dest);
        }
        job.view.state = State::Removed;
        (self.0.on_change)(&job.view);
    }

    fn stop_of(&self, id: u64) -> Option<Stop> {
        lock(&self.0.jobs).get(&id).map(|j| j.stop.clone())
    }

    /// The newest login to the folder a download comes from.
    fn login_for(&self, s: &Source) -> Option<Arc<Conn>> {
        let conns = lock(&self.0.conns);
        let same = |c: &Conn| c.client.fingerprint() == s.fingerprint && c.session.share_id == s.share_id;
        conns.iter().filter(|(_, c)| same(c)).max_by_key(|(id, _)| **id).map(|(_, c)| c.clone())
    }

    fn change(&self, id: u64, f: impl FnOnce(&mut Transfer)) {
        let view = {
            let mut jobs = lock(&self.0.jobs);
            let Some(job) = jobs.get_mut(&id) else { return };
            f(&mut job.view);
            job.view.clone()
        };
        (self.0.on_change)(&view);
    }

    fn start(&self, id: u64, conn: Option<Arc<Conn>>) {
        let this = self.clone();
        tauri::async_runtime::spawn(async move {
            this.run(id, conn).await;
            this.ended(id);
        });
    }

    fn ended(&self, id: u64) {
        let wanted_gone = lock(&self.0.jobs).get(&id).is_some_and(|j| j.remove);
        if wanted_gone {
            self.remove(id);
        }
    }

    async fn run(&self, id: u64, mut conn: Option<Arc<Conn>>) {
        let Some((source, dest, stop)) = ({
            let jobs = lock(&self.0.jobs);
            jobs.get(&id).and_then(|j| Some((j.source.clone()?, j.dest.clone(), j.stop.clone())))
        }) else {
            return;
        };
        let mut heard = Instant::now();
        let mut pause = Duration::from_secs(2);
        let end = loop {
            let Some(c) = conn.clone().or_else(|| self.login_for(&source)) else {
                break Err(ClientError::Unauthorized);
            };
            let before = heard;
            let result = {
                let turn = tokio::select! { t = self.0.turn.acquire() => t.ok(), _ = stop.wait() => None };
                if turn.is_none() {
                    break Err(ClientError::Stopped);
                }
                self.fetch(id, &c, &source, &dest, &stop, &mut heard).await
            };
            match result {
                Err(e) if e.is_offline() => {
                    if heard > before {
                        pause = Duration::from_secs(2); // it was working until now
                    }
                    if heard.elapsed() > self.0.patience {
                        break Err(e);
                    }
                    self.change(id, |v| v.state = State::Waiting);
                    tokio::select! { _ = tokio::time::sleep(pause) => {}, _ = stop.wait() => break Err(ClientError::Stopped) }
                    pause = (pause * 2).min(Duration::from_secs(20));
                }
                // The PC closed that login. A newer one may be open.
                Err(ClientError::Unauthorized) => match self.login_for(&source) {
                    Some(newer) if !Arc::ptr_eq(&newer, &c) => conn = Some(newer),
                    _ => break Err(ClientError::Unauthorized),
                },
                other => break other,
            }
        };
        self.change(id, |v| match end {
            Ok(note) => {
                v.state = State::Done;
                v.message = note;
            }
            Err(ClientError::Stopped) => v.state = State::Stopped,
            Err(e) => {
                v.state = State::Failed;
                v.message = Some(match e {
                    ClientError::Unauthorized => {
                        "The folder was closed on the PC. Open it again, then tap Continue.".into()
                    }
                    e if e.is_offline() => "The PC can't be reached. Tap Continue when it's back.".into(),
                    ClientError::NotFound => "It is no longer on the PC.".into(),
                    e => e.to_string(),
                });
            }
        });
        if let Some(c) = conn {
            log_out_if_left(c).await;
        }
    }

    /// One try. `heard` is moved on whenever data arrives.
    async fn fetch(
        &self,
        id: u64,
        c: &Conn,
        source: &Source,
        dest: &Path,
        stop: &Stop,
        heard: &mut Instant,
    ) -> Result<Option<String>, ClientError> {
        let mut shown = Instant::now() - Duration::from_secs(1);
        // At most five updates a second for the interface.
        let mut due = move || {
            let due = shown.elapsed() >= Duration::from_millis(200);
            if due {
                shown = Instant::now();
            }
            due
        };
        if source.is_dir {
            let saved = c
                .client
                .download_folder(&c.session, &source.path, dest, stop, |p| {
                    *heard = Instant::now();
                    if due() {
                        self.change(id, |v| {
                            v.state = State::Running;
                            (v.done, v.total) = (p.done, Some(p.total));
                            (v.files_done, v.files) = (p.files_done, p.files);
                        });
                    }
                })
                .await?;
            self.change(id, |v| {
                (v.done, v.total) = (saved.bytes, Some(saved.bytes));
                (v.files_done, v.files) = (saved.files, saved.files);
            });
            return Ok(match saved.skipped {
                0 => None,
                1 => Some("1 file couldn't be saved.".into()),
                n => Some(format!("{n} files couldn't be saved.")),
            });
        }
        let bytes = c
            .client
            .download_until(&c.session, &source.path, dest, stop, |done, total| {
                *heard = Instant::now();
                if due() {
                    self.change(id, |v| {
                        v.state = State::Running;
                        (v.done, v.total) = (done, total);
                    });
                }
            })
            .await?;
        self.change(id, |v| (v.done, v.total) = (bytes, Some(bytes)));
        Ok(None)
    }
}

/// The folder was left while this was running: nobody else uses the login
/// any more, so end it.
async fn log_out_if_left(conn: Arc<Conn>) {
    if let Ok(c) = Arc::try_unwrap(conn) {
        let _ = c.client.logout(c.session).await;
    }
}
