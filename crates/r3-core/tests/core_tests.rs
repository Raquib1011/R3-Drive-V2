//! Tests create their sandboxes inside `target/` (CARGO_TARGET_TMPDIR),
//! so even the test suite never writes to the system temp folder.

use std::fs;

use axum::{
    body::Body,
    http::{header, Request, StatusCode},
    Router,
};
use http_body_util::BodyExt;
use r3_core::{
    safe_path::{self, PathError},
    server::{router, AppState, Entry},
    share::{Share, ShareInfo},
};
use tower::ServiceExt;

/// Layout:
///   <tmp>/secret.txt          (outside the share - must never be reachable)
///   <tmp>/shared/hello.txt
///   <tmp>/shared/sub/inner.txt
fn setup() -> (tempfile::TempDir, Share) {
    let tmp = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let shared = tmp.path().join("shared");
    fs::create_dir_all(shared.join("sub")).unwrap();
    fs::write(shared.join("hello.txt"), b"hello world").unwrap();
    fs::write(shared.join("sub").join("inner.txt"), b"inner").unwrap();
    fs::write(tmp.path().join("secret.txt"), b"top secret").unwrap();
    let share = Share::new("Test", &shared).unwrap();
    (tmp, share)
}

async fn get(app: Router, uri: &str, range: Option<&str>) -> (StatusCode, Vec<u8>) {
    let mut builder = Request::builder().uri(uri);
    if let Some(r) = range {
        builder = builder.header(header::RANGE, r);
    }
    let res = app.oneshot(builder.body(Body::empty()).unwrap()).await.unwrap();
    let status = res.status();
    let body = res.into_body().collect().await.unwrap().to_bytes().to_vec();
    (status, body)
}

// ---------- safe_path ----------

#[test]
fn resolves_files_inside_share() {
    let (_tmp, share) = setup();
    let p = safe_path::resolve(share.root(), "sub/inner.txt").unwrap();
    assert!(p.ends_with("inner.txt"));
    let p = safe_path::resolve(share.root(), "sub\\inner.txt").unwrap();
    assert!(p.ends_with("inner.txt"));
}

#[test]
fn empty_path_is_root() {
    let (_tmp, share) = setup();
    assert_eq!(safe_path::resolve(share.root(), "").unwrap(), share.root());
}

#[test]
fn rejects_parent_traversal() {
    let (_tmp, share) = setup();
    for bad in ["../secret.txt", "..\\secret.txt", "sub/../../secret.txt", ".."] {
        assert_eq!(safe_path::resolve(share.root(), bad), Err(PathError::Invalid), "{bad}");
    }
}

#[test]
fn rejects_drive_prefixes_streams_and_nul() {
    let (_tmp, share) = setup();
    for bad in ["C:\\Windows", "C:/Windows", "hello.txt:secret", "hello\0.txt"] {
        assert_eq!(safe_path::resolve(share.root(), bad), Err(PathError::Invalid), "{bad:?}");
    }
}

#[test]
fn leading_slash_stays_inside_share() {
    let (_tmp, share) = setup();
    // "/hello.txt" is treated as relative to the share, not the filesystem root.
    assert!(safe_path::resolve(share.root(), "/hello.txt").is_ok());
}

#[test]
fn missing_file_is_not_found() {
    let (_tmp, share) = setup();
    assert_eq!(safe_path::resolve(share.root(), "nope.txt"), Err(PathError::NotFound));
}

#[test]
fn symlink_escape_is_blocked() {
    let (tmp, share) = setup();
    let link = share.root().join("escape");
    let target = tmp.path().join("secret.txt");
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(&target, &link).is_ok();
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_file(&target, &link).is_ok();
    if !made {
        eprintln!("skipping: this account cannot create symlinks (enable Developer Mode on Windows)");
        return;
    }
    assert_eq!(safe_path::resolve(share.root(), "escape"), Err(PathError::OutsideRoot));
}

// ---------- HTTP ----------

#[tokio::test]
async fn lists_shares_without_real_paths() {
    let (_tmp, share) = setup();
    let app = router(AppState::new(vec![share.clone()]));
    let (status, body) = get(app, "/api/shares", None).await;
    assert_eq!(status, StatusCode::OK);
    let shares: Vec<ShareInfo> = serde_json::from_slice(&body).unwrap();
    assert_eq!(shares.len(), 1);
    assert_eq!(shares[0].name, "Test");
    let text = String::from_utf8(body).unwrap();
    assert!(!text.contains("shared"), "real folder path leaked: {text}");
}

#[tokio::test]
async fn lists_root_folders_first() {
    let (_tmp, share) = setup();
    let uri = format!("/api/shares/{}/list", share.id);
    let (status, body) = get(router(AppState::new(vec![share])), &uri, None).await;
    assert_eq!(status, StatusCode::OK);
    let entries: Vec<Entry> = serde_json::from_slice(&body).unwrap();
    let names: Vec<_> = entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["sub", "hello.txt"]);
    assert!(entries[0].is_dir);
    assert_eq!(entries[1].size, 11);
}

#[tokio::test]
async fn lists_subfolder() {
    let (_tmp, share) = setup();
    let uri = format!("/api/shares/{}/list?path=sub", share.id);
    let (_, body) = get(router(AppState::new(vec![share])), &uri, None).await;
    let entries: Vec<Entry> = serde_json::from_slice(&body).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].name, "inner.txt");
}

#[tokio::test]
async fn downloads_full_file() {
    let (_tmp, share) = setup();
    let uri = format!("/api/shares/{}/file/hello.txt", share.id);
    let (status, body) = get(router(AppState::new(vec![share])), &uri, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"hello world");
}

#[tokio::test]
async fn range_request_returns_partial_content() {
    let (_tmp, share) = setup();
    let uri = format!("/api/shares/{}/file/hello.txt", share.id);
    let (status, body) = get(router(AppState::new(vec![share])), &uri, Some("bytes=6-10")).await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(body, b"world");
}

#[tokio::test]
async fn http_traversal_never_leaks_secret() {
    let (_tmp, share) = setup();
    let id = share.id;
    let app = router(AppState::new(vec![share]));
    for path in ["../secret.txt", "%2e%2e/secret.txt", "%2e%2e%2fsecret.txt", "..%5csecret.txt"] {
        let uri = format!("/api/shares/{id}/file/{path}");
        let (status, body) = get(app.clone(), &uri, None).await;
        assert_ne!(status, StatusCode::OK, "{path}");
        assert!(!String::from_utf8_lossy(&body).contains("top secret"), "{path}");
    }
    let (status, _) = get(app, &format!("/api/shares/{id}/list?path=.."), None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn unknown_share_is_404() {
    let (_tmp, share) = setup();
    let app = router(AppState::new(vec![share]));
    let uri = format!("/api/shares/{}/list", uuid::Uuid::new_v4());
    let (status, _) = get(app, &uri, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}
