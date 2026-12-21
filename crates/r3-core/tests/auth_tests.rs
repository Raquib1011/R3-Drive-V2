//! Step 2: password auth, sessions and lockout.

mod common;

use std::{
    net::IpAddr,
    time::{Duration, Instant},
};

use axum::http::StatusCode;
use common::*;
use r3_core::{
    auth::{
        AuthError, ClientHandshake, FailureOutcome, Lockout, FIRST_LOCK, FORGET_AFTER, MAX_FAILURES,
        REPEAT_LOCK,
    },
    kdf::{self, KdfError, KdfParams, PasswordVerifier},
    server::{AppState, ErrorBody},
    share::{Share, ShareError},
};

fn ip(s: &str) -> IpAddr {
    s.parse().unwrap()
}

fn error_body(body: &[u8]) -> ErrorBody {
    serde_json::from_slice(body).unwrap()
}

// ---------- Argon2 ----------

#[test]
fn argon2_is_deterministic_and_salted() {
    let salt_a = [1u8; 16];
    let salt_b = [2u8; 16];
    let a1 = kdf::derive("hunter22", &salt_a, FAST).unwrap();
    let a2 = kdf::derive("hunter22", &salt_a, FAST).unwrap();
    let b = kdf::derive("hunter22", &salt_b, FAST).unwrap();
    let other = kdf::derive("hunter23", &salt_a, FAST).unwrap();
    assert_eq!(a1, a2);
    assert_ne!(a1, b);
    assert_ne!(a1, other);
}

#[test]
fn rejects_short_passwords_and_unsafe_params() {
    assert_eq!(PasswordVerifier::new("12345", FAST).unwrap_err(), KdfError::BadPasswordLength);
    let huge = KdfParams { m_cost: 4 * 1024 * 1024, t_cost: 1, p_cost: 1 };
    assert_eq!(kdf::derive("password", &[0; 16], huge), Err(KdfError::BadParams));
    let zero = KdfParams { m_cost: 64, t_cost: 0, p_cost: 1 };
    assert_eq!(kdf::derive("password", &[0; 16], zero), Err(KdfError::BadParams));
}

#[test]
fn share_requires_valid_password() {
    let (tmp, _) = setup();
    let err = Share::with_params("X", tmp.path(), "short", FAST).unwrap_err();
    assert!(matches!(err, ShareError::Password(KdfError::BadPasswordLength)));
}

#[test]
fn default_params_are_accepted_by_clients() {
    assert!(KdfParams::DEFAULT.is_acceptable());
}

#[test]
fn verifier_debug_hides_the_hash() {
    let v = PasswordVerifier::new("correct horse", FAST).unwrap();
    let dbg = format!("{v:?}");
    assert!(!dbg.contains("key"), "{dbg}");
}

// ---------- lockout (pure, with explicit clock) ----------

const MOVIES: uuid::Uuid = uuid::Uuid::from_u128(1);
const PRIVATE: uuid::Uuid = uuid::Uuid::from_u128(2);

#[test]
fn five_failures_lock_for_five_minutes() {
    let mut l = Lockout::default();
    let a = ip("10.0.0.2");
    let t0 = Instant::now();
    for i in 1..MAX_FAILURES {
        assert_eq!(l.record_failure(a, MOVIES, t0), FailureOutcome::AttemptsLeft(MAX_FAILURES - i));
        assert!(l.check(a, t0).is_ok());
    }
    assert_eq!(l.record_failure(a, MOVIES, t0), FailureOutcome::LockedFor(FIRST_LOCK));
    assert_eq!(FIRST_LOCK, Duration::from_secs(300));
    assert!(l.check(a, t0 + Duration::from_secs(299)).is_err());
    assert!(l.check(a, t0 + FIRST_LOCK).is_ok());
}

#[test]
fn repeat_lockouts_are_ten_minutes_and_never_permanent() {
    let mut l = Lockout::default();
    let a = ip("10.0.0.3");
    let mut t = Instant::now();
    for round in 0..4 {
        for _ in 0..MAX_FAILURES - 1 {
            l.record_failure(a, MOVIES, t);
        }
        let expected = if round == 0 { FIRST_LOCK } else { REPEAT_LOCK };
        assert_eq!(l.record_failure(a, MOVIES, t), FailureOutcome::LockedFor(expected), "round {round}");
        assert_eq!(l.check(a, t), Err(expected));
        t += expected;
        assert!(l.check(a, t).is_ok(), "lock must expire (round {round})");
    }
    assert_eq!(REPEAT_LOCK, Duration::from_secs(600));
}

#[test]
fn lockout_is_per_device() {
    let mut l = Lockout::default();
    let t = Instant::now();
    for _ in 0..MAX_FAILURES {
        l.record_failure(ip("10.0.0.4"), MOVIES, t);
    }
    assert!(l.check(ip("10.0.0.4"), t).is_err());
    assert!(l.check(ip("10.0.0.5"), t).is_ok());
}

#[test]
fn success_and_time_clear_the_record() {
    let mut l = Lockout::default();
    let a = ip("10.0.0.6");
    let t = Instant::now();
    for _ in 0..MAX_FAILURES - 1 {
        l.record_failure(a, MOVIES, t);
    }
    l.record_success(a, MOVIES);
    assert_eq!(l.record_failure(a, MOVIES, t), FailureOutcome::AttemptsLeft(MAX_FAILURES - 1));

    for _ in 0..MAX_FAILURES - 2 {
        l.record_failure(a, MOVIES, t);
    }
    let later = t + FORGET_AFTER + Duration::from_secs(1);
    assert_eq!(l.record_failure(a, MOVIES, later), FailureOutcome::AttemptsLeft(MAX_FAILURES - 1));
}

/// Knowing one share's password must not give extra guesses at another's.
#[test]
fn a_correct_password_clears_only_its_own_share() {
    let mut l = Lockout::default();
    let a = ip("10.0.0.7");
    let mut t = Instant::now();
    for _ in 0..MAX_FAILURES - 1 {
        l.record_failure(a, PRIVATE, t);
        l.record_success(a, MOVIES);
    }
    assert_eq!(l.record_failure(a, PRIVATE, t), FailureOutcome::LockedFor(FIRST_LOCK));

    // Nor does it make the next lockout a short first one again.
    t += FIRST_LOCK;
    assert!(l.check(a, t).is_ok());
    l.record_success(a, MOVIES);
    for _ in 0..MAX_FAILURES - 1 {
        l.record_failure(a, PRIVATE, t);
    }
    assert_eq!(l.record_failure(a, PRIVATE, t), FailureOutcome::LockedFor(REPEAT_LOCK));

    // The right password for that share does clear it.
    t += REPEAT_LOCK;
    l.record_success(a, PRIVATE);
    assert_eq!(l.record_failure(a, PRIVATE, t), FailureOutcome::AttemptsLeft(MAX_FAILURES - 1));
}

/// Guesses at several shares count together for the device.
#[test]
fn failures_on_different_shares_add_up() {
    let mut l = Lockout::default();
    let a = ip("10.0.0.8");
    let t = Instant::now();
    for i in 0..MAX_FAILURES - 1 {
        l.record_failure(a, if i % 2 == 0 { MOVIES } else { PRIVATE }, t);
    }
    assert_eq!(l.record_failure(a, MOVIES, t), FailureOutcome::LockedFor(FIRST_LOCK));
}

// ---------- handshake (pure) ----------

#[test]
fn client_rejects_reflected_messages() {
    // Echoing the client's own SPAKE2 message back as the "server" reply is
    // detected, because each message is tagged with the side that sent it.
    let salt = [9u8; 16];
    let hs = ClientHandshake::start("correct horse", &salt, FAST).unwrap();
    let echo = hs.message().to_vec();
    assert_eq!(hs.finish(&echo, FP, uuid::Uuid::new_v4()).err(), Some(AuthError::BadMessage));
}

#[test]
fn server_without_the_password_cannot_prove_itself() {
    use spake2::{Ed25519Group, Identity, Password, Spake2};
    let salt = [9u8; 16];
    let hs = ClientHandshake::start("correct horse", &salt, FAST).unwrap();
    // An impostor server that guessed the wrong password.
    let wrong = kdf::derive("wrong guess!", &salt, FAST).unwrap();
    let (impostor, msg_b) = Spake2::<Ed25519Group>::start_b(
        &Password::new(&wrong),
        &Identity::new(b"r3-drive client"),
        &Identity::new(b"r3-drive server"),
    );
    let _ = impostor.finish(hs.message());
    let confirm = hs.finish(&msg_b, FP, uuid::Uuid::new_v4()).unwrap();
    assert_eq!(confirm.verify_server(&[0u8; 32]), Err(AuthError::ServerNotAuthentic));
}

// ---------- over HTTP ----------

#[tokio::test]
async fn correct_password_logs_in() {
    let (_tmp, share) = setup();
    let id = share.id;
    let app = app_at(&AppState::new(vec![share], FP), client_addr());
    assert!(login(&app, id, PASSWORD).await.is_ok());
}

#[tokio::test]
async fn a_renamed_share_keeps_its_id_and_only_its_password() {
    let (tmp, share) = setup();
    let moved = share.renamed("  Renamed  ", tmp.path().join("shared").join("sub")).unwrap();
    assert_eq!(moved.id, share.id);
    assert_eq!(moved.name, "Renamed");
    assert!(moved.root().ends_with("sub"));
    let id = moved.id;
    let app = app_at(&AppState::new(vec![moved], FP), client_addr());
    assert!(login(&app, id, PASSWORD).await.is_ok());
    assert!(login(&app, id, "not the password").await.is_err());
    // Still checked like a new share: a missing folder or empty name is refused.
    assert!(share.renamed("X", tmp.path().join("nope")).is_err());
    assert!(share.renamed("   ", tmp.path().join("shared")).is_err());
}

#[tokio::test]
async fn files_require_login() {
    let (_tmp, share) = setup();
    let id = share.id;
    let app = app_at(&AppState::new(vec![share], FP), client_addr());
    let (s1, _) = get(&app, &format!("/api/shares/{id}/list"), None, None).await;
    let (s2, b2) = get(&app, &format!("/api/shares/{id}/file/hello.txt"), None, None).await;
    let (s3, _) = get(&app, &format!("/api/shares/{id}/file/hello.txt"), Some("forged-token"), None).await;
    assert_eq!(s1, StatusCode::UNAUTHORIZED);
    assert_eq!(s2, StatusCode::UNAUTHORIZED);
    assert_eq!(s3, StatusCode::UNAUTHORIZED);
    assert!(!String::from_utf8_lossy(&b2).contains("hello world"));
}

#[tokio::test]
async fn wrong_password_is_rejected_with_attempts_left() {
    let (_tmp, share) = setup();
    let id = share.id;
    let app = app_at(&AppState::new(vec![share], FP), client_addr());
    let (status, body) = login(&app, id, "not the password").await.unwrap_err();
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let e = error_body(&body);
    assert_eq!(e.error, "wrong_password");
    assert_eq!(e.attempts_left, Some(MAX_FAILURES - 1));
}

#[tokio::test]
async fn fifth_wrong_password_locks_even_the_right_one_out() {
    let (_tmp, share) = setup();
    let id = share.id;
    let state = AppState::new(vec![share], FP);
    let app = app_at(&state, client_addr());
    for _ in 0..MAX_FAILURES - 1 {
        let (status, _) = login(&app, id, "guess guess").await.unwrap_err();
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    let (status, body) = login(&app, id, "guess guess").await.unwrap_err();
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    let e = error_body(&body);
    assert_eq!(e.error, "locked");
    assert_eq!(e.retry_after, Some(300));

    // Locked device: even the correct password is refused right now.
    let (status, _) = login(&app, id, PASSWORD).await.unwrap_err();
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);

    // Another device on the LAN is unaffected.
    let other = app_at(&state, other_addr());
    assert!(login(&other, id, PASSWORD).await.is_ok());
}

#[tokio::test]
async fn session_is_bound_to_share_and_device() {
    let (tmp, share) = setup();
    let other_dir = tmp.path().join("shared").join("sub");
    let share2 = Share::with_params("Other", &other_dir, "another pass", FAST).unwrap();
    let (id1, id2) = (share.id, share2.id);
    let state = AppState::new(vec![share, share2], FP);
    let app = app_at(&state, client_addr());
    let token = login(&app, id1, PASSWORD).await.unwrap();

    let (ok, _) = get(&app, &format!("/api/shares/{id1}/list"), Some(&token), None).await;
    assert_eq!(ok, StatusCode::OK);
    let (wrong_share, _) = get(&app, &format!("/api/shares/{id2}/list"), Some(&token), None).await;
    assert_eq!(wrong_share, StatusCode::UNAUTHORIZED);
    let stolen = app_at(&state, other_addr());
    let (wrong_device, _) = get(&stolen, &format!("/api/shares/{id1}/list"), Some(&token), None).await;
    assert_eq!(wrong_device, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn logout_revokes_token() {
    let (_tmp, share) = setup();
    let id = share.id;
    let app = app_at(&AppState::new(vec![share], FP), client_addr());
    let token = login(&app, id, PASSWORD).await.unwrap();
    let h = [(axum::http::header::AUTHORIZATION, format!("Bearer {token}"))];
    let (status, _) = send(&app, axum::http::Method::POST, &format!("/api/shares/{id}/auth/logout"), &h, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = get(&app, &format!("/api/shares/{id}/list"), Some(&token), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn auth_params_never_contain_the_hash() {
    let (_tmp, share) = setup();
    let id = share.id;
    let app = app_at(&AppState::new(vec![share], FP), client_addr());
    let (status, body) = get(&app, &format!("/api/shares/{id}/auth"), None, None).await;
    assert_eq!(status, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let keys: Vec<_> = v.as_object().unwrap().keys().cloned().collect();
    assert_eq!(keys.len(), 4, "{keys:?}"); // salt, m_cost, t_cost, p_cost
}

#[tokio::test]
async fn logging_in_to_one_share_gives_no_extra_guesses_at_another() {
    let (tmp, share) = setup();
    let id = share.id;
    let private = Share::with_params("Private", tmp.path().join("shared"), "another password", FAST).unwrap();
    let private_id = private.id;
    let app = app_at(&AppState::new(vec![share, private], FP), client_addr());
    for _ in 0..4 {
        assert_eq!(login(&app, private_id, "a guess").await.unwrap_err().0, StatusCode::UNAUTHORIZED);
        login(&app, id, PASSWORD).await.unwrap();
    }
    assert_eq!(login(&app, private_id, "a guess").await.unwrap_err().0, StatusCode::TOO_MANY_REQUESTS);
}
