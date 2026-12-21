//! HTTPS client for an R3-Drive server: pins the server certificate, runs the
//! password handshake, lists folders and downloads files with resume.
//! Shared by the CLI now and the GUI / Android app later.

use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use http_body_util::{BodyExt, Full, Limited};
use hyper::{body::Bytes, header, HeaderMap, Method, Request, StatusCode};
use hyper_util::rt::TokioIo;
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use rustls::pki_types::ServerName;
use serde::{de::DeserializeOwned, Serialize};
use sha2::{Digest, Sha256};
use tokio::{io::AsyncWriteExt, net::TcpStream};
use tokio_rustls::TlsConnector;
use uuid::Uuid;

use crate::{
    auth::{
        b64, unb64, AuthError, AuthParams, ClientHandshake, FinishRequest, FinishResponse, StartRequest,
        StartResponse,
    },
    downloads::{self, PartInfo},
    server::{Entry, ErrorBody},
    share::ShareInfo,
    tls::{self, Fingerprint},
};

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("network error: {0}")]
    Io(#[from] std::io::Error),
    #[error("HTTP error: {0}")]
    Http(#[from] hyper::Error),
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
}

type Result<T> = std::result::Result<T, ClientError>;

/// A logged-in session for one share. Keep it in memory only.
pub struct Session {
    pub share_id: Uuid,
    token: String,
}

impl Session {
    pub fn token(&self) -> &str {
        &self.token
    }
}

pub struct Client {
    addr: SocketAddr,
    fingerprint: Fingerprint,
    connector: TlsConnector,
    seen: Arc<Mutex<Option<Fingerprint>>>,
}

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a server may take to start answering a request (login runs the
/// deliberately slow Argon2 there, so this is generous).
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(30);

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

/// Largest reply read into memory (a folder listing, an error message), so a
/// misbehaving server can't make the app run out of memory. File downloads
/// are streamed to disk and not limited by this.
const MAX_REPLY_BYTES: usize = 32 * 1024 * 1024;

fn protocol(e: impl std::fmt::Display) -> ClientError {
    ClientError::Protocol(e.to_string())
}

async fn body_bytes(res: hyper::Response<hyper::body::Incoming>) -> Result<Bytes> {
    match Limited::new(res.into_body(), MAX_REPLY_BYTES).collect().await {
        Ok(c) => Ok(c.to_bytes()),
        Err(e) => Err(match e.downcast::<hyper::Error>() {
            Ok(h) => ClientError::Http(*h),
            Err(e) => protocol(format!("reply too large ({e})")),
        }),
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
        Self { addr, fingerprint, connector: TlsConnector::from(cfg), seen }
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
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
        let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(tls)).await?;
        let task = tokio::spawn(async move {
            let _ = conn.await;
        });
        let closer = Closer::from_abort_handle(task.abort_handle());

        let mut b = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, self.addr.to_string());
        if let Some(t) = token {
            b = b.header(header::AUTHORIZATION, format!("Bearer {t}"));
        }
        for (k, v) in extra {
            b = b.header(k, v);
        }
        if body.is_some() {
            b = b.header(header::CONTENT_TYPE, "application/json");
        }
        let req = b.body(Full::new(Bytes::from(body.unwrap_or_default()))).map_err(protocol)?;
        match tokio::time::timeout(RESPONSE_TIMEOUT, sender.send_request(req)).await {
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
            let res = self.send(Method::GET, &uri, Some(&session.token), &extra, None).await?;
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
                    (tokio::fs::OpenOptions::new().append(true).open(&part).await?, existing)
                }
                StatusCode::OK => {
                    // Emptied first, then the note, then data: however this
                    // is interrupted, a note never vouches for other data.
                    let file = tokio::fs::File::create(&part).await?;
                    let note = serde_json::to_vec(&now(0)).map_err(protocol)?;
                    tokio::fs::write(downloads::info_path(dest), note).await?;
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
            while let Some(frame) = body.frame().await {
                let frame = frame?;
                if let Some(data) = frame.data_ref() {
                    file.write_all(data).await?;
                    done += data.len() as u64;
                    progress(done, total);
                }
            }
            file.flush().await?;
            drop(file); // Windows can't rename an open file.
            if total.is_some_and(|t| t != done) {
                return Err(protocol("the download ended early; try again to continue it"));
            }
            if dest.symlink_metadata().is_ok() {
                return Err(ClientError::Exists(dest.to_path_buf()));
            }
            tokio::fs::rename(&part, dest).await?;
            let _ = tokio::fs::remove_file(downloads::info_path(dest)).await;
            return Ok(done);
        }
    }
}
