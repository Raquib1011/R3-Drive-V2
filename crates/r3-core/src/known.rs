//! PCs this device has decided to trust, by certificate fingerprint (like
//! SSH's known_hosts). Stored in `r3-data/known_servers.json`. Only addresses
//! and fingerprints are stored, never passwords.
//!
//! A PC is its fingerprint, not its address: routers hand out new addresses,
//! and a trusted PC stays trusted at whatever address it proves to have that
//! certificate. The address is kept to notice when a *different* PC answers
//! where a trusted one used to be.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use crate::tls::{format_fingerprint, parse_fingerprint, Fingerprint};

pub struct KnownServers {
    path: PathBuf,
    /// "address" → fingerprint, and "pc FINGERPRINT" → fingerprint, so a PC
    /// stays known when another one takes over its address. R3-Drive 0.3
    /// wrote only the addresses; it can still read this.
    map: BTreeMap<String, String>,
}

fn pc_key(fp: &str) -> String {
    format!("pc {fp}")
}

impl KnownServers {
    pub fn load(data_dir: &Path) -> std::io::Result<Self> {
        let path = data_dir.join("known_servers.json");
        let map = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(std::io::Error::other)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(e) => return Err(e),
        };
        Ok(Self { path, map })
    }

    /// The PC last trusted at this address.
    pub fn get(&self, addr: &str) -> Option<Fingerprint> {
        self.map.get(addr).and_then(|s| parse_fingerprint(s))
    }

    /// Is this PC trusted, at any address?
    pub fn trusts(&self, fp: &Fingerprint) -> bool {
        self.map.values().any(|s| parse_fingerprint(s).as_ref() == Some(fp))
    }

    pub fn insert(&mut self, addr: &str, fp: &Fingerprint) {
        // A PC from an older file, about to lose its address, stays known.
        if let Some(old) = self.map.get(addr).cloned() {
            self.map.insert(pc_key(&old), old);
        }
        let fp = format_fingerprint(fp);
        self.map.insert(pc_key(&fp), fp.clone());
        self.map.insert(addr.to_string(), fp);
    }

    /// Forgets the PC at this address, wherever else it was seen.
    pub fn remove(&mut self, addr: &str) -> bool {
        let Some(fp) = self.map.get(addr).cloned() else { return false };
        self.map.retain(|_, v| *v != fp);
        true
    }

    pub fn save(&self) -> std::io::Result<()> {
        let json = serde_json::to_vec_pretty(&self.map).map_err(std::io::Error::other)?;
        // Written whole or not at all: a half-written file would lose them.
        let temp = self.path.with_extension("json.new");
        std::fs::write(&temp, json)?;
        std::fs::rename(temp, &self.path)
    }
}
