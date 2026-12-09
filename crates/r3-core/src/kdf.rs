//! Argon2id password hashing.
//!
//! The server never stores a share password. It stores a random salt and
//! `Argon2id(password, salt)`. A client receives the salt and parameters,
//! computes the same value from the password it was told in person, and both
//! sides feed that value into SPAKE2 (see `auth`). The password itself never
//! leaves the client and the stored hash is never sent anywhere.

use argon2::{Algorithm, Argon2, Params, Version};
use serde::{Deserialize, Serialize};

pub const KEY_LEN: usize = 32;
pub const SALT_LEN: usize = 16;
pub const MIN_PASSWORD_CHARS: usize = 6;
pub const MAX_PASSWORD_CHARS: usize = 128;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum KdfError {
    #[error("password must be {MIN_PASSWORD_CHARS}-{MAX_PASSWORD_CHARS} characters")]
    BadPasswordLength,
    #[error("unsafe or invalid key-derivation parameters")]
    BadParams,
    #[error("salt must be {SALT_LEN} bytes")]
    BadSalt,
    #[error("system random number generator failed")]
    Rng,
}

/// Argon2id cost parameters (memory in KiB, iterations, lanes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct KdfParams {
    pub m_cost: u32,
    pub t_cost: u32,
    pub p_cost: u32,
}

impl KdfParams {
    /// OWASP-recommended Argon2id settings: 19 MiB, 2 passes, 1 lane.
    pub const DEFAULT: Self = Self { m_cost: 19 * 1024, t_cost: 2, p_cost: 1 };
    /// Upper limits a client accepts, so a malicious server can't make a
    /// client burn gigabytes of RAM.
    pub const MAX_M_COST: u32 = 256 * 1024;
    pub const MAX_T_COST: u32 = 10;
    pub const MAX_P_COST: u32 = 8;

    pub fn is_acceptable(&self) -> bool {
        (1..=Self::MAX_P_COST).contains(&self.p_cost)
            && (1..=Self::MAX_T_COST).contains(&self.t_cost)
            && self.m_cost >= 8 * self.p_cost
            && self.m_cost <= Self::MAX_M_COST
    }
}

impl Default for KdfParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

pub fn check_password(password: &str) -> Result<(), KdfError> {
    let n = password.chars().count();
    if (MIN_PASSWORD_CHARS..=MAX_PASSWORD_CHARS).contains(&n) {
        Ok(())
    } else {
        Err(KdfError::BadPasswordLength)
    }
}

/// `Argon2id(password, salt)` with the given parameters.
pub fn derive(password: &str, salt: &[u8], params: KdfParams) -> Result<[u8; KEY_LEN], KdfError> {
    if !params.is_acceptable() {
        return Err(KdfError::BadParams);
    }
    if salt.len() != SALT_LEN {
        return Err(KdfError::BadSalt);
    }
    let p = Params::new(params.m_cost, params.t_cost, params.p_cost, Some(KEY_LEN))
        .map_err(|_| KdfError::BadParams)?;
    let mut out = [0u8; KEY_LEN];
    Argon2::new(Algorithm::Argon2id, Version::V0x13, p)
        .hash_password_into(password.as_bytes(), salt, &mut out)
        .map_err(|_| KdfError::BadParams)?;
    Ok(out)
}

pub fn random_bytes<const N: usize>() -> Result<[u8; N], KdfError> {
    let mut buf = [0u8; N];
    getrandom::fill(&mut buf).map_err(|_| KdfError::Rng)?;
    Ok(buf)
}

/// What the server keeps for a share password: salt, parameters, and the
/// Argon2id output. Never serialized, never logged.
#[derive(Clone)]
pub struct PasswordVerifier {
    salt: [u8; SALT_LEN],
    params: KdfParams,
    key: [u8; KEY_LEN],
}

impl PasswordVerifier {
    pub fn new(password: &str, params: KdfParams) -> Result<Self, KdfError> {
        check_password(password)?;
        let salt = random_bytes::<SALT_LEN>()?;
        let key = derive(password, &salt, params)?;
        Ok(Self { salt, params, key })
    }

    pub fn salt(&self) -> &[u8; SALT_LEN] {
        &self.salt
    }

    pub fn params(&self) -> KdfParams {
        self.params
    }

    pub(crate) fn key(&self) -> &[u8; KEY_LEN] {
        &self.key
    }
}

impl std::fmt::Debug for PasswordVerifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PasswordVerifier").field("params", &self.params).finish_non_exhaustive()
    }
}
