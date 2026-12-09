//! Shared test helpers. Sandboxes live inside `target/` (CARGO_TARGET_TMPDIR),
//! so the test suite never writes to the system temp folder either.
#![allow(dead_code)]

use std::{fs, net::SocketAddr};

use axum::{
    body::Body,
    extract::connect_info::MockConnectInfo,
    http::{header, Method, Request, StatusCode},
    Router,
};
use http_body_util::BodyExt;
use r3_core::{
    auth::{b64, unb64, AuthParams, ClientHandshake, FinishRequest, FinishResponse, StartRequest, StartResponse},
    kdf::KdfParams,
    server::{router, AppState},
    share::Share,
};
use tower::ServiceExt;
use uuid::Uuid;

pub const PASSWORD: &str = "correct horse";
/// Cheap Argon2 settings so tests run fast. Real shares use KdfParams::DEFAULT.
pub const FAST: KdfParams = KdfParams { m_cost: 64, t_cost: 1, p_cost: 1 };
/// Stand-in certificate fingerprint for in-process (non-TLS) tests.
pub const FP: [u8; 32] = [7; 32];

pub fn client_addr() -> SocketAddr {
    "192.168.1.50:50000".parse().unwrap()
}

pub fn other_addr() -> SocketAddr {
    "192.168.1.77:50000".parse().unwrap()
}

/// Layout:
///   <tmp>/secret.txt          (outside the share - must never be reachable)
///   <tmp>/shared/hello.txt
///   <tmp>/shared/sub/inner.txt
pub fn setup() -> (tempfile::TempDir, Share) {
    let tmp = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let shared = tmp.path().join("shared");
    fs::create_dir_all(shared.join("sub")).unwrap();
    fs::write(shared.join("hello.txt"), b"hello world").unwrap();
    fs::write(shared.join("sub").join("inner.txt"), b"inner").unwrap();
    fs::write(tmp.path().join("secret.txt"), b"top secret").unwrap();
    let share = Share::with_params("Test", &shared, PASSWORD, FAST).unwrap();
    (tmp, share)
}

/// The router as seen by a client at `addr`.
pub fn app_at(state: &AppState, addr: SocketAddr) -> Router {
    router(state.clone()).layer(MockConnectInfo(addr))
}

pub async fn send(
    app: &Router,
    method: Method,
    uri: &str,
    headers: &[(header::HeaderName, String)],
    json: Option<String>,
) -> (StatusCode, Vec<u8>) {
    let mut b = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        b = b.header(k, v);
    }
    let body = match json {
        Some(j) => {
            b = b.header(header::CONTENT_TYPE, "application/json");
            Body::from(j)
        }
        None => Body::empty(),
    };
    let res = app.clone().oneshot(b.body(body).unwrap()).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes().to_vec();
    (status, bytes)
}

pub async fn get(app: &Router, uri: &str, token: Option<&str>, range: Option<&str>) -> (StatusCode, Vec<u8>) {
    let mut h = Vec::new();
    if let Some(t) = token {
        h.push((header::AUTHORIZATION, format!("Bearer {t}")));
    }
    if let Some(r) = range {
        h.push((header::RANGE, r.to_string()));
    }
    send(app, Method::GET, uri, &h, None).await
}

/// Full SPAKE2 login against the in-process router. `Err` carries the
/// status and body of the failing step.
pub async fn login(app: &Router, share_id: Uuid, password: &str) -> Result<String, (StatusCode, Vec<u8>)> {
    let (status, body) = get(app, &format!("/api/shares/{share_id}/auth"), None, None).await;
    if status != StatusCode::OK {
        return Err((status, body));
    }
    let p: AuthParams = serde_json::from_slice(&body).unwrap();
    let hs = ClientHandshake::start(password, &unb64(&p.salt).unwrap(), p.params).unwrap();

    let req = serde_json::to_string(&StartRequest { msg: b64(hs.message()) }).unwrap();
    let (status, body) = send(app, Method::POST, &format!("/api/shares/{share_id}/auth/start"), &[], Some(req)).await;
    if status != StatusCode::OK {
        return Err((status, body));
    }
    let start: StartResponse = serde_json::from_slice(&body).unwrap();
    let confirm = hs.finish(&unb64(&start.msg).unwrap(), FP, share_id).unwrap();

    let req = serde_json::to_string(&FinishRequest { handshake: start.handshake, confirm: b64(&confirm.client_tag) }).unwrap();
    let (status, body) = send(app, Method::POST, &format!("/api/shares/{share_id}/auth/finish"), &[], Some(req)).await;
    if status != StatusCode::OK {
        return Err((status, body));
    }
    let fin: FinishResponse = serde_json::from_slice(&body).unwrap();
    confirm.verify_server(&unb64(&fin.confirm).unwrap()).expect("server proved it knows the password");
    Ok(fin.token)
}
