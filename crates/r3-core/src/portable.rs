//! Portable storage. R3-Drive never writes to AppData, temp folders or the
//! C: drive. Everything it stores lives next to the executable, so the app
//! only takes space on the drive you keep it on.

use std::path::PathBuf;

fn exe_dir() -> std::io::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    exe.parent()
        .map(|p| p.to_path_buf())
        .ok_or_else(|| std::io::Error::other("executable has no parent folder"))
}

fn ensure(dir: PathBuf) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Name of the folder with the app's own data (it holds the certificate's
/// private key). No folder with this name is ever shared: see `safe_path`.
pub const DATA_DIR_NAME: &str = "r3-data";

/// `r3-data/` beside the executable: certificate, key, trusted servers.
pub fn data_dir() -> std::io::Result<PathBuf> {
    ensure(exe_dir()?.join(DATA_DIR_NAME))
}

/// `r3-downloads/` beside the executable: default place for downloads.
pub fn downloads_dir() -> std::io::Result<PathBuf> {
    ensure(exe_dir()?.join("r3-downloads"))
}
