use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    pin::Pin,
    sync::{Arc, Mutex, RwLock, RwLockReadGuard},
    task::{Context, Poll},
    time::{Duration, Instant, SystemTime},
};

use axum::{
    body::{Body, Bytes},
    extract::{ConnectInfo, Path as AxPath, Query, Request, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post, put},
    Json, Router,
};
use hyper::body::{Frame, SizeHint};
use hyper_util::rt::{TokioIo, TokioTimer};
use serde::{Deserialize, Serialize};
use tower::ServiceExt;
use tower_http::services::ServeFile;
use uuid::Uuid;

use crate::{
    activity::{Activity, Doing},
    auth::{
        b64, unb64, Alive, AuthError, AuthParams, AuthState, FinishRequest, FinishResponse, StartRequest,
        StartResponse,
    },
    inbox::{Inbox, InboxError},
    safe_path::{self, PathError},
    share::{Share, ShareInfo},
    thumbs::{self, Thumbs},
    tls::Fingerprint,
};

#[derive(Clone)]
pub struct AppState {
    shares: Arc<RwLock<HashMap<Uuid, Share>>>,
    auth: Arc<AuthState>,
    activity: Arc<Activity>,
    thumbs: Arc<Thumbs>,
    inbox: Inbox,
}

impl AppState {
    /// `fingerprint`: SHA-256 of the TLS certificate this server presents.
    pub fn new(shares: Vec<Share>, fingerprint: Fingerprint) -> Self {
        Self {
            shares: Arc::new(RwLock::new(by_id(shares))),
            auth: Arc::new(AuthState::new(fingerprint)),
            activity: Arc::new(Activity::default()),
            thumbs: Arc::new(Thumbs::default()),
            inbox: Inbox::default(),
        }
    }

    pub fn auth(&self) -> &AuthState {
        &self.auth
    }

    /// Who is using the shares right now (for this PC's own screen only).
    pub fn activity(&self) -> Arc<Activity> {
        self.activity.clone()
    }

    /// Files people have sent to this PC.
    pub fn inbox(&self) -> Inbox {
        self.inbox.clone()
    }

    /// Changes what is shared without disturbing anyone else: devices stay
    /// logged in to every share that keeps its folder and password. Those in
    /// a share that is gone, or moved, or has a new password, are cut off,
    /// even in the middle of a file.
    pub fn replace_shares(&self, shares: Vec<Share>) {
        let new = by_id(shares);
        // Held while sessions are ended, so nobody can log in to the old
        // version of a share in between.
        let mut current = self.shares.write().unwrap_or_else(|e| e.into_inner());
        for (id, old) in current.iter() {
            if !new.get(id).is_some_and(|s| s.same_access(old)) {
                self.auth.end_share(*id);
                self.activity.end_share(*id);
            }
        }
        *current = new;
    }

    fn shares(&self) -> RwLockReadGuard<'_, HashMap<Uuid, Share>> {
        self.shares.read().unwrap_or_else(|e| e.into_inner())
    }

    fn share(&self, id: Uuid) -> Result<Share, ApiError> {
        self.shares().get(&id).cloned().ok_or(ApiError::NotFound)
    }
}

fn by_id(shares: Vec<Share>) -> HashMap<Uuid, Share> {
    shares.into_iter().map(|s| (s.id, s)).collect()
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/api/shares", get(list_shares))
        .route("/api/shares/{id}/auth", get(auth_params))
        .route("/api/shares/{id}/auth/start", post(auth_start))
        .route("/api/shares/{id}/auth/finish", post(auth_finish))
        .route("/api/shares/{id}/auth/logout", post(auth_logout))
        .route("/api/shares/{id}/list", get(list_dir))
        .route("/api/shares/{id}/file/{*path}", get(get_file))
        .route("/api/shares/{id}/thumb/{*path}", get(get_thumb))
        .route("/api/shares/{id}/inbox/{name}", put(put_inbox))
        .with_state(state)
}

/// Open connections allowed from one device, and in total. Far more than
/// browsing and streaming need; stops one device from using up the server.
pub const MAX_CONNS_PER_IP: usize = 64;
pub const MAX_CONNS_TOTAL: usize = 512;

#[derive(Default)]
struct ConnCounts {
    total: usize,
    per_ip: HashMap<IpAddr, usize>,
}

/// One counted connection; dropping it frees the slot.
struct ConnSlot {
    counts: Arc<Mutex<ConnCounts>>,
    ip: IpAddr,
}

impl ConnSlot {
    fn take(counts: &Arc<Mutex<ConnCounts>>, ip: IpAddr) -> Option<Self> {
        let mut c = counts.lock().unwrap_or_else(|e| e.into_inner());
        let n = c.per_ip.get(&ip).copied().unwrap_or(0);
        if c.total >= MAX_CONNS_TOTAL || n >= MAX_CONNS_PER_IP {
            return None;
        }
        c.total += 1;
        c.per_ip.insert(ip, n + 1);
        Some(Self { counts: counts.clone(), ip })
    }
}

impl Drop for ConnSlot {
    fn drop(&mut self) {
        let mut c = self.counts.lock().unwrap_or_else(|e| e.into_inner());
        c.total = c.total.saturating_sub(1);
        if let Some(n) = c.per_ip.get_mut(&self.ip) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                c.per_ip.remove(&self.ip);
            }
        }
    }
}

/// Serves the API over TLS. Plain HTTP is never offered. Dropping this (or
/// aborting its task) closes every open connection too, so when sharing is
/// turned off nothing keeps being sent.
pub async fn serve_tls(
    listener: tokio::net::TcpListener,
    state: AppState,
    tls: Arc<rustls::ServerConfig>,
) -> std::io::Result<()> {
    let acceptor = tokio_rustls::TlsAcceptor::from(tls);
    let app = router(state);
    let counts = Arc::new(Mutex::new(ConnCounts::default()));
    // Owns the connections: they end when this function does.
    let mut conns = tokio::task::JoinSet::new();
    loop {
        let accepted = tokio::select! {
            accepted = listener.accept() => accepted,
            // Forget connections that have finished.
            Some(_) = conns.join_next() => continue,
        };
        let (tcp, remote) = match accepted {
            Ok(conn) => conn,
            Err(_) => {
                // e.g. out of file handles: back off instead of spinning.
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let Some(slot) = ConnSlot::take(&counts, client_ip(remote)) else {
            drop(tcp);
            continue;
        };
        let acceptor = acceptor.clone();
        let app = app.clone();
        conns.spawn(async move {
            let _slot = slot;
            let Ok(Ok(stream)) = tokio::time::timeout(Duration::from_secs(10), acceptor.accept(tcp)).await
            else {
                return;
            };
            let svc = hyper::service::service_fn(move |mut req: hyper::Request<hyper::body::Incoming>| {
                req.extensions_mut().insert(ConnectInfo(remote));
                let app = app.clone();
                async move { app.oneshot(req.map(Body::new)).await }
            });
            let _ = hyper::server::conn::http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(Duration::from_secs(20))
                .serve_connection(TokioIo::new(stream), svc)
                .await;
        });
    }
}

// ---------- errors ----------

#[derive(Debug, PartialEq, Eq)]
pub enum ApiError {
    NotFound,
    BadRequest,
    Unauthorized,
    WrongPassword { attempts_left: u32 },
    Locked { retry_after_secs: u64 },
    TooManyRequests,
    /// No room for a file sent to this PC.
    Full,
    Internal,
}

/// JSON body of every error response.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ErrorBody {
    pub error: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempts_left: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after: Option<u64>,
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (code, error, attempts_left, retry_after) = match self {
            ApiError::NotFound => (StatusCode::NOT_FOUND, "not_found", None, None),
            ApiError::BadRequest => (StatusCode::BAD_REQUEST, "bad_request", None, None),
            ApiError::Unauthorized => (StatusCode::UNAUTHORIZED, "unauthorized", None, None),
            ApiError::WrongPassword { attempts_left } => {
                (StatusCode::UNAUTHORIZED, "wrong_password", Some(attempts_left), None)
            }
            ApiError::Locked { retry_after_secs } => {
                (StatusCode::TOO_MANY_REQUESTS, "locked", None, Some(retry_after_secs))
            }
            ApiError::TooManyRequests => (StatusCode::TOO_MANY_REQUESTS, "too_many_requests", None, None),
            ApiError::Full => (StatusCode::INSUFFICIENT_STORAGE, "full", None, None),
            ApiError::Internal => (StatusCode::INTERNAL_SERVER_ERROR, "internal", None, None),
        };
        let body = ErrorBody { error: error.to_string(), attempts_left, retry_after };
        let mut res = (code, Json(body)).into_response();
        if let Some(secs) = retry_after {
            res.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from(secs));
        }
        res
    }
}

impl From<PathError> for ApiError {
    fn from(e: PathError) -> Self {
        match e {
            PathError::Invalid => ApiError::BadRequest,
            // Escaping the root looks identical to "missing" so clients
            // can't probe what exists outside the share.
            PathError::NotFound | PathError::OutsideRoot => ApiError::NotFound,
        }
    }
}

impl From<AuthError> for ApiError {
    fn from(e: AuthError) -> Self {
        match e {
            AuthError::Locked { retry_after } => {
                ApiError::Locked { retry_after_secs: retry_after.as_secs_f64().ceil() as u64 }
            }
            AuthError::WrongPassword { attempts_left } => ApiError::WrongPassword { attempts_left },
            AuthError::BadMessage => ApiError::BadRequest,
            AuthError::UnknownHandshake => ApiError::Unauthorized,
            AuthError::TooManyPending => ApiError::TooManyRequests,
            AuthError::ServerNotAuthentic | AuthError::Kdf(_) => ApiError::Internal,
        }
    }
}

// ---------- auth helpers ----------

fn client_ip(addr: SocketAddr) -> IpAddr {
    addr.ip().to_canonical()
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers.get(header::AUTHORIZATION)?.to_str().ok()?.strip_prefix("Bearer ")
}

/// Token from `Authorization: Bearer ...`, or `?token=` for media players
/// that can't set headers.
fn authorize(
    st: &AppState,
    share_id: Uuid,
    addr: SocketAddr,
    headers: &HeaderMap,
    query_token: Option<&str>,
) -> Result<Alive, ApiError> {
    let token = bearer(headers).or(query_token).ok_or(ApiError::Unauthorized)?;
    st.auth.check_session(token, share_id, client_ip(addr), Instant::now()).ok_or(ApiError::Unauthorized)
}

// ---------- handlers ----------

async fn list_shares(State(st): State<AppState>) -> Json<Vec<ShareInfo>> {
    let mut out: Vec<ShareInfo> = st
        .shares()
        .values()
        .map(Share::info)
        .collect();
    out.sort_by_key(|s| s.name.to_lowercase());
    Json(out)
}

async fn auth_params(State(st): State<AppState>, AxPath(id): AxPath<Uuid>) -> Result<Json<AuthParams>, ApiError> {
    let share = st.share(id)?;
    let v = share.verifier();
    Ok(Json(AuthParams { salt: b64(v.salt()), params: v.params() }))
}

async fn auth_start(
    State(st): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    AxPath(id): AxPath<Uuid>,
    Json(req): Json<StartRequest>,
) -> Result<Json<StartResponse>, ApiError> {
    let msg_a = unb64(&req.msg).ok_or(ApiError::BadRequest)?;
    // Kept locked until the login is noted, so `replace_shares` can't miss it.
    let shares = st.shares();
    let share = shares.get(&id).ok_or(ApiError::NotFound)?;
    let (handshake, msg_b) = st.auth.start(id, share.verifier(), client_ip(addr), &msg_a, Instant::now())?;
    Ok(Json(StartResponse { handshake, msg: b64(&msg_b) }))
}

async fn auth_finish(
    State(st): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    AxPath(id): AxPath<Uuid>,
    Json(req): Json<FinishRequest>,
) -> Result<Json<FinishResponse>, ApiError> {
    st.share(id)?;
    let tag = unb64(&req.confirm).ok_or(ApiError::BadRequest)?;
    let granted = st.auth.finish(id, client_ip(addr), &req.handshake, &tag, Instant::now())?;
    Ok(Json(FinishResponse {
        token: granted.token,
        confirm: b64(&granted.server_tag),
        expires_in: granted.expires_in.as_secs(),
    }))
}

async fn auth_logout(
    State(st): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    AxPath(id): AxPath<Uuid>,
    headers: HeaderMap,
) -> StatusCode {
    if let Some(token) = bearer(&headers) {
        let ip = client_ip(addr);
        if st.auth.check_session(token, id, ip, Instant::now()).is_some() {
            st.activity.end(ip, id);
        }
        st.auth.logout(token);
    }
    StatusCode::NO_CONTENT
}

#[derive(Deserialize)]
struct ListQuery {
    #[serde(default)]
    path: String,
    token: Option<String>,
}

#[derive(Deserialize)]
struct TokenQuery {
    token: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    /// Seconds since the Unix epoch.
    pub modified: Option<u64>,
}

async fn list_dir(
    State(st): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    AxPath(id): AxPath<Uuid>,
    Query(q): Query<ListQuery>,
    headers: HeaderMap,
) -> Result<Json<Vec<Entry>>, ApiError> {
    let share = st.share(id)?;
    authorize(&st, id, addr, &headers, q.token.as_deref())?;
    let doing = Doing::browsing(&q.path);
    let entries = tokio::task::spawn_blocking(move || read_entries(&share, &q.path))
        .await
        .map_err(|_| ApiError::Internal)??;
    st.activity.record(client_ip(addr), id, doing, Instant::now());
    Ok(Json(entries))
}

fn read_entries(share: &Share, rel: &str) -> Result<Vec<Entry>, ApiError> {
    let dir = safe_path::resolve(share.root(), rel)?;
    if !dir.is_dir() {
        return Err(ApiError::BadRequest);
    }

    let mut out = Vec::new();
    for item in std::fs::read_dir(&dir).map_err(|_| ApiError::Internal)? {
        let Ok(item) = item else { continue };
        let Ok(kind) = item.file_type() else { continue };
        // `dir` is canonical and inside the share, so anything in it that
        // isn't a link is too. Following every name to find that out would
        // make a folder with thousands of photos take seconds.
        let meta = if kind.is_symlink() {
            // Hide links (and Windows junctions) that point outside the
            // share, or at R3-Drive's own data.
            let Ok(real) = std::fs::canonicalize(item.path()) else { continue };
            if !real.strip_prefix(share.root()).is_ok_and(|p| !safe_path::is_app_data(p)) {
                continue;
            }
            std::fs::metadata(&real)
        } else if safe_path::is_app_data(Path::new(&item.file_name())) {
            continue;
        } else {
            item.metadata()
        };
        let Ok(meta) = meta else { continue };
        let modified = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
            .map(|d| d.as_secs());
        out.push(Entry {
            name: item.file_name().to_string_lossy().into_owned(),
            is_dir: meta.is_dir(),
            size: if meta.is_dir() { 0 } else { meta.len() },
            modified,
        });
    }

    // Folders first, then case-insensitive by name.
    out.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(out)
}

async fn get_file(
    State(st): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    AxPath((id, rel)): AxPath<(Uuid, String)>,
    Query(q): Query<TokenQuery>,
    req: Request,
) -> Result<Response, ApiError> {
    let share = st.share(id)?;
    let alive = authorize(&st, id, addr, req.headers(), q.token.as_deref())?;
    let doing = Doing::file(&rel);
    let path = tokio::task::spawn_blocking(move || -> Result<PathBuf, ApiError> {
        let p = safe_path::resolve(share.root(), &rel)?;
        if p.is_file() {
            Ok(p)
        } else {
            Err(ApiError::NotFound)
        }
    })
    .await
    .map_err(|_| ApiError::Internal)??;
    st.activity.record(client_ip(addr), id, doing, Instant::now());

    // ServeFile handles Range (seeking/resume), ETag and Content-Type.
    let res = ServeFile::new(path)
        .oneshot(req)
        .await
        .map_err(|_| ApiError::Internal)?;
    let mut res = res.into_response().map(|inner| Body::new(WhileAlive { inner, alive }));
    no_active_content(res.headers_mut());
    Ok(res)
}

/// A small preview of a photo, film or PDF. 404 when there is none.
async fn get_thumb(
    State(st): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    AxPath((id, rel)): AxPath<(Uuid, String)>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let share = st.share(id)?;
    let alive = authorize(&st, id, addr, &headers, None)?;
    let path = tokio::task::spawn_blocking(move || safe_path::resolve(share.root(), &rel))
        .await
        .map_err(|_| ApiError::Internal)??;
    if !thumbs::has_preview(&path) {
        return Err(ApiError::NotFound);
    }
    let picture = st.thumbs.get(&path).await.ok_or(ApiError::NotFound)?;
    if !alive.is_alive() {
        return Err(ApiError::Unauthorized);
    }
    let mut res = ([(header::CONTENT_TYPE, "image/jpeg")], picture).into_response();
    no_active_content(res.headers_mut());
    Ok(res)
}

/// What a sent file was called in the end.
#[derive(Debug, Serialize, Deserialize)]
pub struct Sent {
    pub name: String,
}

/// Takes a file into the owner's inbox, if the share has one.
async fn put_inbox(
    State(st): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    AxPath((id, name)): AxPath<(Uuid, String)>,
    req: Request,
) -> Result<Json<Sent>, ApiError> {
    let share = st.share(id)?;
    let alive = authorize(&st, id, addr, req.headers(), None)?;
    let dir = share.inbox().ok_or(ApiError::NotFound)?.to_path_buf();
    let len: u64 = req
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok()?.parse().ok())
        .ok_or(ApiError::BadRequest)?;
    let ip = client_ip(addr);
    st.activity.record(ip, id, Doing::sending(&name), Instant::now());
    // Ends when the login does, or when the owner turns the inbox off.
    let wanted = || alive.is_alive() && st.share(id).is_ok_and(|s| s.inbox() == Some(dir.as_path()));
    let name = st.inbox.receive(&dir, &name, len, ip, req.into_body(), wanted).await.map_err(|e| match e {
        InboxError::Busy => ApiError::TooManyRequests,
        InboxError::Full => ApiError::Full,
        InboxError::BadName | InboxError::Cut => ApiError::BadRequest,
        InboxError::Disk => ApiError::Internal,
    })?;
    Ok(Json(Sent { name }))
}

/// A file being sent, for as long as the session that asked for it lasts.
struct WhileAlive {
    inner: Body,
    alive: Alive,
}

impl hyper::body::Body for WhileAlive {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        if !self.alive.is_alive() {
            // An error, not an end: the other side must not take what it has
            // for the whole file.
            return Poll::Ready(Some(Err(axum::Error::new("no longer shared"))));
        }
        Pin::new(&mut self.inner).poll_frame(cx)
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}

/// Shared files are data, never a web page: if one is ever opened in a
/// browser, it can't run scripts or be guessed as a different type.
pub fn no_active_content(headers: &mut HeaderMap) {
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("sandbox"));
    // Other people's files are not left behind in a browser cache.
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
}
