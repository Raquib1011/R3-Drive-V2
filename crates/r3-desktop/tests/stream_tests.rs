//! The streaming proxy used the way a video player uses it: every seek is a
//! new Range request, and the previous one is abandoned part-way through.
//! A real server and real TLS run on 127.0.0.1. (A player froze after a
//! few seeks; these tests pin down that seeking keeps working.)

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use r3_core::{
    client::Client,
    kdf::KdfParams,
    server::{serve_tls, AppState},
    share::Share,
    tls::TlsIdentity,
};
use r3_desktop_lib::proxy::{self, Conn, Conns};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};

const FAST: KdfParams = KdfParams { m_cost: 64, t_cost: 1, p_cost: 1 };
const SIZE: usize = 32 * 1024 * 1024;

fn byte_at(i: usize) -> u8 {
    (i % 251) as u8
}

struct Setup {
    _tmp: tempfile::TempDir,
    host: String,
    path: String,
}

/// A share with a 32 MB "film", a logged-in connection, the proxy, and a
/// stream link for the film.
async fn setup() -> Setup {
    let tmp = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let shared = tmp.path().join("shared");
    std::fs::create_dir_all(&shared).unwrap();
    let data: Vec<u8> = (0..SIZE).map(byte_at).collect();
    std::fs::write(shared.join("film.mkv"), data).unwrap();

    let share = Share::with_params("Films", &shared, "correct horse", FAST).unwrap();
    let id = share.id;
    let identity = TlsIdentity::generate().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(serve_tls(listener, AppState::new(vec![share], identity.fingerprint()), identity.server_config().unwrap()));

    let client = Client::new(addr, identity.fingerprint());
    let session = client.login(id, "correct horse").await.unwrap();
    let conns: Conns = Arc::new(Mutex::new(HashMap::new()));
    conns.lock().unwrap().insert(1, Arc::new(Conn { client, session }));
    let proxy = proxy::start(conns).await.unwrap();
    let url = proxy.url(1, "film.mkv").unwrap();
    std::mem::forget(proxy); // keep its links alive for the whole test

    let rest = url.strip_prefix("http://").unwrap();
    let (host, path) = rest.split_once('/').unwrap();
    Setup { _tmp: tmp, host: host.to_string(), path: format!("/{path}") }
}

/// Starts a Range request and reads its headers plus `want` body bytes,
/// checking they are the right bytes. Returns the open socket.
async fn start_reading(s: &Setup, from: usize, want: usize) -> TcpStream {
    let mut sock = TcpStream::connect(&s.host).await.unwrap();
    let req = format!("GET {} HTTP/1.1\r\nHost: {}\r\nRange: bytes={from}-\r\n\r\n", s.path, s.host);
    sock.write_all(req.as_bytes()).await.unwrap();

    let mut buf = Vec::new();
    let mut chunk = vec![0u8; 64 * 1024];
    let body_at = loop {
        let n = sock.read(&mut chunk).await.unwrap();
        assert!(n > 0, "closed before the headers");
        buf.extend_from_slice(&chunk[..n]);
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
    };
    let head = String::from_utf8_lossy(&buf[..body_at]).to_string();
    assert!(head.starts_with("HTTP/1.1 206"), "from {from}: {head}");
    while buf.len() - body_at < want {
        let n = sock.read(&mut chunk).await.unwrap();
        assert!(n > 0, "closed early");
        buf.extend_from_slice(&chunk[..n]);
    }
    for (k, b) in buf[body_at..body_at + want].iter().enumerate() {
        assert_eq!(*b, byte_at(from + k), "wrong byte at {}", from + k);
    }
    sock
}

fn seek_target(i: usize) -> usize {
    (i * 7_919 * 1_021) % (SIZE - 2 * 1024 * 1024)
}

#[test]
fn hundreds_of_seeks_keep_working() {
    tauri::async_runtime::block_on(async {
        let s = setup().await;
        let started = Instant::now();
        for i in 0..300 {
            // Read a little, then drop the connection: the player seeks again.
            let sock = timeout(Duration::from_secs(5), start_reading(&s, seek_target(i), 256 * 1024))
                .await
                .unwrap_or_else(|_| panic!("seek {i} stalled"));
            drop(sock);
        }
        eprintln!("300 seeks in {:?}", started.elapsed());
    });
}

#[test]
fn seeking_works_while_old_streams_are_left_open() {
    tauri::async_runtime::block_on(async {
        let s = setup().await;
        // Some players keep earlier connections open for a while (buffer
        // full, not reading) while they seek. Far more of those than any
        // player opens must not lock the phone out of the PC.
        let mut held = Vec::new();
        for i in 0..80 {
            let sock = timeout(Duration::from_secs(5), start_reading(&s, seek_target(i), 64 * 1024))
                .await
                .unwrap_or_else(|_| panic!("seek {i} stalled while {} streams are open", held.len()));
            held.push(sock);
        }
        timeout(Duration::from_secs(5), start_reading(&s, 12_345, 1024 * 1024))
            .await
            .expect("a new stream stalled behind the old ones");
    });
}
