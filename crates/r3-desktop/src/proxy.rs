//! Local streaming proxy.
//!
//! Media players (the app's own <video> element, VLC, ...) can't pin our
//! self-signed certificate or log in with SPAKE2. So the app listens on
//! 127.0.0.1 only and forwards each request (including Range for seeking) to
//! the server over the pinned, authenticated TLS connection.
//!
//! Every stream link is for one file: `/v/<random token>/<file name>`. The
//! token is unguessable and names exactly one file of one logged-in folder,
//! so a link handed to a player opens that file and nothing else. Links stop
//! working when the folder is left.
//!
//! The app's own window also gets PDF pages (`/p/`) and small previews
//! (`/t/`) here, and its phone player reports how far it got (`/w/`), each
//! behind a token of its own. None of those is ever handed to another app.
//!
//! Each seek is a new request. Players don't always close the one they
//! abandoned, and each open one holds a connection to the PC, which allows
//! a device only so many. So only the newest few streams per link (and in
//! all) stay open; older ones are closed.

use std::{
    collections::{HashMap, VecDeque},
    pin::Pin,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, OnceLock,
    },
    task::{Context, Poll},
    time::{Duration, Instant},
};

use axum::{
    body::Body,
    extract::{DefaultBodyLimit, Path, RawQuery, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Router,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use hyper::body::{Bytes, Frame, Incoming, SizeHint};
use r3_core::client::{Client, ClientError, Closer, Session};

use crate::view::{decode_text, Pdf};

pub struct Conn {
    pub client: Client,
    pub session: Session,
}

impl Conn {
    /// Names the shared folder on that PC, the same after every login.
    pub fn key(&self) -> String {
        let pc: String = self.client.fingerprint().iter().map(|b| format!("{b:02x}")).collect();
        format!("{pc}/{}", self.session.share_id)
    }
}

pub type Conns = Arc<Mutex<HashMap<u64, Arc<Conn>>>>;

/// Most stream links kept at once (a playlist needs one per film); the
/// oldest go first.
const MAX_GRANTS: usize = 1024;
/// Converted photos and PDFs kept open; they are in memory.
const MAX_PICTURES: usize = 6;
const MAX_PDFS: usize = 1;
/// Largest subtitle file handed to a player.
const MAX_SUBTITLES: usize = 8 * 1024 * 1024;
/// Previews kept in memory, in bytes.
const MAX_PREVIEWS: usize = 24 * 1024 * 1024;
/// Same as the server's session length: after that the link is useless anyway.
const GRANT_TTL: Duration = Duration::from_secs(12 * 60 * 60);
/// Open streams kept per link: the one playing plus a couple a player may
/// still be switching from. Older ones are closed.
const MAX_STREAMS_PER_LINK: usize = 3;
/// Open streams kept in all. Well under the PC's 64 connections per device,
/// leaving room for listing folders and downloads.
const MAX_STREAMS: usize = 16;

/// A response being streamed to a player, oldest first in `Streams`.
struct OpenStream {
    id: u64,
    token: String,
    closer: Closer,
}

type Streams = Arc<Mutex<Vec<OpenStream>>>;

/// Adds a stream and closes the oldest ones beyond the limits.
fn admit(streams: &Streams, stream: OpenStream) {
    let mut open = lock(streams);
    let token = stream.token.clone();
    open.push(stream);
    while open.iter().filter(|s| s.token == token).count() > MAX_STREAMS_PER_LINK {
        let Some(i) = open.iter().position(|s| s.token == token) else { break };
        open.remove(i).closer.close();
    }
    while open.len() > MAX_STREAMS {
        open.remove(0).closer.close();
    }
}

/// The body sent to the player. When it is dropped (finished, or the player
/// hung up) its stream is removed and the connection to the PC closed.
struct TrackedBody {
    inner: Incoming,
    id: u64,
    streams: Streams,
    closer: Closer,
}

impl hyper::body::Body for TrackedBody {
    type Data = Bytes;
    type Error = hyper::Error;

    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, hyper::Error>>> {
        Pin::new(&mut self.inner).poll_frame(cx)
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}

impl Drop for TrackedBody {
    fn drop(&mut self) {
        lock(&self.streams).retain(|s| s.id != self.id);
        self.closer.close();
    }
}

/// What a token opens.
#[derive(Clone)]
enum What {
    /// The file at this path, as it is.
    File(String),
    /// A subtitle file, turned into UTF-8 for the player.
    Subtitles(String),
    /// A photo converted for the window.
    Picture(Bytes),
    Pdf(Arc<Pdf>),
    /// Previews of the files in the folder.
    Previews,
}

struct Grant {
    conn: u64,
    what: What,
    created: Instant,
}

type Grants = Arc<Mutex<HashMap<String, Grant>>>;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

type OnWatched = Arc<OnceLock<Box<dyn Fn(u64, String, f64, f64) + Send + Sync>>>;

pub struct Proxy {
    port: u16,
    grants: Grants,
    on_watched: OnWatched,
}

impl Proxy {
    /// A link that plays `path` of connection `conn`, and only that file.
    pub fn url(&self, conn: u64, path: &str) -> std::io::Result<String> {
        self.file_link(conn, path, What::File(path.to_string()))
    }

    /// A link to a subtitle file, in UTF-8 whatever it was before.
    pub fn subtitles_url(&self, conn: u64, path: &str) -> std::io::Result<String> {
        self.file_link(conn, path, What::Subtitles(path.to_string()))
    }

    /// A link to a photo that had to be converted.
    pub fn picture_url(&self, conn: u64, jpeg: Bytes) -> std::io::Result<String> {
        self.file_link(conn, "photo.jpg", What::Picture(jpeg))
    }

    /// Start of the links to a PDF's pages: add `/page/width`.
    pub fn pdf_url(&self, conn: u64, pdf: Pdf) -> std::io::Result<String> {
        let token = self.grant(conn, What::Pdf(Arc::new(pdf)))?;
        Ok(format!("http://127.0.0.1:{}/p/{token}", self.port))
    }

    /// Start of the links to previews: add `/path of the file`.
    pub fn previews_url(&self, conn: u64) -> std::io::Result<String> {
        let token = self.grant(conn, What::Previews)?;
        Ok(format!("http://127.0.0.1:{}/t/{token}", self.port))
    }

    /// Where the player of a film reports how far it got.
    pub fn report_url(&self, film: &str) -> Option<String> {
        let token = film.split('/').nth(4)?;
        Some(format!("http://127.0.0.1:{}/w/{token}", self.port))
    }

    /// Called with connection, path, position and length (in seconds) when a
    /// player reports.
    pub fn on_watched(&self, f: impl Fn(u64, String, f64, f64) + Send + Sync + 'static) {
        let _ = self.on_watched.set(Box::new(f));
    }

    fn file_link(&self, conn: u64, path: &str, what: What) -> std::io::Result<String> {
        let token = self.grant(conn, what)?;
        // The file name at the end is only for players that look at the
        // extension; the token alone decides what is served.
        let name = path.rsplit(['/', '\\']).find(|s| !s.is_empty()).unwrap_or("file");
        Ok(format!("http://127.0.0.1:{}/v/{token}/{}", self.port, percent_encode(name)))
    }

    fn grant(&self, conn: u64, what: What) -> std::io::Result<String> {
        let mut raw = [0u8; 24];
        getrandom::fill(&mut raw).map_err(|e| std::io::Error::other(e.to_string()))?;
        let token = URL_SAFE_NO_PAD.encode(raw);
        {
            let mut g = lock(&self.grants);
            let now = Instant::now();
            g.retain(|_, v| now.saturating_duration_since(v.created) < GRANT_TTL);
            match &what {
                What::Picture(_) => drop_oldest(&mut g, MAX_PICTURES, |w| matches!(w, What::Picture(_))),
                What::Pdf(_) => drop_oldest(&mut g, MAX_PDFS, |w| matches!(w, What::Pdf(_))),
                _ => {}
            }
            // The previews of an open folder keep working however many
            // links are made after them.
            drop_oldest(&mut g, MAX_GRANTS, |w| !matches!(w, What::Previews));
            g.insert(token.clone(), Grant { conn, what, created: now });
        }
        Ok(token)
    }

    /// Ends every link for a connection (the folder was left).
    pub fn forget(&self, conn: u64) {
        lock(&self.grants).retain(|_, v| v.conn != conn);
    }
}

/// Makes room for one more of that sort.
fn drop_oldest(grants: &mut HashMap<String, Grant>, max: usize, sort: impl Fn(&What) -> bool) {
    while grants.values().filter(|g| sort(&g.what)).count() >= max {
        let oldest = grants.iter().filter(|(_, g)| sort(&g.what)).min_by_key(|(_, g)| g.created).map(|(k, _)| k.clone());
        let Some(oldest) = oldest else { break };
        grants.remove(&oldest);
    }
}

fn percent_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[derive(Clone)]
struct ProxyState {
    conns: Conns,
    grants: Grants,
    streams: Streams,
    next_stream: Arc<AtomicU64>,
    on_watched: OnWatched,
    previews: Arc<Mutex<Previews>>,
    /// Previews asked of the PC at the same time.
    preview_turn: Arc<tokio::sync::Semaphore>,
}

/// Previews already fetched, so scrolling back doesn't ask the PC again.
#[derive(Default)]
struct Previews {
    /// By connection and what was asked. `None`: that file has none.
    made: HashMap<(u64, String), Option<Bytes>>,
    order: VecDeque<(u64, String)>,
    bytes: usize,
}

impl Previews {
    fn put(&mut self, key: (u64, String), picture: Option<Bytes>) {
        let size = |p: &Option<Bytes>| 64 + p.as_ref().map_or(0, Bytes::len);
        self.bytes += size(&picture);
        match self.made.insert(key.clone(), picture) {
            Some(old) => self.bytes -= size(&old),
            None => self.order.push_back(key),
        }
        while self.bytes > MAX_PREVIEWS {
            let Some(old) = self.order.pop_front().and_then(|k| self.made.remove(&k)) else { break };
            self.bytes -= size(&old);
        }
    }
}

pub async fn start(conns: Conns) -> std::io::Result<Proxy> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let grants: Grants = Arc::new(Mutex::new(HashMap::new()));
    let state = ProxyState {
        conns,
        grants: grants.clone(),
        streams: Arc::new(Mutex::new(Vec::new())),
        next_stream: Arc::new(AtomicU64::new(1)),
        on_watched: OnWatched::default(),
        previews: Arc::default(),
        preview_turn: Arc::new(tokio::sync::Semaphore::new(6)),
    };
    let on_watched = state.on_watched.clone();
    let app = Router::new()
        .route("/v/{token}/{name}", get(forward))
        .route("/p/{token}/{page}/{width}", get(pdf_page))
        .route("/t/{token}/{*path}", get(preview))
        .route("/w/{token}", post(watched).layer(DefaultBodyLimit::max(256)))
        .with_state(state);
    tauri::async_runtime::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(Proxy { port, grants, on_watched })
}

impl ProxyState {
    // Other programs (and, on Android, other apps) can reach 127.0.0.1 too.
    // The token is 192 random bits, looked up in a randomly keyed hash map.
    fn open(&self, token: &str) -> Option<(u64, What)> {
        lock(&self.grants).get(token).map(|g| (g.conn, g.what.clone()))
    }

    fn conn(&self, id: u64) -> Option<Arc<Conn>> {
        lock(&self.conns).get(&id).cloned()
    }
}

fn data(kind: &'static str, bytes: Bytes) -> Response {
    let mut res = Response::new(Body::from(bytes));
    res.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static(kind));
    r3_core::server::no_active_content(res.headers_mut());
    res
}

async fn pdf_page(State(st): State<ProxyState>, Path((token, page, width)): Path<(String, u32, u32)>) -> Response {
    let Some((_, What::Pdf(pdf))) = st.open(&token) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if page as usize >= pdf.pages().len() {
        return StatusCode::NOT_FOUND.into_response();
    }
    match pdf.page(page, width.clamp(64, 4096)).await {
        Ok((bytes, kind)) => data(kind, bytes),
        Err(e) => (StatusCode::BAD_GATEWAY, e).into_response(),
    }
}

async fn preview(
    State(st): State<ProxyState>,
    Path((token, path)): Path<(String, String)>,
    RawQuery(version): RawQuery,
) -> Response {
    let Some((id, What::Previews)) = st.open(&token) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let key = (id, format!("{path}?{}", version.unwrap_or_default()));
    let known = lock(&st.previews).made.get(&key).cloned();
    let picture = match known {
        Some(p) => p,
        None => {
            let Some(c) = st.conn(id) else { return StatusCode::NOT_FOUND.into_response() };
            let Ok(_turn) = st.preview_turn.acquire().await else { return StatusCode::NOT_FOUND.into_response() };
            match c.client.thumb(&c.session, &path).await {
                Ok(p) => {
                    lock(&st.previews).put(key, Some(p.clone()));
                    Some(p)
                }
                // None for this file, or an older R3-Drive that makes none.
                Err(ClientError::NotFound | ClientError::Server(..)) => {
                    lock(&st.previews).put(key, None);
                    None
                }
                Err(_) => None,
            }
        }
    };
    match picture {
        Some(p) => data("image/jpeg", p),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// "position length", in milliseconds, from the phone's player.
async fn watched(State(st): State<ProxyState>, Path(token): Path<String>, body: String) -> StatusCode {
    let Some((conn, What::File(path))) = st.open(&token) else { return StatusCode::NOT_FOUND };
    let mut numbers = body.split_whitespace().map(|n| n.parse::<u64>().map(|n| n as f64 / 1000.0));
    let (Some(Ok(pos)), Some(Ok(dur)), None) = (numbers.next(), numbers.next(), numbers.next()) else {
        return StatusCode::BAD_REQUEST;
    };
    if let Some(f) = st.on_watched.get() {
        f(conn, path, pos, dur);
    }
    StatusCode::NO_CONTENT
}

async fn forward(
    State(st): State<ProxyState>,
    Path((token, _name)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let Some((conn, what)) = st.open(&token) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(c) = st.conn(conn) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let path = match what {
        What::File(path) => path,
        What::Picture(jpeg) => return data("image/jpeg", jpeg),
        What::Subtitles(path) => {
            return match c.client.read_start(&c.session, &path, MAX_SUBTITLES).await {
                Ok((bytes, false)) => data("text/plain; charset=utf-8", decode_text(&bytes).into()),
                Ok(_) => StatusCode::PAYLOAD_TOO_LARGE.into_response(),
                Err(e) => (StatusCode::BAD_GATEWAY, e.to_string()).into_response(),
            }
        }
        What::Pdf(_) | What::Previews => return StatusCode::NOT_FOUND.into_response(),
    };
    let range = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
    match c.client.fetch_with_closer(&c.session, &path, range).await {
        Ok((res, closer)) => {
            let id = st.next_stream.fetch_add(1, Ordering::Relaxed);
            admit(&st.streams, OpenStream { id, token: token.clone(), closer: closer.clone() });
            let (parts, body) = res.into_parts();
            let body = TrackedBody { inner: body, id, streams: st.streams.clone(), closer };
            let mut out = Response::builder().status(parts.status);
            for h in [
                header::CONTENT_TYPE,
                header::CONTENT_LENGTH,
                header::CONTENT_RANGE,
                header::ACCEPT_RANGES,
                header::ETAG,
                header::LAST_MODIFIED,
            ] {
                if let Some(v) = parts.headers.get(&h) {
                    out = out.header(h, v);
                }
            }
            let mut res = out
                .body(Body::new(body))
                .unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response());
            r3_core::server::no_active_content(res.headers_mut());
            res
        }
        Err(e) => (StatusCode::BAD_GATEWAY, e.to_string()).into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proxy() -> Proxy {
        Proxy { port: 5555, grants: Arc::new(Mutex::new(HashMap::new())), on_watched: OnWatched::default() }
    }

    fn token(url: &str) -> String {
        url.split('/').nth(4).unwrap().to_string()
    }

    #[test]
    fn each_link_names_one_file_and_ends_with_the_folder() {
        let p = proxy();
        let a = p.url(1, "Movies/Big Film.mkv").unwrap();
        let b = p.url(1, "Movies/Other.mp4").unwrap();
        let c = p.url(2, "Music/song.mp3").unwrap();
        assert!(a.starts_with("http://127.0.0.1:5555/v/"), "{a}");
        assert!(a.ends_with("/Big%20Film.mkv"), "{a}");
        assert_ne!(token(&a), token(&b));
        {
            let g = lock(&p.grants);
            let ga = g.get(&token(&a)).unwrap();
            assert!(ga.conn == 1 && matches!(&ga.what, What::File(p) if p == "Movies/Big Film.mkv"));
            assert_eq!(token(&a).len(), 32); // 24 random bytes
        }
        p.forget(1);
        let g = lock(&p.grants);
        assert!(!g.contains_key(&token(&a)) && !g.contains_key(&token(&b)));
        assert!(g.contains_key(&token(&c)));
    }

    #[test]
    fn keeps_a_bounded_number_of_links() {
        let p = proxy();
        let previews = p.previews_url(1).unwrap();
        for i in 0..10 {
            p.picture_url(1, Bytes::from(format!("{i}"))).unwrap();
        }
        assert_eq!(lock(&p.grants).len(), 1 + MAX_PICTURES);
        for i in 0..(MAX_GRANTS + 10) {
            p.url(1, &format!("f{i}.mp4")).unwrap();
        }
        assert_eq!(lock(&p.grants).len(), 1 + MAX_GRANTS);
        assert!(lock(&p.grants).contains_key(&token(&previews)));
    }

    #[test]
    fn previews_stay_within_their_memory() {
        let mut p = Previews::default();
        for i in 0..40 {
            p.put((1, i.to_string()), Some(vec![0; 1024 * 1024].into()));
            p.put((1, "same".into()), None);
        }
        assert!(p.bytes <= MAX_PREVIEWS && p.made.len() == p.order.len());
        assert!(p.made.contains_key(&(1, "39".into())) && !p.made.contains_key(&(1, "0".into())));
    }

    #[test]
    fn only_the_newest_streams_stay_open() {
        tauri::async_runtime::block_on(async {
            let streams: Streams = Arc::new(Mutex::new(Vec::new()));
            let mut tasks = Vec::new();
            let mut add = |id: u64, token: &str| {
                let t = tokio::spawn(std::future::pending::<()>());
                let closer = Closer::from_abort_handle(t.abort_handle());
                tasks.push(t);
                admit(&streams, OpenStream { id, token: token.into(), closer });
            };
            for id in 0..5 {
                add(id, "a");
            }
            let ids = |s: &Streams| lock(s).iter().map(|o| o.id).collect::<Vec<_>>();
            assert_eq!(ids(&streams), [2, 3, 4]);
            for id in 5..30 {
                add(id, &format!("t{id}"));
            }
            assert_eq!(lock(&streams).len(), MAX_STREAMS);
            assert_eq!(ids(&streams)[0], 30 - MAX_STREAMS as u64);
            // Aborted tasks stop on their worker thread: give them a moment.
            let closed = || tasks.iter().filter(|t| t.is_finished()).count();
            for _ in 0..200 {
                if closed() >= 30 - MAX_STREAMS {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            assert_eq!(closed(), 30 - MAX_STREAMS);
        });
    }
}
