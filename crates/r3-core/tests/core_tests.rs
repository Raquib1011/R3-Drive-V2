//! Step 1 behaviour: safe paths, listing, Range downloads. HTTP tests log in
//! first, since every share is password-protected now.

mod common;

use axum::http::StatusCode;
use common::*;
use r3_core::{
    safe_path::{self, PathError},
    server::{AppState, Entry},
    share::{Share, ShareInfo},
};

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

/// R3-Drive's own data (its private key) is never shared, even when the
/// folder or drive it sits in is.
#[tokio::test]
async fn app_data_is_hidden_and_unreachable() {
    let (tmp, share) = setup();
    let root = tmp.path().join("shared");
    let key = root.join("Apps").join("R3-Data").join("tls");
    std::fs::create_dir_all(&key).unwrap();
    std::fs::write(key.join("key.der"), b"private key").unwrap();
    std::fs::write(root.join("Apps").join("readme.txt"), b"fine").unwrap();

    for path in ["Apps/R3-Data", "Apps/r3-data/tls/key.der", "Apps\\R3-DATA\\tls\\key.der", "Apps/./r3-data/tls"] {
        assert_eq!(safe_path::resolve(share.root(), path), Err(PathError::NotFound), "{path}");
    }
    assert!(safe_path::resolve(share.root(), "Apps/readme.txt").is_ok());
    // The folder itself, or anything in it, can't be picked for sharing.
    assert!(Share::with_params("Key", &key, PASSWORD, FAST).is_err());

    let id = share.id;
    let app = app_at(&AppState::new(vec![share], FP), client_addr());
    let token = login(&app, id, PASSWORD).await.unwrap();
    let (status, body) = get(&app, &format!("/api/shares/{id}/list?path=Apps"), Some(&token), None).await;
    assert_eq!(status, StatusCode::OK);
    let names: Vec<String> = serde_json::from_slice::<Vec<Entry>>(&body).unwrap().into_iter().map(|e| e.name).collect();
    assert_eq!(names, ["readme.txt"]);
    let (status, _) = get(&app, &format!("/api/shares/{id}/file/Apps/r3-data/tls/key.der"), Some(&token), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// A junction needs no admin rights on Windows, so this always runs there.
#[cfg(windows)]
#[tokio::test]
async fn listing_hides_junctions_that_leave_the_share() {
    let (tmp, share) = setup();
    let root = tmp.path().join("shared");
    std::fs::create_dir_all(tmp.path().join("outside")).unwrap();
    std::fs::create_dir_all(root.join("r3-data")).unwrap();
    for (link, target) in [("out", tmp.path().join("outside")), ("in", root.join("sub")), ("key", root.join("r3-data"))] {
        // mklink takes a forward slash for the start of an option.
        let plain = |p: std::path::PathBuf| p.display().to_string().replace('/', "\\");
        let done = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J", &plain(root.join(link)), &plain(target)])
            .output()
            .unwrap();
        assert!(done.status.success(), "{done:?}");
    }
    let id = share.id;
    let app = app_at(&AppState::new(vec![share], FP), client_addr());
    let token = login(&app, id, PASSWORD).await.unwrap();
    let (_, body) = get(&app, &format!("/api/shares/{id}/list"), Some(&token), None).await;
    let list: Vec<Entry> = serde_json::from_slice(&body).unwrap();
    let names: Vec<(&str, bool)> = list.iter().map(|e| (e.name.as_str(), e.is_dir)).collect();
    assert_eq!(names, [("in", true), ("sub", true), ("hello.txt", false)]);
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
async fn lists_shares_without_real_paths_or_secrets() {
    let (_tmp, share) = setup();
    let app = app_at(&AppState::new(vec![share], FP), client_addr());
    let (status, body) = get(&app, "/api/shares", None, None).await;
    assert_eq!(status, StatusCode::OK);
    let shares: Vec<ShareInfo> = serde_json::from_slice(&body).unwrap();
    assert_eq!(shares.len(), 1);
    assert_eq!(shares[0].name, "Test");
    let text = String::from_utf8(body).unwrap();
    assert!(!text.contains("shared"), "real folder path leaked: {text}");
    assert!(!text.contains("salt"), "auth data leaked: {text}");
}

#[tokio::test]
async fn lists_root_folders_first() {
    let (_tmp, share) = setup();
    let id = share.id;
    let app = app_at(&AppState::new(vec![share], FP), client_addr());
    let token = login(&app, id, PASSWORD).await.unwrap();
    let (status, body) = get(&app, &format!("/api/shares/{id}/list"), Some(&token), None).await;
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
    let id = share.id;
    let app = app_at(&AppState::new(vec![share], FP), client_addr());
    let token = login(&app, id, PASSWORD).await.unwrap();
    let (_, body) = get(&app, &format!("/api/shares/{id}/list?path=sub"), Some(&token), None).await;
    let entries: Vec<Entry> = serde_json::from_slice(&body).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].name, "inner.txt");
}

#[tokio::test]
async fn downloads_full_file() {
    let (_tmp, share) = setup();
    let id = share.id;
    let app = app_at(&AppState::new(vec![share], FP), client_addr());
    let token = login(&app, id, PASSWORD).await.unwrap();
    let (status, body) = get(&app, &format!("/api/shares/{id}/file/hello.txt"), Some(&token), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"hello world");
}

#[tokio::test]
async fn token_in_query_works_for_media_players() {
    let (_tmp, share) = setup();
    let id = share.id;
    let app = app_at(&AppState::new(vec![share], FP), client_addr());
    let token = login(&app, id, PASSWORD).await.unwrap();
    let q = percent_encoding::utf8_percent_encode(&token, percent_encoding::NON_ALPHANUMERIC).to_string();
    let (status, body) = get(&app, &format!("/api/shares/{id}/file/hello.txt?token={q}"), None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"hello world");
}

#[tokio::test]
async fn range_request_returns_partial_content() {
    let (_tmp, share) = setup();
    let id = share.id;
    let app = app_at(&AppState::new(vec![share], FP), client_addr());
    let token = login(&app, id, PASSWORD).await.unwrap();
    let uri = format!("/api/shares/{id}/file/hello.txt");
    let (status, body) = get(&app, &uri, Some(&token), Some("bytes=6-10")).await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(body, b"world");
}

#[tokio::test]
async fn http_traversal_never_leaks_secret() {
    let (_tmp, share) = setup();
    let id = share.id;
    let app = app_at(&AppState::new(vec![share], FP), client_addr());
    let token = login(&app, id, PASSWORD).await.unwrap();
    for path in ["../secret.txt", "%2e%2e/secret.txt", "%2e%2e%2fsecret.txt", "..%5csecret.txt"] {
        let (status, body) = get(&app, &format!("/api/shares/{id}/file/{path}"), Some(&token), None).await;
        assert_ne!(status, StatusCode::OK, "{path}");
        assert!(!String::from_utf8_lossy(&body).contains("top secret"), "{path}");
    }
    let (status, _) = get(&app, &format!("/api/shares/{id}/list?path=.."), Some(&token), None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn unknown_share_is_404() {
    let (_tmp, share) = setup();
    let app = app_at(&AppState::new(vec![share], FP), client_addr());
    let uri = format!("/api/shares/{}/list", uuid::Uuid::new_v4());
    let (status, _) = get(&app, &uri, Some("whatever"), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

// ---------- who's here ----------

#[tokio::test]
async fn whos_here_lists_checked_requests_and_forgets_on_logout() {
    use axum::http::{header, Method};
    use r3_core::activity::Doing;
    use std::time::Instant;

    let (_tmp, share) = setup();
    let id = share.id;
    let state = AppState::new(vec![share], FP);
    let app = app_at(&state, client_addr());
    let here = || state.activity().now(Instant::now());

    // Nothing for a device that isn't logged in, or that gets a path wrong.
    let (status, _) = get(&app, &format!("/api/shares/{id}/list?path=sub"), None, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let token = login(&app, id, PASSWORD).await.unwrap();
    let (status, _) = get(&app, &format!("/api/shares/{id}/list?path=../"), Some(&token), None).await;
    assert_ne!(status, StatusCode::OK);
    assert!(here().is_empty());

    let (status, _) = get(&app, &format!("/api/shares/{id}/list?path=sub"), Some(&token), None).await;
    assert_eq!(status, StatusCode::OK);
    let list = here();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].ip, client_addr().ip());
    assert_eq!(list[0].share_id, id);
    assert_eq!(list[0].doing, Doing::Browsing { path: "sub".into() });

    let (status, _) = get(&app, &format!("/api/shares/{id}/file/sub/inner.txt"), Some(&token), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(here()[0].doing, Doing::File { name: "inner.txt".into() });

    // Someone else's logout with a made-up token changes nothing.
    let other = app_at(&state, other_addr());
    let fake = vec![(header::AUTHORIZATION, "Bearer not-a-token".to_string())];
    send(&other, Method::POST, &format!("/api/shares/{id}/auth/logout"), &fake, None).await;
    assert_eq!(here().len(), 1);

    let mine = vec![(header::AUTHORIZATION, format!("Bearer {token}"))];
    send(&app, Method::POST, &format!("/api/shares/{id}/auth/logout"), &mine, None).await;
    assert!(here().is_empty());
}
