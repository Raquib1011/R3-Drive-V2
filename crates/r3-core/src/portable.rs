//! Portable storage. R3-Drive never writes to AppData, temp folders or the
//! C: drive. Everything it stores lives in `r3-data/` next to the executable,
//! so the app only takes space on the drive you keep it on.

use std::path::PathBuf;

/// Returns (and creates, if needed) the `r3-data` folder beside the executable.
pub fn data_dir() -> std::io::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    let base = exe
        .parent()
        .ok_or_else(|| std::io::Error::other("executable has no parent folder"))?;
    let dir = base.join("r3-data");
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}
