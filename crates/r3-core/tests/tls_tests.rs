//! End to end over real TLS sockets on 127.0.0.1: certificate pinning,
//! SPAKE2 login, listing, download and resume through `r3_core::client`.

mod common;

use std::sync::Arc;

use common::*;
use r3_core::{
    auth::AuthError,
    client::{fetch_fingerprint, Client, ClientError},
    downloads::partial_path,
    server::{serve_tls, AppState},
    share::Share,
    tls::{format_fingerprint, parse_fingerprint, Fingerprint, TlsIdentity},
};

async fn start_server(share: Share, identity: &TlsIdentity) -> std::net::SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = AppState::new(vec![share], identity.fingerprint());
    let cfg: Arc<rustls::ServerConfig> = identity.server_config().unwrap();
    tokio::spawn(serve_tls(listener, state, cfg));
    addr
}

#[test]
fn identity_is_created_once_then_reused() {
    let tmp = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let a = TlsIdentity::load_or_create(tmp.path()).unwrap();
    let b = TlsIdentity::load_or_create(tmp.path()).unwrap();
    assert_eq!(a.fingerprint(), b.fingerprint());
    assert!(tmp.path().join("tls").join("cert.der").is_file());
    let c = TlsIdentity::generate().unwrap();
    assert_ne!(a.fingerprint(), c.fingerprint());
}

#[test]
fn fingerprint_round_trips_through_text() {
    let fp: Fingerprint = core::array::from_fn(|i| i as u8 * 7);
    let text = format_fingerprint(&fp);
    assert_eq!(text.len(), 32 * 3 - 1);
    assert_eq!(parse_fingerprint(&text), Some(fp));
    assert_eq!(parse_fingerprint(&text.replace(':', "").to_lowercase()), Some(fp));
    assert_eq!(parse_fingerprint("AB:CD"), None);
}

#[tokio::test]
async fn full_flow_over_tls() {
    let (tmp, share) = setup();
    let id = share.id;
    let identity = TlsIdentity::generate().unwrap();
    let addr = start_server(share, &identity).await;

    assert_eq!(fetch_fingerprint(addr).await.unwrap(), identity.fingerprint());

    let client = Client::new(addr, identity.fingerprint());
    let found = client.find_share("test").await.unwrap();
    assert_eq!(found.id, id);

    let session = client.login(id, PASSWORD).await.unwrap();
    let entries = client.list(&session, "").await.unwrap();
    assert_eq!(entries.len(), 2);

    let dest = tmp.path().join("downloaded.txt");
    let n = client.download(&session, "hello.txt", &dest, |_, _| {}).await.unwrap();
    assert_eq!(n, 11);
    assert_eq!(std::fs::read(&dest).unwrap(), b"hello world");
    assert!(!partial_path(&dest).exists());

    // An existing file is never replaced.
    let err = client.download(&session, "hello.txt", &dest, |_, _| {}).await.err().unwrap();
    assert!(matches!(err, ClientError::Exists(_)), "{err:?}");
    assert_eq!(std::fs::read(&dest).unwrap(), b"hello world");

    // Resume: an unfinished download keeps its first 6 bytes, fetches the rest.
    let resumed = tmp.path().join("resumed.txt");
    std::fs::write(partial_path(&resumed), b"hello ").unwrap();
    let mut seen_total = None;
    let n = client
        .download(&session, "hello.txt", &resumed, |_, total| seen_total = total)
        .await
        .unwrap();
    assert_eq!(n, 11);
    assert_eq!(seen_total, Some(11));
    assert_eq!(std::fs::read(&resumed).unwrap(), b"hello world");
    assert!(!partial_path(&resumed).exists());

    // A part that doesn't fit the file on the server: start over.
    let stale = tmp.path().join("stale.txt");
    std::fs::write(partial_path(&stale), b"something much longer").unwrap();
    assert_eq!(client.download(&session, "hello.txt", &stale, |_, _| {}).await.unwrap(), 11);
    assert_eq!(std::fs::read(&stale).unwrap(), b"hello world");

    let nested = tmp.path().join("inner.txt");
    client.download(&session, "sub/inner.txt", &nested, |_, _| {}).await.unwrap();
    assert_eq!(std::fs::read(&nested).unwrap(), b"inner");

    client.logout(session).await.unwrap();
}

#[tokio::test]
async fn wrong_password_over_tls() {
    let (_tmp, share) = setup();
    let id = share.id;
    let identity = TlsIdentity::generate().unwrap();
    let addr = start_server(share, &identity).await;
    let client = Client::new(addr, identity.fingerprint());
    let err = client.login(id, "nope nope").await.err().unwrap();
    assert!(
        matches!(err, ClientError::Auth(AuthError::WrongPassword { attempts_left: 4 })),
        "{err:?}"
    );
}

#[tokio::test]
async fn refuses_server_with_different_certificate() {
    let (_tmp, share) = setup();
    let identity = TlsIdentity::generate().unwrap();
    let addr = start_server(share, &identity).await;
    let impostor_fp = TlsIdentity::generate().unwrap().fingerprint();
    let client = Client::new(addr, impostor_fp);
    let err = client.shares().await.err().unwrap();
    assert!(matches!(err, ClientError::WrongServer), "{err:?}");
}

#[tokio::test]
async fn plain_http_is_not_served() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (_tmp, share) = setup();
    let identity = TlsIdentity::generate().unwrap();
    let addr = start_server(share, &identity).await;
    let mut tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
    tcp.write_all(b"GET /api/shares HTTP/1.1\r\nHost: x\r\n\r\n").await.unwrap();
    let mut buf = Vec::new();
    let _ = tokio::time::timeout(std::time::Duration::from_secs(5), tcp.read_to_end(&mut buf)).await;
    assert!(!String::from_utf8_lossy(&buf).contains("Test"), "share list leaked over plain HTTP");
}

#[tokio::test]
async fn discovery_finds_local_server() {
    // Loopback only, so the test never triggers a Windows Firewall prompt.
    use r3_core::discovery::{discover_at, respond_on, Announcement, DISCOVERY_PORT};
    use std::net::Ipv4Addr;
    let fp = format_fingerprint(&TlsIdentity::generate().unwrap().fingerprint());
    let ann = Announcement { port: 7878, fingerprint: fp.clone(), shares: vec!["Movies".into()] };
    let responder = tokio::spawn(respond_on(Ipv4Addr::LOCALHOST, ann));
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    if responder.is_finished() {
        eprintln!("skipping: discovery port 7879 is busy (is R3-Drive running?)");
        return;
    }
    let target = std::net::SocketAddr::from((Ipv4Addr::LOCALHOST, DISCOVERY_PORT));
    let found = discover_at(&[target], Ipv4Addr::LOCALHOST, std::time::Duration::from_millis(800))
        .await
        .unwrap();
    responder.abort();
    assert!(
        found.iter().any(|f| f.shares == ["Movies"] && f.addr.port() == 7878 && f.fingerprint == fp),
        "{found:?}"
    );
}

#[tokio::test]
async fn discovery_ignores_replies_without_a_real_fingerprint() {
    use r3_core::discovery::{discover_at, Announcement};
    use std::net::Ipv4Addr;
    // A fake "server" on a random port answering with a bogus fingerprint.
    let fake = tokio::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let target = fake.local_addr().unwrap();
    let reply =
        serde_json::to_vec(&Announcement { port: 7878, fingerprint: "AB:CD".into(), shares: vec!["Fake".into()] })
            .unwrap();
    let answer = tokio::spawn(async move {
        let mut buf = [0u8; 64];
        let (_, from) = fake.recv_from(&mut buf).await.unwrap();
        fake.send_to(&reply, from).await.unwrap();
    });
    let found = discover_at(&[target], Ipv4Addr::LOCALHOST, std::time::Duration::from_millis(500))
        .await
        .unwrap();
    answer.await.unwrap();
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn qr_code_round_trips_and_rejects_other_codes() {
    use r3_core::discovery::{parse_qr, qr_text};
    let fp: Fingerprint = core::array::from_fn(|i| i as u8 * 3);
    let addrs = vec!["192.168.0.181:7878".parse().unwrap(), "10.0.0.5:7878".parse().unwrap()];
    let text = qr_text(&addrs, &fp);
    assert!(text.starts_with("r3://192.168.0.181:7878,10.0.0.5:7878?fp="), "{text}");
    assert_eq!(parse_qr(&text), Some((addrs, fp)));

    // The older single-address form still works; the default port is assumed.
    let hex: String = fp.iter().map(|b| format!("{b:02x}")).collect();
    let (one, _) = parse_qr(&format!("r3://192.168.1.20?fp={hex}")).unwrap();
    assert_eq!(one, vec!["192.168.1.20:7878".parse().unwrap()]);

    assert_eq!(parse_qr("https://example.com/?fp=00"), None);
    assert_eq!(parse_qr("r3://192.168.0.181:7878"), None);
    assert_eq!(parse_qr("r3://192.168.0.181:7878?fp=ABCD"), None);
    assert_eq!(parse_qr(&format!("r3://not-an-ip?fp={hex}")), None);
}

#[test]
fn parses_addresses_with_default_port() {
    use r3_core::discovery::parse_addr;
    assert_eq!(parse_addr("192.168.1.20").unwrap().to_string(), "192.168.1.20:7878");
    assert_eq!(parse_addr(" 10.0.0.5:9000 ").unwrap().to_string(), "10.0.0.5:9000");
    assert!(parse_addr("not an address").is_none());
}
