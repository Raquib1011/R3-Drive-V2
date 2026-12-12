//! Local streaming proxy.
//!
//! Media players (the app's own <video> element, VLC, ...) can't pin our
//! self-signed certificate or log in with SPAKE2. So the app listens on
//! 127.0.0.1 only and forwards each request (including Range for seeking) to
//! the server over the pinned, authenticated TLS connection.
//!
//! Every stream link is for one file: `/v/<random token>/<file name>`. The
//! token is unguessable and names exactly one file of one logged-in folder,
//! so a link handed to another app (VLC on the phone, say) opens that file
//! and nothing else. Links stop working when the folder is left.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{
    body::Body,
    extract::{Path, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
    Router,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use r3_core::client::{Client, Session};

pub struct Conn {
    pub client: Client,
    pub session: Session,
}

pub type Conns = Arc<Mutex<HashMap<u64, Arc<Conn>>>>;

/// Most stream links kept at once; the oldest go first.
const MAX_GRANTS: usize = 256;
/// Same as the server's session length: after that the link is useless anyway.
const GRANT_TTL: Duration = Duration::from_secs(12 * 60 * 60);

struct Grant {
    conn: u64,
    path: String,
    created: Instant,
}

type Grants = Arc<Mutex<HashMap<String, Grant>>>;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub struct Proxy {
    port: u16,
    grants: Grants,
}

impl Proxy {
    /// A link that plays `path` of connection `conn`, and only that file.
    pub fn url(&self, conn: u64, path: &str) -> std::io::Result<String> {
        let mut raw = [0u8; 24];
        getrandom::fill(&mut raw).map_err(|e| std::io::Error::other(e.to_string()))?;
        let token = URL_SAFE_NO_PAD.encode(raw);
        {
            let mut g = lock(&self.grants);
            let now = Instant::now();
            g.retain(|_, v| now.saturating_duration_since(v.created) < GRANT_TTL);
            while g.len() >= MAX_GRANTS {
                let Some(oldest) = g.iter().min_by_key(|(_, v)| v.created).map(|(k, _)| k.clone()) else { break };
                g.remove(&oldest);
            }
            g.insert(token.clone(), Grant { conn, path: path.to_string(), created: now });
        }
        // The file name at the end is only for players that look at the
        // extension; the token alone decides what is served.
        let name = path.rsplit(['/', '\\']).find(|s| !s.is_empty()).unwrap_or("file");
        Ok(format!("http://127.0.0.1:{}/v/{token}/{}", self.port, percent_encode(name)))
    }

    /// Ends every link for a connection (the folder was left).
    pub fn forget(&self, conn: u64) {
        lock(&self.grants).retain(|_, v| v.conn != conn);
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
}

pub async fn start(conns: Conns) -> std::io::Result<Proxy> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let grants: Grants = Arc::new(Mutex::new(HashMap::new()));
    let state = ProxyState { conns, grants: grants.clone() };
    let app = Router::new().route("/v/{token}/{name}", get(forward)).with_state(state);
    tauri::async_runtime::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(Proxy { port, grants })
}

async fn forward(
    State(st): State<ProxyState>,
    Path((token, _name)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    // Other programs (and, on Android, other apps) can reach 127.0.0.1 too.
    // The token is 192 random bits, looked up in a randomly keyed hash map.
    let Some((conn, path)) = lock(&st.grants).get(&token).map(|g| (g.conn, g.path.clone())) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(c) = lock(&st.conns).get(&conn).cloned() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let range = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
    match c.client.fetch(&c.session, &path, range).await {
        Ok(res) => {
            let (parts, body) = res.into_parts();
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
        Proxy { port: 5555, grants: Arc::new(Mutex::new(HashMap::new())) }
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
            assert_eq!((ga.conn, ga.path.as_str()), (1, "Movies/Big Film.mkv"));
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
        for i in 0..(MAX_GRANTS + 10) {
            p.url(1, &format!("f{i}.mp4")).unwrap();
        }
        assert_eq!(lock(&p.grants).len(), MAX_GRANTS);
    }
}
