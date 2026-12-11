//! Local streaming proxy.
//!
//! Media players (the app's own <video> element, VLC, ...) can't pin our
//! self-signed certificate or log in with SPAKE2. So the app listens on
//! 127.0.0.1 only, behind an unguessable secret in the URL, and forwards
//! each request (including Range for seeking) to the server over the pinned,
//! authenticated TLS connection.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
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

pub struct Proxy {
    pub port: u16,
    pub secret: String,
}

impl Proxy {
    pub fn url(&self, conn: u64, path: &str) -> String {
        let encoded: Vec<String> = path
            .split(['/', '\\'])
            .filter(|s| !s.is_empty())
            .map(|s| percent_encode(s))
            .collect();
        format!("http://127.0.0.1:{}/s/{}/{}/{}", self.port, self.secret, conn, encoded.join("/"))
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
    secret: Arc<str>,
}

pub async fn start(conns: Conns) -> std::io::Result<Proxy> {
    let mut raw = [0u8; 24];
    getrandom::fill(&mut raw).map_err(|e| std::io::Error::other(e.to_string()))?;
    let secret = URL_SAFE_NO_PAD.encode(raw);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let state = ProxyState { conns, secret: secret.clone().into() };
    let app = Router::new()
        .route("/s/{secret}/{conn}/{*path}", get(forward))
        .with_state(state);
    tauri::async_runtime::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(Proxy { port, secret })
}

async fn forward(
    State(st): State<ProxyState>,
    Path((secret, conn, path)): Path<(String, u64, String)>,
    headers: HeaderMap,
) -> Response {
    // Other programs (and, on Android, other apps) can reach 127.0.0.1 too:
    // compare in constant time so the secret can't be guessed piece by piece.
    if !same_secret(secret.as_bytes(), st.secret.as_bytes()) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Some(c) = st.conns.lock().unwrap_or_else(|e| e.into_inner()).get(&conn).cloned() else {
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

fn same_secret(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}
