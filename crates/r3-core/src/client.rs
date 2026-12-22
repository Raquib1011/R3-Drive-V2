//! HTTPS client for an R3-Drive server: pins the server certificate, runs the
//! password handshake, lists folders and downloads files with resume.
//! Shared by the CLI now and the GUI / Android app later.

use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    task::{Context, Poll},
    time::Duration,
};

use http_body_util::{combinators::BoxBody, BodyExt, Full};
use hyper::{
    body::{Bytes, Frame, Incoming, SizeHint},
    header, HeaderMap, Method, Request, StatusCode,
};
use hyper_util::rt::TokioIo;
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use rustls::pki_types::ServerName;
use serde::{de::DeserializeOwned, Serialize};
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncRead, AsyncWriteExt, ReadBuf},
    net::TcpStream,
};
use tokio_rustls::TlsConnector;
use uuid::Uuid;

use crate::{
    auth::{
        b64, unb64, AuthError, AuthParams, ClientHandshake, FinishRequest, FinishResponse, StartRequest,
        StartResponse,
    },
    downloads::{self, PartInfo},
    server::{Entry, ErrorBody, Sent},
    share::ShareInfo,
    tls::{self, Fingerprint},
};

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("network error: {0}")]
    Io(#[from] std::io::Error),
    #[error("network error: {0}")]
    Http(#[from] hyper::Error),
    /// This device's own disk, not the network.
    #[error("can't save the file here: {0}")]
    Disk(#[source] std::io::Error),
    #[error("the PC doesn't have enough free space")]
    Full,
    #[error("the PC is busy; try again in a moment")]
    Busy,
    #[error("{0}")]
    Auth(#[from] AuthError),
    #[error("this is not the trusted server: its certificate fingerprint is different")]
    WrongServer,
    #[error("not found")]
    NotFound,
    #[error("not logged in, or the session expired")]
    Unauthorized,
    #[error("server error {0}: {1}")]
    Server(StatusCode, String),
    #[error("unexpected response from server: {0}")]
    Protocol(String),
    #[error("{} already exists", .0.display())]
    Exists(PathBuf),
    #[error("stopped")]
    Stopped,
}

impl ClientError {
    /// The PC can't be reached right now; the same request may work later.
    pub fn is_offline(&self) -> bool {
        matches!(self, Self::Io(_) | Self::Http(_))
    }
}

/// Stops a transfer from elsewhere (a Stop button).
#[derive(Clone)]
pub struct Stop(Arc<tokio::sync::watch::Sender<bool>>);

impl Default for Stop {
    fn default() -> Self {
        Self(Arc::new(tokio::sync::watch::channel(false).0))
    }
}

impl Stop {
    pub fn stop(&self) {
        self.0.send_replace(true);
    }

    pub fn is_stopped(&self) -> bool {
        *self.0.borrow()
    }

    /// Returns once `stop` has been called.
    pub async fn wait(&self) {
        let mut changes = self.0.subscribe();
        let _ = changes.wait_for(|stopped| *stopped).await;
    }
}

type Result<T> = std::result::Result<T, ClientError>;

/// A logged-in session for one share. Keep it in memory only.
pub struct Session {
    pub share_id: Uuid,
    token: String,
}

impl Session {
    /// A session from its parts (for tests).
    #[doc(hidden)]
    pub fn with_token(share_id: Uuid, token: String) -> Self {
        Self { share_id, token }
    }

    pub fn token(&self) -> &str {
        &self.token
    }
}

pub struct Client {
    addr: SocketAddr,
    fingerprint: Fingerprint,
    connector: TlsConnector,
    seen: Arc<Mutex<Option<Fingerprint>>>,
    stall: Duration,
}

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a server may take to start answering a request (login runs the
/// deliberately slow Argon2 there, so this is generous).
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(30);
/// A transfer that moves nothing for this long has lost the PC.
const STALL_TIMEOUT: Duration = Duration::from_secs(30);

fn timed_out() -> ClientError {
    ClientError::Io(std::io::Error::from(std::io::ErrorKind::TimedOut))
}

/// Closes the connection a response arrives on. Dropping the response body
/// does that too, but only once someone polls it: a stream that a video
/// player stopped reading would otherwise keep a connection to the server
/// open (and the server allows each device only so many).
#[derive(Debug, Clone)]
pub struct Closer(tokio::task::AbortHandle);

impl Closer {
    /// Closes by aborting that task (it owns the connection).
    pub fn from_abort_handle(task: tokio::task::AbortHandle) -> Self {
        Self(task)
    }

    pub fn close(&self) {
        self.0.abort();
    }
}

type Sender = hyper::client::conn::http1::SendRequest<BoxBody<Bytes, std::io::Error>>;

struct CloseOnDrop(Closer);

impl Drop for CloseOnDrop {
    fn drop(&mut self) {
        self.0.close();
    }
}

/// Largest reply read into memory (a folder listing, an error message), so a
/// misbehaving server can't make the app run out of memory. File downloads
/// are streamed to disk and not limited by this.
const MAX_REPLY_BYTES: usize = 32 * 1024 * 1024;

fn protocol(e: impl std::fmt::Display) -> ClientError {
    ClientError::Protocol(e.to_string())
}

/// The next piece of a reply. A PC that sends nothing for `STALL_TIMEOUT`
/// is gone (switched off, out of Wi-Fi), even if nothing says so.
async fn next_data(body: &mut Incoming, stall: Duration) -> Result<Option<Bytes>> {
    loop {
        match tokio::time::timeout(stall, body.frame()).await {
            Err(_) => return Err(timed_out()),
            Ok(None) => return Ok(None),
            Ok(Some(frame)) => {
                if let Ok(data) = frame?.into_data() {
                    return Ok(Some(data));
                }
            }
        }
    }
}

async fn body_bytes(res: hyper::Response<Incoming>) -> Result<Bytes> {
    let mut body = res.into_body();
    let mut all = Vec::new();
    while let Some(data) = next_data(&mut body, STALL_TIMEOUT).await? {
        if all.len() + data.len() > MAX_REPLY_BYTES {
            return Err(protocol("reply too large"));
        }
        all.extend_from_slice(&data);
    }
    Ok(all.into())
}

/// A file on its way to the PC, read as it is sent.
struct Upload<R> {
    from: R,
    left: u64,
    sent: Arc<AtomicU64>,
}

impl<R: AsyncRead + Unpin> hyper::body::Body for Upload<R> {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<std::io::Result<Frame<Bytes>>>> {
        if self.left == 0 {
            return Poll::Ready(None);
        }
        let mut space = vec![0u8; self.left.min(64 * 1024) as usize];
        let mut buf = ReadBuf::new(&mut space);
        std::task::ready!(Pin::new(&mut self.from).poll_read(cx, &mut buf))?;
        let n = buf.filled().len();
        if n == 0 {
            // The file got shorter while it was being sent.
            return Poll::Ready(Some(Err(std::io::ErrorKind::UnexpectedEof.into())));
        }
        self.left -= n as u64;
        self.sent.fetch_add(n as u64, Ordering::Relaxed);
        space.truncate(n);
        Poll::Ready(Some(Ok(Frame::data(space.into()))))
    }

    fn is_end_stream(&self) -> bool {
        self.left == 0
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.left)
    }
}

/// Start of `Content-Range: bytes START-END/TOTAL`.
fn range_start(headers: &HeaderMap) -> Option<u64> {
    let v = headers.get(header::CONTENT_RANGE)?.to_str().ok()?;
    v.strip_prefix("bytes ")?.split('-').next()?.trim().parse().ok()
}

fn error_from(status: StatusCode, body: &[u8]) -> ClientError {
    let Ok(e) = serde_json::from_slice::<ErrorBody>(body) else {
        return ClientError::Server(status, String::from_utf8_lossy(body).into_owned());
    };
    match e.error.as_str() {
        "wrong_password" => AuthError::WrongPassword { attempts_left: e.attempts_left.unwrap_or(0) }.into(),
        "locked" => AuthError::Locked { retry_after: Duration::from_secs(e.retry_after.unwrap_or(60)) }.into(),
        "not_found" => ClientError::NotFound,
        "unauthorized" => ClientError::Unauthorized,
        "full" => ClientError::Full,
        "too_many_requests" => ClientError::Busy,
        _ => ClientError::Server(status, e.error),
    }
}

/// Encodes a share-relative path for use in a URL path, segment by segment.
fn encode_path(path: &str) -> String {
    path.split(['/', '\\'])
        .filter(|s| !s.is_empty())
        .map(|s| utf8_percent_encode(s, NON_ALPHANUMERIC).to_string())
        .collect::<Vec<_>>()
        .join("/")
}

/// Connects without trusting anything and returns the fingerprint of the
/// certificate the server presents. Sends no data. Show the result to the
/// user so they can compare it with the one on the sharing computer.
pub async fn fetch_fingerprint(addr: SocketAddr) -> Result<Fingerprint> {
    let (cfg, seen) = tls::client_config(None);
    let tcp = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(addr))
        .await
        .map_err(|_| std::io::Error::from(std::io::ErrorKind::TimedOut))??;
    // The certificate is recorded during the handshake; the result doesn't matter.
    let _ = tokio::time::timeout(
        CONNECT_TIMEOUT,
        TlsConnector::from(cfg).connect(ServerName::from(addr.ip()), tcp),
    )
    .await;
    let fp = *seen.lock().unwrap_or_else(|e| e.into_inner());
    fp.ok_or_else(|| protocol("server did not present a certificate"))
}

impl Client {
    pub fn new(addr: SocketAddr, fingerprint: Fingerprint) -> Self {
        let (cfg, seen) = tls::client_config(Some(fingerprint));
        Self { addr, fingerprint, connector: TlsConnector::from(cfg), seen, stall: STALL_TIMEOUT }
    }

    /// Gives up on a silent PC sooner (for tests).
    pub fn with_stall_timeout(mut self, stall: Duration) -> Self {
        self.stall = stall;
        self
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn fingerprint(&self) -> Fingerprint {
        self.fingerprint
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        token: Option<&str>,
        extra: &[(header::HeaderName, String)],
        body: Option<Vec<u8>>,
    ) -> Result<hyper::Response<hyper::body::Incoming>> {
        Ok(self.send_with_closer(method, path, token, extra, body).await?.0)
    }

    async fn send_with_closer(
        &self,
        method: Method,
        path: &str,
        token: Option<&str>,
        extra: &[(header::HeaderName, String)],
        body: Option<Vec<u8>>,
    ) -> Result<(hyper::Response<hyper::body::Incoming>, Closer)> {
        let json = body.is_some();
        let body = Full::new(Bytes::from(body.unwrap_or_default())).map_err(|e| match e {}).boxed();
        let mut b = self.request(method, path, token, extra);
        if json {
            b = b.header(header::CONTENT_TYPE, "application/json");
        }
        let (mut sender, closer) = self.connect().await?;
        let answer = sender.send_request(b.body(body).map_err(protocol)?);
        match tokio::time::timeout(RESPONSE_TIMEOUT, answer).await {
            Ok(Ok(res)) => Ok((res, closer)),
            Ok(Err(e)) => {
                closer.close();
                Err(e.into())
            }
            Err(_) => {
                closer.close();
                Err(timed_out())
            }
        }
    }

    fn request(
        &self,
        method: Method,
        path: &str,
        token: Option<&str>,
        extra: &[(header::HeaderName, String)],
    ) -> hyper::http::request::Builder {
        let mut b = Request::builder().method(method).uri(path).header(header::HOST, self.addr.to_string());
        if let Some(t) = token {
            b = b.header(header::AUTHORIZATION, format!("Bearer {t}"));
        }
        for (k, v) in extra {
            b = b.header(k, v);
        }
        b
    }

    /// Opens a connection and checks the PC's certificate.
    async fn connect(&self) -> Result<(Sender, Closer)> {
        let tcp = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(self.addr))
            .await
            .map_err(|_| timed_out())??;
        tcp.set_nodelay(true)?;
        let tls = tokio::time::timeout(CONNECT_TIMEOUT, self.connector.connect(ServerName::from(self.addr.ip()), tcp))
            .await
            .map_err(|_| timed_out())?
            .map_err(|e| {
                let seen = *self.seen.lock().unwrap_or_else(|p| p.into_inner());
                match seen {
                    Some(fp) if fp != self.fingerprint => ClientError::WrongServer,
                    _ => ClientError::Io(e),
                }
            })?;
        let (sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(tls)).await?;
        let task = tokio::spawn(async move {
            let _ = conn.await;
        });
        Ok((sender, Closer::from_abort_handle(task.abort_handle())))
    }

    async fn read_json<T: DeserializeOwned>(res: hyper::Response<hyper::body::Incoming>) -> Result<T> {
        let status = res.status();
        let bytes = body_bytes(res).await?;
        if status.is_success() {
            serde_json::from_slice(&bytes).map_err(protocol)
        } else {
            Err(error_from(status, &bytes))
        }
    }

    async fn get_json<T: DeserializeOwned>(&self, path: &str, token: Option<&str>) -> Result<T> {
        Self::read_json(self.send(Method::GET, path, token, &[], None).await?).await
    }

    async fn post_json<B: Serialize, T: DeserializeOwned>(&self, path: &str, body: &B) -> Result<T> {
        let body = serde_json::to_vec(body).map_err(protocol)?;
        Self::read_json(self.send(Method::POST, path, None, &[], Some(body)).await?).await
    }

    pub async fn shares(&self) -> Result<Vec<ShareInfo>> {
        self.get_json("/api/shares", None).await
    }

    /// Finds a share by name (case-insensitive).
    pub async fn find_share(&self, name: &str) -> Result<ShareInfo> {
        self.shares()
            .await?
            .into_iter()
            .find(|s| s.name.eq_ignore_ascii_case(name.trim()))
            .ok_or(ClientError::NotFound)
    }

    /// SPAKE2 login. The password never leaves this function.
    pub async fn login(&self, share_id: Uuid, password: &str) -> Result<Session> {
        let p: AuthParams = self.get_json(&format!("/api/shares/{share_id}/auth"), None).await?;
        let salt = unb64(&p.salt).ok_or_else(|| protocol("bad salt"))?;
        let password = password.to_string();
        let params = p.params;
        let hs = tokio::task::spawn_blocking(move || ClientHandshake::start(&password, &salt, params))
            .await
            .map_err(protocol)??;

        let start: StartResponse = self
            .post_json(
                &format!("/api/shares/{share_id}/auth/start"),
                &StartRequest { msg: b64(hs.message()) },
            )
            .await?;
        let msg_b = unb64(&start.msg).ok_or_else(|| protocol("bad SPAKE2 message"))?;
        let confirm = hs.finish(&msg_b, self.fingerprint, share_id)?;

        let fin: FinishResponse = self
            .post_json(
                &format!("/api/shares/{share_id}/auth/finish"),
                &FinishRequest { handshake: start.handshake, confirm: b64(&confirm.client_tag) },
            )
            .await?;
        let server_tag = unb64(&fin.confirm).ok_or_else(|| protocol("bad confirmation"))?;
        confirm.verify_server(&server_tag)?;
        Ok(Session { share_id, token: fin.token })
    }

    pub async fn logout(&self, session: Session) -> Result<()> {
        let path = format!("/api/shares/{}/auth/logout", session.share_id);
        self.send(Method::POST, &path, Some(&session.token), &[], None).await?;
        Ok(())
    }

    pub async fn list(&self, session: &Session, path: &str) -> Result<Vec<Entry>> {
        let uri = format!(
            "/api/shares/{}/list?path={}",
            session.share_id,
            utf8_percent_encode(path, NON_ALPHANUMERIC)
        );
        self.get_json(&uri, Some(&session.token)).await
    }

    /// Raw GET of a file, passing `range` through. For streaming proxies:
    /// the caller handles the status code (200, 206, 416, errors).
    pub async fn fetch(
        &self,
        session: &Session,
        remote: &str,
        range: Option<&str>,
    ) -> Result<hyper::Response<hyper::body::Incoming>> {
        Ok(self.fetch_with_closer(session, remote, range).await?.0)
    }

    /// Like `fetch`, plus a `Closer` that ends the connection on demand
    /// (the streaming proxy closes streams a player has abandoned).
    pub async fn fetch_with_closer(
        &self,
        session: &Session,
        remote: &str,
        range: Option<&str>,
    ) -> Result<(hyper::Response<hyper::body::Incoming>, Closer)> {
        let uri = format!("/api/shares/{}/file/{}", session.share_id, encode_path(remote));
        let extra: Vec<_> = range.map(|r| (header::RANGE, r.to_string())).into_iter().collect();
        self.send_with_closer(Method::GET, &uri, Some(&session.token), &extra, None).await
    }

    /// The first `limit` bytes of a file, and whether there is more of it.
    pub async fn read_start(&self, session: &Session, remote: &str, limit: usize) -> Result<(Vec<u8>, bool)> {
        // One byte more than wanted tells whether that was all.
        let res = self.fetch(session, remote, Some(&format!("bytes=0-{limit}"))).await?;
        match res.status() {
            // An empty file has no first byte.
            StatusCode::RANGE_NOT_SATISFIABLE => return Ok((Vec::new(), false)),
            s if s.is_success() => {}
            s => return Err(error_from(s, &body_bytes(res).await?)),
        }
        let mut body = res.into_body();
        let mut all = Vec::new();
        while all.len() <= limit {
            let Some(data) = next_data(&mut body, self.stall).await? else { break };
            all.extend_from_slice(&data);
        }
        let more = all.len() > limit;
        all.truncate(limit);
        Ok((all, more))
    }

    /// The small preview of a file. `NotFound` if there is none (or the PC
    /// runs an older R3-Drive, which makes none).
    pub async fn thumb(&self, session: &Session, remote: &str) -> Result<Bytes> {
        let uri = format!("/api/shares/{}/thumb/{}", session.share_id, encode_path(remote));
        let res = self.send(Method::GET, &uri, Some(&session.token), &[], None).await?;
        let status = res.status();
        let bytes = body_bytes(res).await?;
        if status.is_success() { Ok(bytes) } else { Err(error_from(status, &bytes)) }
    }

    /// Sends a file (`len` bytes of `from`) to the PC's inbox and returns the
    /// name it got there. `progress(sent, total)` is called now and then.
    pub async fn send_file(
        &self,
        session: &Session,
        name: &str,
        from: impl AsyncRead + Send + Sync + Unpin + 'static,
        len: u64,
        mut progress: impl FnMut(u64, u64),
    ) -> Result<String> {
        let uri = format!("/api/shares/{}/inbox/{}", session.share_id, utf8_percent_encode(name, NON_ALPHANUMERIC));
        let sent = Arc::new(AtomicU64::new(0));
        let req = self
            .request(Method::PUT, &uri, Some(&session.token), &[(header::CONTENT_LENGTH, len.to_string())])
            .body(Upload { from, left: len, sent: sent.clone() }.boxed())
            .map_err(protocol)?;
        let (mut sender, closer) = self.connect().await?;
        // However this ends (also when it is cancelled), the connection does.
        let _end = CloseOnDrop(closer);
        let answer = sender.send_request(req);
        tokio::pin!(answer);
        let (mut last, mut quiet) = (0, Duration::ZERO);
        let tick = Duration::from_millis(250);
        let res = loop {
            match tokio::time::timeout(tick, &mut answer).await {
                Ok(res) => break res?,
                Err(_) => {
                    let now = sent.load(Ordering::Relaxed);
                    quiet = if now == last { quiet + tick } else { Duration::ZERO };
                    last = now;
                    if quiet >= self.stall {
                        return Err(timed_out());
                    }
                    progress(now, len);
                }
            }
        };
        let done: Sent = Self::read_json(res).await?;
        progress(len, len);
        Ok(done.name)
    }

    /// Names one file on one PC (its certificate, the share, the path), to
    /// tell an unfinished download of it from one of another file.
    pub fn source_id(&self, share_id: Uuid, remote: &str) -> String {
        let mut h = Sha256::new();
        h.update(self.fingerprint);
        h.update(share_id.as_bytes());
        h.update(encode_path(remote));
        h.finalize().iter().map(|b| format!("{b:02x}")).collect()
    }

    /// Downloads `remote` to `dest`, which must not exist yet (pick it with
    /// `downloads::pick_destination`; an existing file is never replaced).
    /// Data goes to `dest.r3part` first: if that is already there from an
    /// interrupted download of the same file, and the file hasn't changed,
    /// only the rest is fetched. The file gets its real name once complete.
    /// `progress(done, total)` is called as data arrives. Returns the final
    /// size.
    pub async fn download(
        &self,
        session: &Session,
        remote: &str,
        dest: &Path,
        progress: impl FnMut(u64, Option<u64>),
    ) -> Result<u64> {
        self.download_until(session, remote, dest, &Stop::default(), progress).await
    }

    /// Like `download`, but `stop` ends it with `ClientError::Stopped`. What
    /// has arrived is kept, to continue later.
    pub async fn download_until(
        &self,
        session: &Session,
        remote: &str,
        dest: &Path,
        stop: &Stop,
        mut progress: impl FnMut(u64, Option<u64>),
    ) -> Result<u64> {
        if dest.symlink_metadata().is_ok() {
            return Err(ClientError::Exists(dest.to_path_buf()));
        }
        let part = downloads::partial_path(dest);
        let uri = format!("/api/shares/{}/file/{}", session.share_id, encode_path(remote));
        let source = self.source_id(session.share_id, remote);
        // Continue only what is known to be the start of this very file.
        let begun = PartInfo::read(dest).filter(|i| i.source == source);
        let mut resume = begun.is_some();
        loop {
            let existing = if resume { tokio::fs::metadata(&part).await.map(|m| m.len()).unwrap_or(0) } else { 0 };
            let extra = if existing > 0 {
                vec![(header::RANGE, format!("bytes={existing}-"))]
            } else {
                Vec::new()
            };
            let res = tokio::select! {
                res = self.send(Method::GET, &uri, Some(&session.token), &extra, None) => res?,
                _ = stop.wait() => return Err(ClientError::Stopped),
            };
            let status = res.status();
            let len: Option<u64> = res
                .headers()
                .get(header::CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse().ok());

            let modified = res.headers().get(header::LAST_MODIFIED).and_then(|v| v.to_str().ok()).map(str::to_string);
            let now = |done: u64| PartInfo {
                source: source.clone(),
                total: len.map(|n| n + done),
                modified: modified.clone(),
            };

            let (mut file, mut done) = match status {
                StatusCode::PARTIAL_CONTENT
                    if existing > 0
                        && range_start(res.headers()) == Some(existing)
                        && begun.as_ref() == Some(&now(existing)) =>
                {
                    (tokio::fs::OpenOptions::new().append(true).open(&part).await.map_err(ClientError::Disk)?, existing)
                }
                StatusCode::OK => {
                    // Emptied first, then the note, then data: however this
                    // is interrupted, a note never vouches for other data.
                    let file = tokio::fs::File::create(&part).await.map_err(ClientError::Disk)?;
                    let note = serde_json::to_vec(&now(0)).map_err(protocol)?;
                    tokio::fs::write(downloads::info_path(dest), note).await.map_err(ClientError::Disk)?;
                    (file, 0)
                }
                // The unfinished part doesn't match the file on the server
                // (it changed, or got smaller): start over, once.
                StatusCode::PARTIAL_CONTENT | StatusCode::RANGE_NOT_SATISFIABLE if resume => {
                    resume = false;
                    continue;
                }
                _ => {
                    let bytes = body_bytes(res).await?;
                    return Err(error_from(status, &bytes));
                }
            };
            let total = len.map(|n| n + done);

            let mut body = res.into_body();
            // However it ends, everything is written before the file is let
            // go: the next try starts from its length.
            let ended = loop {
                let data = tokio::select! {
                    data = next_data(&mut body, self.stall) => data,
                    _ = stop.wait() => Err(ClientError::Stopped),
                };
                match data {
                    Ok(Some(data)) => {
                        file.write_all(&data).await.map_err(ClientError::Disk)?;
                        done += data.len() as u64;
                        progress(done, total);
                    }
                    Ok(None) => break Ok(()),
                    Err(e) => break Err(e),
                }
            };
            file.flush().await.map_err(ClientError::Disk)?;
            ended?;
            drop(file); // Windows can't rename an open file.
            if total.is_some_and(|t| t != done) {
                return Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "the connection was cut").into());
            }
            if dest.symlink_metadata().is_ok() {
                return Err(ClientError::Exists(dest.to_path_buf()));
            }
            tokio::fs::rename(&part, dest).await.map_err(ClientError::Disk)?;
            let _ = tokio::fs::remove_file(downloads::info_path(dest)).await;
            return Ok(done);
        }
    }
}
