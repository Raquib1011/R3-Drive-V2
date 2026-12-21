//! R3-Drive-V2 core: everything that is not UI.
//! Kept separate so the desktop GUI and the future Android app share it.

pub mod activity;
pub mod auth;
pub mod client;
pub mod discovery;
pub mod downloads;
pub mod kdf;
pub mod known;
pub mod portable;
pub mod safe_path;
pub mod server;
pub mod share;
pub mod tls;
