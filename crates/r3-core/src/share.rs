use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, thiserror::Error)]
pub enum ShareError {
    #[error("folder does not exist or cannot be opened: {0}")]
    BadFolder(#[source] std::io::Error),
    #[error("the selected path is not a folder")]
    NotADirectory,
    #[error("share name must be 1-64 characters")]
    BadName,
}

/// A folder being shared. `root` is canonical (absolute, symlinks resolved),
/// which is what makes the containment check in `safe_path` reliable.
#[derive(Debug, Clone)]
pub struct Share {
    pub id: Uuid,
    pub name: String,
    root: PathBuf,
}

impl Share {
    pub fn new(name: impl Into<String>, folder: impl AsRef<Path>) -> Result<Self, ShareError> {
        let name = name.into().trim().to_string();
        if name.is_empty() || name.chars().count() > 64 {
            return Err(ShareError::BadName);
        }
        let root = std::fs::canonicalize(folder.as_ref()).map_err(ShareError::BadFolder)?;
        if !root.is_dir() {
            return Err(ShareError::NotADirectory);
        }
        Ok(Self { id: Uuid::new_v4(), name, root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
}

/// What clients are allowed to see about a share. Never includes the real path.
#[derive(Debug, Serialize, Deserialize)]
pub struct ShareInfo {
    pub id: Uuid,
    pub name: String,
}
