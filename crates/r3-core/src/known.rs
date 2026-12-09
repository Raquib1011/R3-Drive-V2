//! Servers this device has decided to trust, by certificate fingerprint
//! (like SSH's known_hosts). Stored in `r3-data/known_servers.json`.
//! Only addresses and fingerprints are stored, never passwords.

use std::{collections::BTreeMap, path::{Path, PathBuf}};

use crate::tls::{format_fingerprint, parse_fingerprint, Fingerprint};

pub struct KnownServers {
    path: PathBuf,
    map: BTreeMap<String, String>,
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

    pub fn get(&self, addr: &str) -> Option<Fingerprint> {
        self.map.get(addr).and_then(|s| parse_fingerprint(s))
    }

    pub fn insert(&mut self, addr: &str, fp: &Fingerprint) {
        self.map.insert(addr.to_string(), format_fingerprint(fp));
    }

    pub fn remove(&mut self, addr: &str) -> bool {
        self.map.remove(addr).is_some()
    }

    pub fn save(&self) -> std::io::Result<()> {
        let json = serde_json::to_vec_pretty(&self.map).map_err(std::io::Error::other)?;
        std::fs::write(&self.path, json)
    }
}
