//! Finding servers on the LAN without typing addresses.
//!
//! A client broadcasts a small UDP probe; servers answer with their port,
//! certificate fingerprint and share names. Never a password. The
//! fingerprint in a reply is only a hint: the user still compares it with
//! the sharing PC's screen before trusting it, because anyone on the LAN can
//! send a reply.

use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket as StdUdpSocket},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use tokio::net::UdpSocket;

use crate::tls::{format_fingerprint, parse_fingerprint, Fingerprint};

pub const DEFAULT_PORT: u16 = 7878;
pub const DISCOVERY_PORT: u16 = 7879;
const PROBE: &[u8] = b"R3DRIVE-DISCOVER-1";
/// Anyone on the LAN can answer a probe, so a flood of fake replies is cut
/// off here instead of filling the "Nearby" list.
const MAX_FOUND: usize = 64;
const MAX_SHARES_SHOWN: usize = 32;
const MAX_SHARE_NAME_CHARS: usize = 64;

/// What a server says about itself.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Announcement {
    pub port: u16,
    pub fingerprint: String,
    pub shares: Vec<String>,
}

/// A server found on the network.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Found {
    pub addr: SocketAddr,
    pub fingerprint: String,
    pub shares: Vec<String>,
}

/// Answers discovery probes on every interface until the task is dropped.
pub async fn respond(announcement: Announcement) -> std::io::Result<()> {
    respond_on(Ipv4Addr::UNSPECIFIED, announcement).await
}

pub async fn respond_on(bind: Ipv4Addr, announcement: Announcement) -> std::io::Result<()> {
    let sock = UdpSocket::bind((bind, DISCOVERY_PORT)).await?;
    let reply = serde_json::to_vec(&announcement).map_err(std::io::Error::other)?;
    let mut buf = [0u8; 64];
    loop {
        let Ok((n, from)) = sock.recv_from(&mut buf).await else {
            tokio::time::sleep(Duration::from_millis(50)).await;
            continue;
        };
        if &buf[..n] == PROBE {
            let _ = sock.send_to(&reply, from).await;
        }
    }
}

/// Broadcasts a probe on the LAN and collects replies for `wait`.
pub async fn discover(wait: Duration) -> std::io::Result<Vec<Found>> {
    let mut targets = vec![
        SocketAddr::from((Ipv4Addr::BROADCAST, DISCOVERY_PORT)),
        SocketAddr::from((Ipv4Addr::LOCALHOST, DISCOVERY_PORT)),
    ];
    // Windows sends 255.255.255.255 out of one adapter only, so also try
    // each adapter's /24 broadcast address.
    for ip in lan_ips() {
        if let IpAddr::V4(v4) = ip {
            let o = v4.octets();
            targets.push(SocketAddr::from(([o[0], o[1], o[2], 255], DISCOVERY_PORT)));
        }
    }
    discover_at(&targets, Ipv4Addr::UNSPECIFIED, wait).await
}

/// Sends the probe to `targets` from a socket bound to `bind`.
pub async fn discover_at(targets: &[SocketAddr], bind: Ipv4Addr, wait: Duration) -> std::io::Result<Vec<Found>> {
    let sock = UdpSocket::bind((bind, 0)).await?;
    sock.set_broadcast(true)?;
    for t in targets {
        let _ = sock.send_to(PROBE, t).await;
    }

    let deadline = Instant::now() + wait;
    let mut out: Vec<Found> = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        match tokio::time::timeout(left, sock.recv_from(&mut buf)).await {
            Ok(Ok((n, from))) => {
                let Ok(a) = serde_json::from_slice::<Announcement>(&buf[..n]) else { continue };
                let Some(fp) = parse_fingerprint(&a.fingerprint) else { continue };
                let addr = SocketAddr::new(from.ip(), a.port);
                if out.len() < MAX_FOUND && !out.iter().any(|f| f.addr == addr) {
                    let shares = a
                        .shares
                        .into_iter()
                        .take(MAX_SHARES_SHOWN)
                        .map(|s| s.chars().take(MAX_SHARE_NAME_CHARS).collect())
                        .collect();
                    out.push(Found { addr, fingerprint: format_fingerprint(&fp), shares });
                }
            }
            Ok(Err(_)) => continue,
            Err(_) => break,
        }
    }
    out.sort_by_key(|f| f.addr);
    Ok(out)
}

/// This PC's LAN addresses. Connecting a UDP socket sends nothing; it just
/// asks the OS which local address it would use for that destination.
pub fn lan_ips() -> Vec<IpAddr> {
    let mut out = Vec::new();
    for probe in ["192.168.254.254:9", "10.254.254.254:9", "172.31.254.254:9"] {
        let Ok(sock) = StdUdpSocket::bind("0.0.0.0:0") else { continue };
        if sock.connect(probe).is_err() {
            continue;
        }
        if let Ok(local) = sock.local_addr() {
            let ip = local.ip();
            if !ip.is_loopback() && !ip.is_unspecified() && !out.contains(&ip) {
                out.push(ip);
            }
        }
    }
    out
}

/// Text of the QR code a sharing PC shows: every LAN address it has (a phone
/// may only reach one of them) and its certificate fingerprint. Never a
/// password. `r3://192.168.0.181:7878,10.0.0.5:7878?fp=<64 hex>`
pub fn qr_text(addrs: &[SocketAddr], fp: &Fingerprint) -> String {
    let list: Vec<String> = addrs.iter().take(MAX_QR_ADDRS).map(|a| a.to_string()).collect();
    let hex: String = fp.iter().map(|b| format!("{b:02X}")).collect();
    format!("r3://{}?fp={hex}", list.join(","))
}

/// Most addresses put in (or read from) a QR code.
pub const MAX_QR_ADDRS: usize = 4;

/// Reads a QR code made by `qr_text`. `None` for anything else, so a random
/// QR code can't point the app somewhere.
pub fn parse_qr(text: &str) -> Option<(Vec<SocketAddr>, Fingerprint)> {
    let rest = text.trim().strip_prefix("r3://")?;
    let (addrs, query) = rest.split_once('?')?;
    let fp = query
        .split('&')
        .find_map(|kv| kv.strip_prefix("fp="))
        .and_then(parse_fingerprint)?;
    let addrs: Vec<SocketAddr> = addrs.split(',').filter_map(parse_addr).take(MAX_QR_ADDRS).collect();
    if addrs.is_empty() {
        return None;
    }
    Some((addrs, fp))
}

/// `192.168.1.20` or `192.168.1.20:7878`.
pub fn parse_addr(s: &str) -> Option<SocketAddr> {
    let s = s.trim();
    s.parse::<SocketAddr>()
        .ok()
        .or_else(|| s.parse::<IpAddr>().ok().map(|ip| SocketAddr::new(ip, DEFAULT_PORT)))
}
