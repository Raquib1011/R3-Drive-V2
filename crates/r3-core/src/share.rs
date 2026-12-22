use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    kdf::{KdfError, KdfParams, PasswordVerifier},
    safe_path,
};

#[derive(Debug, thiserror::Error)]
pub enum ShareError {
    #[error("folder does not exist or cannot be opened: {0}")]
    BadFolder(#[source] std::io::Error),
    #[error("the selected path is not a folder")]
    NotADirectory,
    #[error("this is R3-Drive's own data folder, which holds its private key; choose another folder")]
    AppData,
    #[error("share name must be 1-64 characters")]
    BadName,
    #[error(transparent)]
    Password(#[from] KdfError),
}

/// A folder being shared. `root` is canonical (absolute, symlinks resolved),
/// which is what makes the containment check in `safe_path` reliable.
#[derive(Debug, Clone)]
pub struct Share {
    pub id: Uuid,
    pub name: String,
    root: PathBuf,
    verifier: PasswordVerifier,
    /// Where files sent by people in this share go. `None`: sending is off.
    inbox: Option<PathBuf>,
}

impl Share {
    /// The password is hashed with Argon2id immediately and then dropped;
    /// only the hash is kept.
    pub fn new(name: impl Into<String>, folder: impl AsRef<Path>, password: &str) -> Result<Self, ShareError> {
        Self::with_params(name, folder, password, KdfParams::DEFAULT)
    }

    pub fn with_params(
        name: impl Into<String>,
        folder: impl AsRef<Path>,
        password: &str,
        params: KdfParams,
    ) -> Result<Self, ShareError> {
        Self::with_id(Uuid::new_v4(), name, folder, password, params)
    }

    /// Like `with_params`, keeping an id the share had before (the desktop app
    /// saves it, so a folder keeps its id, and its colour, between runs). The
    /// id is public: clients see it in the share list.
    pub fn with_id(
        id: Uuid,
        name: impl Into<String>,
        folder: impl AsRef<Path>,
        password: &str,
        params: KdfParams,
    ) -> Result<Self, ShareError> {
        let (name, root) = checked(name.into(), folder.as_ref())?;
        let verifier = PasswordVerifier::new(password, params)?;
        Ok(Self { id, name, root, verifier, inbox: None })
    }

    /// The same share, keeping its id and password hash, with a new name or
    /// folder. Lets the owner change a shared folder without typing its
    /// password again; the password itself was never kept.
    pub fn renamed(&self, name: impl Into<String>, folder: impl AsRef<Path>) -> Result<Self, ShareError> {
        let (name, root) = checked(name.into(), folder.as_ref())?;
        Ok(Self { id: self.id, name, root, verifier: self.verifier.clone(), inbox: self.inbox.clone() })
    }

    /// Lets people in this share send files into `folder` (or not).
    pub fn with_inbox(mut self, folder: Option<PathBuf>) -> Self {
        self.inbox = folder;
        self
    }

    pub fn inbox(&self) -> Option<&Path> {
        self.inbox.as_deref()
    }

    /// What clients may see of it.
    pub fn info(&self) -> ShareInfo {
        ShareInfo { id: self.id, name: self.name.clone(), inbox: self.inbox.is_some() }
    }

    /// Same folder and same password: people logged in may stay when the
    /// owner applies changes. The salt is random and new for every password
    /// set, so it tells whether the password was set again.
    pub fn same_access(&self, other: &Share) -> bool {
        self.id == other.id && self.root == other.root && self.verifier.salt() == other.verifier.salt()
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn verifier(&self) -> &PasswordVerifier {
        &self.verifier
    }
}

/// A share's name (1-64 characters) and its folder, made canonical.
fn checked(name: String, folder: &Path) -> Result<(String, PathBuf), ShareError> {
    let name = name.trim().to_string();
    if name.is_empty() || name.chars().count() > 64 {
        return Err(ShareError::BadName);
    }
    let root = std::fs::canonicalize(folder).map_err(ShareError::BadFolder)?;
    if !root.is_dir() {
        return Err(ShareError::NotADirectory);
    }
    if safe_path::is_app_data(&root) {
        return Err(ShareError::AppData);
    }
    Ok((name, root))
}

/// What clients are allowed to see about a share. Never includes the real path.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShareInfo {
    pub id: Uuid,
    pub name: String,
    /// People in it can send files to the PC.
    #[serde(default)]
    pub inbox: bool,
}
