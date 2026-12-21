//! Password authentication: SPAKE2 over the Argon2id hash, key confirmation
//! bound to the server's TLS certificate, session tokens, and the lockout.
//!
//! Flow (all over TLS):
//! 1. `GET  /api/shares/{id}/auth`        -> salt + Argon2 params
//! 2. `POST /api/shares/{id}/auth/start`  client SPAKE2 message -> server message
//! 3. `POST /api/shares/{id}/auth/finish` client confirmation tag -> session token + server tag
//!
//! Properties:
//! - The password and its hash never cross the network. An eavesdropper, or
//!   even someone impersonating the server, learns nothing they can use to
//!   guess the password offline; each guess needs a live attempt, which the
//!   lockout limits.
//! - Confirmation tags cover the server's certificate fingerprint as seen by
//!   the client, so a man-in-the-middle with a different certificate fails
//!   the handshake even if the client skipped the fingerprint check.

use std::{
    collections::{HashMap, HashSet},
    net::IpAddr,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64, Engine};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use spake2::{Ed25519Group, Identity, Password, Spake2};
use uuid::Uuid;

use crate::kdf::{self, KdfError, KdfParams, PasswordVerifier};

type HmacSha256 = Hmac<Sha256>;

const CLIENT_ID: &[u8] = b"r3-drive client";
const SERVER_ID: &[u8] = b"r3-drive server";
const CLIENT_LABEL: &[u8] = b"r3-drive v1 client confirm";
const SERVER_LABEL: &[u8] = b"r3-drive v1 server confirm";

/// Failed passwords allowed before a lockout.
pub const MAX_FAILURES: u32 = 5;
/// First lockout.
pub const FIRST_LOCK: Duration = Duration::from_secs(5 * 60);
/// Every later lockout for the same device. Lockouts are never permanent.
pub const REPEAT_LOCK: Duration = Duration::from_secs(10 * 60);
/// A device with no failures for this long starts over with a clean record.
pub const FORGET_AFTER: Duration = Duration::from_secs(60 * 60);
/// How long a session token stays valid.
pub const SESSION_TTL: Duration = Duration::from_secs(12 * 60 * 60);
/// A started handshake must be finished within this time.
pub const HANDSHAKE_TTL: Duration = Duration::from_secs(60);
/// Unfinished handshakes allowed per device (stops memory exhaustion).
pub const MAX_PENDING_PER_IP: usize = 8;
/// Unfinished handshakes allowed in total, from all devices together.
pub const MAX_PENDING_TOTAL: usize = 1024;
/// Lockout records kept before old, expired ones are cleaned up.
const LOCKOUT_PURGE_AT: usize = 4096;

// ---------- wire types (shared by server and client) ----------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthParams {
    pub salt: String,
    #[serde(flatten)]
    pub params: KdfParams,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StartRequest {
    pub msg: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StartResponse {
    pub handshake: String,
    pub msg: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FinishRequest {
    pub handshake: String,
    pub confirm: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FinishResponse {
    pub token: String,
    pub confirm: String,
    pub expires_in: u64,
}

pub fn b64(bytes: &[u8]) -> String {
    B64.encode(bytes)
}

pub fn unb64(s: &str) -> Option<Vec<u8>> {
    B64.decode(s).ok()
}

// ---------- errors ----------

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum AuthError {
    #[error("too many wrong passwords; try again in {} seconds", .retry_after.as_secs().max(1))]
    Locked { retry_after: Duration },
    #[error("wrong password ({attempts_left} attempts left before a lockout)")]
    WrongPassword { attempts_left: u32 },
    #[error("malformed authentication message")]
    BadMessage,
    #[error("unknown or expired handshake")]
    UnknownHandshake,
    #[error("too many unfinished logins from this device")]
    TooManyPending,
    #[error("server failed to prove it knows the password (wrong server or tampering)")]
    ServerNotAuthentic,
    #[error(transparent)]
    Kdf(#[from] KdfError),
}

// ---------- key confirmation ----------

fn confirm_tag(
    label: &[u8],
    key: &[u8],
    fingerprint: &[u8; 32],
    share_id: &Uuid,
    msg_a: &[u8],
    msg_b: &[u8],
) -> HmacSha256 {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC accepts any key length");
    for part in [label, fingerprint.as_slice(), share_id.as_bytes().as_slice(), msg_a, msg_b] {
        mac.update(&(part.len() as u64).to_be_bytes());
        mac.update(part);
    }
    mac
}

// ---------- client side ----------

/// Client half of the handshake. Network-free, so the CLI, GUI and Android
/// app all share it.
pub struct ClientHandshake {
    state: Spake2<Ed25519Group>,
    msg_a: Vec<u8>,
}

/// Result of a finished client handshake: the tag to send, plus what the
/// server must answer with.
pub struct ClientConfirm {
    pub client_tag: Vec<u8>,
    key: Vec<u8>,
    fingerprint: [u8; 32],
    share_id: Uuid,
    msg_a: Vec<u8>,
    msg_b: Vec<u8>,
}

impl ClientHandshake {
    /// Runs Argon2id (CPU and memory heavy: call from a blocking thread).
    pub fn start(password: &str, salt: &[u8], params: KdfParams) -> Result<Self, AuthError> {
        let key = kdf::derive(password, salt, params)?;
        let (state, msg_a) = Spake2::<Ed25519Group>::start_a(
            &Password::new(&key),
            &Identity::new(CLIENT_ID),
            &Identity::new(SERVER_ID),
        );
        Ok(Self { state, msg_a })
    }

    pub fn message(&self) -> &[u8] {
        &self.msg_a
    }

    /// `fingerprint` is the SHA-256 of the certificate this client actually
    /// saw on the TLS connection.
    pub fn finish(
        self,
        msg_b: &[u8],
        fingerprint: [u8; 32],
        share_id: Uuid,
    ) -> Result<ClientConfirm, AuthError> {
        let key = self.state.finish(msg_b).map_err(|_| AuthError::BadMessage)?;
        let client_tag = confirm_tag(CLIENT_LABEL, &key, &fingerprint, &share_id, &self.msg_a, msg_b)
            .finalize()
            .into_bytes()
            .to_vec();
        Ok(ClientConfirm {
            client_tag,
            key,
            fingerprint,
            share_id,
            msg_a: self.msg_a,
            msg_b: msg_b.to_vec(),
        })
    }
}

impl ClientConfirm {
    /// Constant-time check that the server knew the password too.
    pub fn verify_server(&self, server_tag: &[u8]) -> Result<(), AuthError> {
        confirm_tag(SERVER_LABEL, &self.key, &self.fingerprint, &self.share_id, &self.msg_a, &self.msg_b)
            .verify_slice(server_tag)
            .map_err(|_| AuthError::ServerNotAuthentic)
    }
}

// ---------- lockout ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureOutcome {
    AttemptsLeft(u32),
    LockedFor(Duration),
}

#[derive(Debug, Clone)]
struct Strikes {
    /// Wrong passwords since the last lockout, by share.
    failures: HashMap<Uuid, u32>,
    /// Shares whose wrong passwords led to a lockout.
    locked_over: HashSet<Uuid>,
    locks: u32,
    locked_until: Option<Instant>,
    last_event: Instant,
}

impl Strikes {
    fn fresh(now: Instant) -> Self {
        Self { failures: HashMap::new(), locked_over: HashSet::new(), locks: 0, locked_until: None, last_event: now }
    }
}

/// Per-device wrong-password tracking. 5 failures (on any shares together)
/// lock the device out for 5 minutes; each later lockout lasts 10 minutes.
/// Never permanent: an hour without failures wipes the record. A correct
/// password clears the failures on that share only, so knowing one share's
/// password gives no extra guesses at another's.
#[derive(Debug, Default)]
pub struct Lockout {
    map: HashMap<IpAddr, Strikes>,
}

impl Lockout {
    /// `Err(remaining)` while the device is locked out.
    pub fn check(&mut self, ip: IpAddr, now: Instant) -> Result<(), Duration> {
        if let Some(s) = self.map.get_mut(&ip) {
            if let Some(until) = s.locked_until {
                if now < until {
                    return Err(until - now);
                }
                s.locked_until = None;
            }
        }
        Ok(())
    }

    pub fn record_failure(&mut self, ip: IpAddr, share_id: Uuid, now: Instant) -> FailureOutcome {
        if self.map.len() >= LOCKOUT_PURGE_AT {
            self.purge(now);
        }
        let s = self.map.entry(ip).or_insert_with(|| Strikes::fresh(now));
        if s.locked_until.is_none() && now.saturating_duration_since(s.last_event) > FORGET_AFTER {
            *s = Strikes::fresh(now);
        }
        s.last_event = now;
        *s.failures.entry(share_id).or_insert(0) += 1;
        let failures: u32 = s.failures.values().sum();
        if failures >= MAX_FAILURES {
            s.locked_over.extend(s.failures.drain().map(|(id, _)| id));
            s.locks = s.locks.saturating_add(1);
            let d = if s.locks == 1 { FIRST_LOCK } else { REPEAT_LOCK };
            s.locked_until = Some(now + d);
            s.last_event = now + d;
            FailureOutcome::LockedFor(d)
        } else {
            FailureOutcome::AttemptsLeft(MAX_FAILURES - failures)
        }
    }

    pub fn record_success(&mut self, ip: IpAddr, share_id: Uuid) {
        let Some(s) = self.map.get_mut(&ip) else { return };
        s.failures.remove(&share_id);
        s.locked_over.remove(&share_id);
        if s.locked_over.is_empty() {
            s.locks = 0;
            if s.failures.is_empty() {
                self.map.remove(&ip);
            }
        }
    }

    fn purge(&mut self, now: Instant) {
        self.map.retain(|_, s| {
            s.locked_until.is_some_and(|u| now < u)
                || now.saturating_duration_since(s.last_event) <= FORGET_AFTER
        });
    }
}

// ---------- server side ----------

struct Pending {
    share_id: Uuid,
    ip: IpAddr,
    key: Vec<u8>,
    msg_a: Vec<u8>,
    msg_b: Vec<u8>,
    created: Instant,
}

struct Session {
    share_id: Uuid,
    ip: IpAddr,
    expires: Instant,
    alive: Alive,
}

/// Turns false when a session is ended (logged out, or its folder is no
/// longer shared as it was), so a file already being sent stops too.
#[derive(Debug, Clone)]
pub struct Alive(Arc<AtomicBool>);

impl Alive {
    fn new() -> Self {
        Self(Arc::new(AtomicBool::new(true)))
    }

    fn end(&self) {
        self.0.store(false, Ordering::Release);
    }

    pub fn is_alive(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

#[derive(Default)]
struct Inner {
    pending: HashMap<String, Pending>,
    sessions: HashMap<String, Session>,
    lockout: Lockout,
}

/// Server-side authentication state, shared by all connections.
pub struct AuthState {
    fingerprint: [u8; 32],
    inner: Mutex<Inner>,
}

pub struct Granted {
    pub token: String,
    pub server_tag: Vec<u8>,
    pub expires_in: Duration,
}

fn random_token() -> Result<String, AuthError> {
    Ok(b64(&kdf::random_bytes::<32>()?))
}

impl AuthState {
    /// `fingerprint`: SHA-256 of this server's TLS certificate.
    pub fn new(fingerprint: [u8; 32]) -> Self {
        Self { fingerprint, inner: Mutex::new(Inner::default()) }
    }

    pub fn fingerprint(&self) -> [u8; 32] {
        self.fingerprint
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        // A panic while holding the lock can't leave the maps inconsistent
        // in a way that matters, so recover instead of failing every request.
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn start(
        &self,
        share_id: Uuid,
        verifier: &PasswordVerifier,
        ip: IpAddr,
        msg_a: &[u8],
        now: Instant,
    ) -> Result<(String, Vec<u8>), AuthError> {
        let mut inner = self.lock();
        inner.lockout.check(ip, now).map_err(|retry_after| AuthError::Locked { retry_after })?;

        inner.pending.retain(|_, p| now.saturating_duration_since(p.created) < HANDSHAKE_TTL);
        if inner.pending.len() >= MAX_PENDING_TOTAL
            || inner.pending.values().filter(|p| p.ip == ip).count() >= MAX_PENDING_PER_IP
        {
            return Err(AuthError::TooManyPending);
        }

        let (state, msg_b) = Spake2::<Ed25519Group>::start_b(
            &Password::new(verifier.key()),
            &Identity::new(CLIENT_ID),
            &Identity::new(SERVER_ID),
        );
        let key = state.finish(msg_a).map_err(|_| AuthError::BadMessage)?;
        let id = random_token()?;
        inner.pending.insert(
            id.clone(),
            Pending { share_id, ip, key, msg_a: msg_a.to_vec(), msg_b: msg_b.clone(), created: now },
        );
        Ok((id, msg_b))
    }

    pub fn finish(
        &self,
        share_id: Uuid,
        ip: IpAddr,
        handshake: &str,
        client_tag: &[u8],
        now: Instant,
    ) -> Result<Granted, AuthError> {
        let mut inner = self.lock();
        inner.lockout.check(ip, now).map_err(|retry_after| AuthError::Locked { retry_after })?;

        let p = match inner.pending.remove(handshake) {
            Some(p)
                if p.share_id == share_id
                    && p.ip == ip
                    && now.saturating_duration_since(p.created) < HANDSHAKE_TTL =>
            {
                p
            }
            _ => return Err(AuthError::UnknownHandshake),
        };

        let ok = confirm_tag(CLIENT_LABEL, &p.key, &self.fingerprint, &share_id, &p.msg_a, &p.msg_b)
            .verify_slice(client_tag)
            .is_ok();
        if !ok {
            return Err(match inner.lockout.record_failure(ip, share_id, now) {
                FailureOutcome::AttemptsLeft(attempts_left) => AuthError::WrongPassword { attempts_left },
                FailureOutcome::LockedFor(retry_after) => AuthError::Locked { retry_after },
            });
        }

        inner.lockout.record_success(ip, share_id);
        inner.lockout.purge(now);
        inner.sessions.retain(|_, s| now < s.expires);
        let token = random_token()?;
        inner.sessions.insert(token.clone(), Session { share_id, ip, expires: now + SESSION_TTL, alive: Alive::new() });

        let server_tag = confirm_tag(SERVER_LABEL, &p.key, &self.fingerprint, &share_id, &p.msg_a, &p.msg_b)
            .finalize()
            .into_bytes()
            .to_vec();
        Ok(Granted { token, server_tag, expires_in: SESSION_TTL })
    }

    /// A token only works for the share it was issued for, from the device
    /// that logged in, until it expires. `None` if it isn't valid.
    pub fn check_session(&self, token: &str, share_id: Uuid, ip: IpAddr, now: Instant) -> Option<Alive> {
        let inner = self.lock();
        inner
            .sessions
            .get(token)
            .filter(|s| s.share_id == share_id && s.ip == ip && now < s.expires)
            .map(|s| s.alive.clone())
    }

    pub fn logout(&self, token: &str) {
        if let Some(s) = self.lock().sessions.remove(token) {
            s.alive.end();
        }
    }

    /// Ends every session and unfinished login of a share: it was removed,
    /// or its folder or password changed. Lockouts stay as they are.
    pub fn end_share(&self, share_id: Uuid) {
        let mut inner = self.lock();
        inner.pending.retain(|_, p| p.share_id != share_id);
        inner.sessions.retain(|_, s| {
            let keep = s.share_id != share_id;
            if !keep {
                s.alive.end();
            }
            keep
        });
    }
}
