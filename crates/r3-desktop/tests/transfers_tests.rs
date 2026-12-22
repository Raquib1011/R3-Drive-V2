//! Saving and sending files the way the app does it, against a real server
//! over real TLS: stop, continue, a PC that goes away, whole folders. Also
//! what the window gets from the local proxy besides films.

use std::{
    collections::HashMap,
    net::SocketAddr,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use r3_core::{
    client::Client,
    downloads::{info_path, partial_path},
    kdf::KdfParams,
    server::{serve_tls, AppState},
    share::Share,
    tls::TlsIdentity,
};
use r3_desktop_lib::{
    proxy::{self, Conn, Conns},
    transfers::{State, Transfer, Transfers},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    task::JoinHandle,
};

const FAST: KdfParams = KdfParams { m_cost: 64, t_cost: 1, p_cost: 1 };
const BIG: usize = 96 * 1024 * 1024;

fn big() -> Vec<u8> {
    (0..BIG).map(|i| (i / 3 % 251) as u8).collect()
}

struct Pc {
    tmp: tempfile::TempDir,
    share: Share,
    identity: TlsIdentity,
    addr: SocketAddr,
    conns: Conns,
    list: Transfers,
}

impl Pc {
    async fn start() -> (Self, JoinHandle<()>) {
        let tmp = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let shared = tmp.path().join("shared");
        std::fs::create_dir_all(shared.join("Show").join("S01")).unwrap();
        std::fs::write(shared.join("film.mkv"), big()).unwrap();
        std::fs::write(shared.join("Show").join("S01").join("E01.mkv"), b"one").unwrap();
        std::fs::write(shared.join("Show").join("S01").join("E02.mkv"), b"two").unwrap();
        std::fs::write(shared.join("film.srt"), b"1\n00:00:01,000 --> 00:00:02,000\nCaf\xE9\n").unwrap();
        let share = Share::with_params("Films", &shared, "correct horse", FAST).unwrap();
        let share = share.with_inbox(Some(tmp.path().join("inbox")));
        let conns: Conns = Arc::new(Mutex::new(HashMap::new()));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let pc = Pc {
            tmp,
            share,
            identity: TlsIdentity::generate().unwrap(),
            addr,
            list: Transfers::new(conns.clone(), |_| {}),
            conns,
        };
        let server = pc.serve(listener);
        pc.login(1).await;
        (pc, server)
    }

    fn serve(&self, listener: TcpListener) -> JoinHandle<()> {
        let state = AppState::new(vec![self.share.clone()], self.identity.fingerprint());
        let tls = self.identity.server_config().unwrap();
        tokio::spawn(async move {
            let _ = serve_tls(listener, state, tls).await;
        })
    }

    /// Sharing turned on again, at the same address.
    async fn serve_again(&self) -> JoinHandle<()> {
        for _ in 0..50 {
            if let Ok(l) = TcpListener::bind(self.addr).await {
                return self.serve(l);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("the port stays busy");
    }

    async fn login(&self, id: u64) {
        let client = Client::new(self.addr, self.identity.fingerprint());
        let session = client.login(self.share.id, "correct horse").await.unwrap();
        self.conns.lock().unwrap().insert(id, Arc::new(Conn { client, session }));
    }

    fn conn(&self) -> Arc<Conn> {
        let conns = self.conns.lock().unwrap();
        conns.iter().max_by_key(|(id, _)| **id).unwrap().1.clone()
    }

    fn out(&self) -> PathBuf {
        self.tmp.path().join("downloads")
    }

    fn save(&self, path: &str, is_dir: bool) -> Result<(), String> {
        self.list.save(self.conn(), path, is_dir, None, &self.out())
    }

    /// Asks with a login's own token.
    async fn listing(&self, token: &str) -> Result<(), String> {
        let client = Client::new(self.addr, self.identity.fingerprint());
        let session = r3_core::client::Session::with_token(self.share.id, token.into());
        client.list(&session, "").await.map(|_| ()).map_err(|e| e.to_string())
    }

    async fn until(&self, what: &str, f: impl Fn(&Transfer) -> bool) -> Transfer {
        let start = Instant::now();
        loop {
            let list = self.list.list();
            if let Some(t) = list.iter().find(|t| f(t)) {
                return t.clone();
            }
            assert!(start.elapsed() < Duration::from_secs(20), "never {what}: {list:?}");
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }
}

/// Early on: the first news of it is after its first few KB.
fn started(t: &Transfer) -> bool {
    t.state == State::Running && t.done > 0
}

#[tokio::test(flavor = "multi_thread")]
async fn a_download_stops_continues_and_can_be_thrown_away() {
    let (pc, _server) = Pc::start().await;
    let film = pc.out().join("film.mkv");
    pc.save("film.mkv", false).unwrap();
    assert!(pc.save("film.mkv", false).unwrap_err().contains("already"));
    let id = pc.until("started", started).await.id;
    pc.list.stop(id);
    pc.until("stopped", |t| t.state == State::Stopped).await;
    let have = std::fs::metadata(partial_path(&film)).unwrap().len();
    assert!(have > 0 && have < BIG as u64 && !film.exists());

    // Saving it again continues the same row.
    pc.save("film.mkv", false).unwrap();
    let t = pc.until("done", |t| t.state == State::Done).await;
    assert_eq!((t.id, t.done, t.total), (id, BIG as u64, Some(BIG as u64)));
    assert!(std::fs::read(&film).unwrap() == big());

    // A second copy, thrown away in the middle: the first stays.
    pc.save("film.mkv", false).unwrap();
    let id = pc.until("started again", started).await.id;
    pc.list.remove(id);
    let gone = Instant::now();
    while pc.list.list().iter().any(|t| t.id == id) {
        assert!(gone.elapsed() < Duration::from_secs(5));
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let second = pc.out().join("film (1).mkv");
    assert!(film.exists() && !second.exists() && !partial_path(&second).exists() && !info_path(&second).exists());
    // Taking a finished one off the list keeps the file.
    pc.list.remove(t.id);
    assert!(pc.list.list().is_empty() && film.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_download_waits_for_the_pc_and_continues_on_a_new_login() {
    let (pc, server) = Pc::start().await;
    pc.save("film.mkv", false).unwrap();
    pc.until("started", started).await;
    server.abort();
    let t = pc.until("waiting", |t| t.state == State::Waiting).await;
    let have = std::fs::metadata(partial_path(&pc.out().join("film.mkv"))).unwrap().len();
    assert!(have > 0 && have < BIG as u64);

    // Sharing is on again, but the old login is gone: it says what to do.
    let _server = pc.serve_again().await;
    let t2 = pc.until("failed", |t| t.state == State::Failed).await;
    assert!(t2.id == t.id && t2.message.unwrap().contains("Open it again"));
    pc.login(2).await;
    pc.list.resume(t.id).unwrap();
    pc.until("done", |t| t.state == State::Done).await;
    assert!(std::fs::read(pc.out().join("film.mkv")).unwrap() == big());
}

#[tokio::test(flavor = "multi_thread")]
async fn folders_are_saved_and_files_sent() {
    let (pc, _server) = Pc::start().await;
    pc.save("Show", true).unwrap();
    let t = pc.until("done", |t| t.state == State::Done).await;
    assert_eq!((t.kind, t.files_done, t.files, t.done, t.message), ("folder", 2, 2, 6, None));
    assert_eq!(std::fs::read(pc.out().join("Show/S01/E02.mkv")).unwrap(), b"two");

    let photo = pc.tmp.path().join("photo.jpg");
    std::fs::write(&photo, b"a photo").unwrap();
    for _ in 0..2 {
        pc.list.send(pc.conn(), "photo.jpg".into(), std::fs::File::open(&photo).unwrap(), 7);
        pc.until("sent", |t| t.kind == "send" && t.state == State::Done).await;
        while pc.list.summary().active > 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
    let list = pc.list.list();
    assert!(list.iter().any(|t| t.message.as_deref() == Some("Saved there as photo (1).jpg")), "{list:?}");
    assert_eq!(std::fs::read(pc.tmp.path().join("inbox/photo (1).jpg")).unwrap(), b"a photo");
}

/// Leaving the folder doesn't stop what is being saved, and once that is
/// done, the login ends.
#[tokio::test(flavor = "multi_thread")]
async fn leaving_the_folder_lets_downloads_finish() {
    let (pc, _server) = Pc::start().await;
    pc.save("film.mkv", false).unwrap();
    pc.until("started", started).await;
    let token = pc.conns.lock().unwrap().remove(&1).unwrap().session.token().to_string();
    assert!(pc.listing(&token).await.is_ok());
    pc.until("done", |t| t.state == State::Done).await;
    let end = Instant::now();
    while pc.listing(&token).await.is_ok() {
        assert!(end.elapsed() < Duration::from_secs(5), "still logged in");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn ask(url: &str, method: &str, body: &str) -> (u16, String, Vec<u8>) {
    let rest = url.strip_prefix("http://").unwrap();
    let (host, path) = rest.split_once('/').unwrap();
    let mut sock = tokio::net::TcpStream::connect(host).await.unwrap();
    let req = format!(
        "{method} /{path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    sock.write_all(req.as_bytes()).await.unwrap();
    let mut all = Vec::new();
    sock.read_to_end(&mut all).await.unwrap();
    let at = all.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let head = String::from_utf8_lossy(&all[..at]).to_ascii_lowercase();
    (head[9..12].parse().unwrap(), head, all[at + 4..].to_vec())
}

#[tokio::test(flavor = "multi_thread")]
async fn the_window_gets_subtitles_previews_and_positions() {
    let (pc, _server) = Pc::start().await;
    let mut bmp = vec![b'B', b'M', 70, 0, 0, 0, 0, 0, 0, 0, 54, 0, 0, 0, 40, 0, 0, 0, 2, 0, 0, 0, 2, 0, 0, 0, 1, 0, 24, 0];
    bmp.resize(70, 0);
    let odd = "50% off #1 é.bmp"; // a name that needs care in a link
    std::fs::write(pc.tmp.path().join("shared").join(odd), &bmp).unwrap();
    let proxy = proxy::start(pc.conns.clone()).await.unwrap();

    // Old subtitles arrive in UTF-8.
    let (code, head, body) = ask(&proxy.subtitles_url(1, "film.srt").unwrap(), "GET", "").await;
    assert!(code == 200 && head.contains("utf-8") && String::from_utf8(body).unwrap().contains("Café"));

    let base = proxy.previews_url(1).unwrap();
    let (code, head, _) = ask(&format!("{base}/film.srt"), "GET", "").await;
    assert!(code == 404, "{head}");
    if cfg!(windows) {
        let link = format!("{base}/50%25%20off%20%231%20%C3%A9.bmp?1");
        for _ in 0..2 {
            let (code, head, body) = ask(&link, "GET", "").await;
            assert!(code == 200 && head.contains("image/jpeg") && head.contains("no-store"), "{head}");
            assert_eq!(body[..3], [0xFF, 0xD8, 0xFF]);
        }
    }

    // The phone's player reports how far it got, for its own film only.
    let seen = Arc::new(Mutex::new(Vec::new()));
    let s2 = seen.clone();
    proxy.on_watched(move |conn, path, pos, dur| s2.lock().unwrap().push((conn, path, pos, dur)));
    let film = proxy.url(1, "film.mkv").unwrap();
    let report = proxy.report_url(&film).unwrap();
    assert_eq!(ask(&report, "POST", "90500 6000000").await.0, 204);
    for bad in ["", "1", "a b", "1 2 3", "-5 10"] {
        assert_eq!(ask(&report, "POST", bad).await.0, 400, "{bad:?}");
    }
    assert_eq!(ask(&report, "POST", &"9".repeat(5000)).await.0, 413);
    assert_eq!(ask(&proxy.report_url(&base).unwrap(), "POST", "1 2").await.0, 404);
    assert_eq!(*seen.lock().unwrap(), [(1, "film.mkv".to_string(), 90.5, 6000.0)]);

    // A film's token opens nothing else, and all of it ends with the folder.
    let token = film.split('/').nth(4).unwrap();
    let host = film.split("/v/").next().unwrap();
    assert_eq!(ask(&format!("{host}/t/{token}/film.mkv"), "GET", "").await.0, 404);
    assert_eq!(ask(&format!("{host}/p/{token}/0/500"), "GET", "").await.0, 404);
    proxy.forget(1);
    assert_eq!(ask(&format!("{base}/film.srt"), "GET", "").await.0, 404);
    assert_eq!(ask(&report, "POST", "1 2").await.0, 404);
}
