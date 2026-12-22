//! Over real TLS: files sent to the inbox, previews, reading the start of a
//! file, and a PC that goes silent in the middle of a transfer.

mod common;

use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use common::*;
use r3_core::{
    client::{Client, ClientError, Session},
    server::{serve_tls, AppState},
    share::Share,
    tls::TlsIdentity,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

struct Up {
    tmp: tempfile::TempDir,
    share: Share,
    state: AppState,
    addr: SocketAddr,
    client: Client,
    session: Session,
}

impl Up {
    fn inbox(&self) -> PathBuf {
        self.tmp.path().join("inbox")
    }

    async fn send(&self, name: &str, data: &'static [u8]) -> Result<String, ClientError> {
        self.client.send_file(&self.session, name, data, data.len() as u64, |_, _| {}).await
    }
}

async fn up(inbox: bool) -> Up {
    let (tmp, share) = setup();
    let share = share.with_inbox(inbox.then(|| tmp.path().join("inbox")));
    let identity = TlsIdentity::generate().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = AppState::new(vec![share.clone()], identity.fingerprint());
    tokio::spawn(serve_tls(listener, state.clone(), identity.server_config().unwrap()));
    let client = Client::new(addr, identity.fingerprint());
    let session = client.login(share.id, PASSWORD).await.unwrap();
    Up { tmp, share, state, addr, client, session }
}

fn names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .map(|d| d.map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    v.sort();
    v
}

#[tokio::test]
async fn files_sent_land_in_the_inbox_and_nowhere_else() {
    let u = up(true).await;
    assert!(u.client.shares().await.unwrap()[0].inbox);
    let before = names(&u.tmp.path().join("shared"));

    assert_eq!(u.send("photo.jpg", b"first").await.unwrap(), "photo.jpg");
    // The same name again: both are kept.
    assert_eq!(u.send("photo.jpg", b"second").await.unwrap(), "photo (1).jpg");
    // Names that try to go somewhere else, or look like our own files.
    for bad in ["../../secret.txt", "..\\..\\secret.txt", "C:\\Windows\\secret.txt", "/etc/secret.txt"] {
        let name = u.send(bad, b"x").await.unwrap();
        assert!(name.starts_with("secret"), "{bad} -> {name}");
    }
    assert!(u.send("..", b"x").await.is_err());
    assert_eq!(u.send("empty.txt", b"").await.unwrap(), "empty.txt");

    assert_eq!(std::fs::read(u.inbox().join("photo.jpg")).unwrap(), b"first");
    assert_eq!(std::fs::read(u.inbox().join("photo (1).jpg")).unwrap(), b"second");
    assert_eq!(std::fs::read(u.tmp.path().join("secret.txt")).unwrap(), b"top secret");
    assert_eq!(names(&u.tmp.path().join("shared")), before);
    assert!(names(&u.inbox()).iter().all(|n| !n.contains("r3part")));
    // Windows is told they came from elsewhere.
    #[cfg(windows)]
    assert!(std::fs::read_to_string(u.inbox().join("photo.jpg:Zone.Identifier")).unwrap().contains("ZoneId=3"));

    let list = u.state.inbox().received();
    assert_eq!((list.len(), list[0].name.as_str(), list[0].from.to_string()), (7, "empty.txt", "127.0.0.1".into()));
}

#[tokio::test]
async fn nothing_can_be_sent_unless_the_owner_allows_it() {
    let u = up(false).await;
    assert!(!u.client.shares().await.unwrap()[0].inbox);
    assert!(matches!(u.send("a.txt", b"x").await, Err(ClientError::NotFound)));
    assert!(!u.inbox().exists());

    // Allowed, but not logged in.
    let u = up(true).await;
    let app = app_at(&u.state, client_addr());
    let uri = format!("/api/shares/{}/inbox/a.txt", u.share.id);
    let len = [(axum::http::header::CONTENT_LENGTH, "1".to_string())];
    let (status, _) = send(&app, axum::http::Method::PUT, &uri, &len, None).await;
    assert_eq!(status, 401);
    assert!(!u.inbox().exists());
}

/// Hands out `fast` bytes, then a little at a time for as long as asked.
fn slow_file(fast: usize) -> tokio::io::DuplexStream {
    let (mut write, read) = tokio::io::duplex(64 * 1024);
    tokio::spawn(async move {
        if write.write_all(&vec![1u8; fast]).await.is_ok() {
            while write.write_all(&[1u8; 1024]).await.is_ok() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
    });
    read
}

#[tokio::test(flavor = "multi_thread")]
async fn half_a_file_is_never_kept() {
    let u = up(true).await;
    let len = 1u64 << 30;
    // The sender gives up.
    let sending = u.client.send_file(&u.session, "film.mkv", slow_file(1_000_000), len, |_, _| {});
    assert!(tokio::time::timeout(Duration::from_millis(600), sending).await.is_err());
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(names(&u.inbox()), Vec::<String>::new());

    // The owner turns the inbox off in the middle.
    let (state, share) = (u.state.clone(), u.share.clone());
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(500)).await;
        state.replace_shares(vec![share.with_inbox(None)]);
    });
    let sending = u.client.send_file(&u.session, "film.mkv", slow_file(1_000_000), len, |_, _| {});
    let result = tokio::time::timeout(Duration::from_secs(10), sending).await.expect("it must end soon");
    assert!(result.is_err(), "{result:?}");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(names(&u.inbox()), Vec::<String>::new());
    // Still logged in for everything else.
    assert!(u.client.list(&u.session, "").await.is_ok());
}

#[tokio::test]
async fn a_file_that_cannot_fit_is_refused_at_once() {
    let u = up(true).await;
    let r = u.client.send_file(&u.session, "huge.bin", slow_file(1000), u64::MAX / 4, |_, _| {}).await;
    if cfg!(windows) {
        assert!(matches!(r, Err(ClientError::Full | ClientError::Http(_))), "{r:?}");
        assert_eq!(names(&u.inbox()), Vec::<String>::new());
    }
}

#[tokio::test]
async fn the_start_of_a_file_can_be_read() {
    let u = up(false).await;
    std::fs::write(u.tmp.path().join("shared").join("empty.txt"), b"").unwrap();
    let read = |name: &'static str, n| {
        let u = &u;
        async move { u.client.read_start(&u.session, name, n).await }
    };
    assert_eq!(read("hello.txt", 5).await.unwrap(), (b"hello".to_vec(), true));
    assert_eq!(read("hello.txt", 11).await.unwrap(), (b"hello world".to_vec(), false));
    assert_eq!(read("hello.txt", 100).await.unwrap(), (b"hello world".to_vec(), false));
    assert_eq!(read("empty.txt", 100).await.unwrap(), (Vec::new(), false));
    assert!(matches!(read("none.txt", 100).await, Err(ClientError::NotFound)));
}

#[tokio::test]
async fn previews_need_a_login_and_only_show_shared_pictures() {
    let u = up(false).await;
    let root = u.tmp.path().join("shared");
    // A 2x2 bitmap, big enough for Windows to draw.
    let mut bmp = vec![b'B', b'M', 70, 0, 0, 0, 0, 0, 0, 0, 54, 0, 0, 0, 40, 0, 0, 0, 2, 0, 0, 0, 2, 0, 0, 0, 1, 0, 24, 0];
    bmp.resize(70, 0);
    std::fs::create_dir_all(root.join("r3-data")).unwrap();
    for f in ["pic.bmp", "r3-data/pic.bmp", "../outside.bmp"] {
        std::fs::write(root.join(f), &bmp).unwrap();
    }
    std::fs::write(root.join("broken.jpg"), b"not a picture").unwrap();

    if cfg!(windows) {
        let jpeg = u.client.thumb(&u.session, "pic.bmp").await.unwrap();
        assert_eq!(jpeg[..3], [0xFF, 0xD8, 0xFF]);
        assert_eq!(u.client.thumb(&u.session, "pic.bmp").await.unwrap(), jpeg);
    }
    for none in ["hello.txt", "broken.jpg", "missing.jpg", "r3-data/pic.bmp", "../outside.bmp"] {
        assert!(matches!(u.client.thumb(&u.session, none).await, Err(ClientError::NotFound | ClientError::Server(..))), "{none}");
    }
    let app = app_at(&u.state, client_addr());
    let (status, _) = get(&app, &format!("/api/shares/{}/thumb/pic.bmp", u.share.id), None, None).await;
    assert_eq!(status, 401);
}

/// A PC that is switched off or walks out of Wi-Fi says nothing: the
/// connection just goes quiet.
#[tokio::test(flavor = "multi_thread")]
async fn a_silent_pc_is_noticed_and_the_download_continues_later() {
    let u = up(false).await;
    let data = vec![7u8; 8 * 1024 * 1024];
    std::fs::write(u.tmp.path().join("shared").join("film.bin"), &data).unwrap();

    // Passes on 3 MB from the PC, then nothing, without closing.
    let relay = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let relay_addr = relay.local_addr().unwrap();
    let real = u.addr;
    tokio::spawn(async move {
        while let Ok((mut a, _)) = relay.accept().await {
            tokio::spawn(async move {
                let mut b = tokio::net::TcpStream::connect(real).await.unwrap();
                let (mut ar, mut aw) = a.split();
                let (br, mut bw) = b.split();
                let up = tokio::io::copy(&mut ar, &mut bw);
                let mut some = br.take(3 * 1024 * 1024);
                let down = async {
                    let _ = tokio::io::copy(&mut some, &mut aw).await;
                    std::future::pending::<()>().await
                };
                tokio::select! { _ = up => {}, _ = down => {} }
            });
        }
    });

    let fp = TlsFp::of(&u).await;
    let far = Client::new(relay_addr, fp).with_stall_timeout(Duration::from_millis(700));
    let dest = u.tmp.path().join("film.bin");
    let t = Instant::now();
    let r = far.download(&u.session, "film.bin", &dest, |_, _| {}).await;
    assert!(matches!(r, Err(ClientError::Io(ref e)) if e.kind() == std::io::ErrorKind::TimedOut), "{r:?}");
    assert!(t.elapsed() < Duration::from_secs(10));
    // Back in reach: only the rest is fetched.
    let mut first = None;
    u.client.download(&u.session, "film.bin", &dest, |n, _| { first.get_or_insert(n); }).await.unwrap();
    assert!(first.unwrap() > 1_000_000);
    assert!(std::fs::read(&dest).unwrap() == data);
}

struct TlsFp;
impl TlsFp {
    async fn of(u: &Up) -> r3_core::tls::Fingerprint {
        r3_core::client::fetch_fingerprint(u.addr).await.unwrap()
    }
}

fn files_under(dir: &Path) -> Vec<String> {
    fn walk(dir: &Path, base: &Path, out: &mut Vec<String>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                walk(&p, base, out);
            } else {
                out.push(p.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

#[tokio::test(flavor = "multi_thread")]
async fn a_whole_folder_is_saved_and_continues_after_a_stop() {
    use r3_core::{
        client::Stop,
        downloads::{info_path, partial_path},
        folders::{discard, pick_folder, FolderProgress},
    };
    let u = up(false).await;
    let show = u.tmp.path().join("shared").join("Show");
    std::fs::create_dir_all(show.join("S01")).unwrap();
    std::fs::create_dir_all(show.join("Empty")).unwrap();
    let big: Vec<u8> = (0..24 * 1024 * 1024).map(|i| (i % 251) as u8).collect();
    std::fs::write(show.join("S01").join("E01.mkv"), &big).unwrap();
    std::fs::write(show.join("S01").join("E02.mkv"), &big).unwrap();
    std::fs::write(show.join("a.txt"), b"notes").unwrap();

    let out = u.tmp.path().join("downloads");
    // The person's own folder of that name is left alone.
    std::fs::create_dir_all(out.join("Show")).unwrap();
    std::fs::write(out.join("Show").join("mine.txt"), b"mine").unwrap();
    let source = u.client.source_id(u.share.id, "Show");
    let dest = pick_folder(&out, "Show", &source, |_| false).unwrap();
    assert_eq!(dest, out.join("Show (1)"));

    // Stop in the middle of the second film.
    let stop = Stop::default();
    let s2 = stop.clone();
    let r = u.client.download_folder(&u.session, "Show", &dest, &stop, |p: FolderProgress| {
        if p.done > 30_000_000 {
            s2.stop();
        }
    });
    assert!(matches!(r.await, Err(ClientError::Stopped)));
    let e02 = dest.join("S01").join("E02.mkv");
    let have = std::fs::metadata(partial_path(&e02)).unwrap().len();
    assert!(have > 1_000_000 && !e02.exists());

    // The same folder again continues there; another one of that name doesn't.
    assert_eq!(pick_folder(&out, "Show", &source, |_| false).unwrap(), dest);
    let other = pick_folder(&out, "Show", "another folder", |_| false).unwrap();
    assert_eq!(other, out.join("Show (2)"));
    discard(&other);
    assert!(!other.exists() && !info_path(&other).exists());

    let mut first = None;
    let saved = u
        .client
        .download_folder(&u.session, "Show", &dest, &Stop::default(), |p| {
            if p.files_done == 2 && p.done > 25_200_000 {
                first.get_or_insert(p.done);
            }
        })
        .await
        .unwrap();
    assert_eq!((saved.files, saved.skipped, saved.bytes), (3, 0, 2 * big.len() as u64 + 5));
    assert!(first.unwrap() > have, "the second film started over");
    assert!(std::fs::read(&e02).unwrap() == big);
    assert_eq!(files_under(&dest), ["S01/E01.mkv", "S01/E02.mkv", "a.txt"]);
    assert!(dest.join("Empty").is_dir() && !info_path(&dest).exists());
    assert_eq!(names(&out.join("Show")), ["mine.txt"]);
    // Finished: saving it again makes a new copy.
    assert_eq!(pick_folder(&out, "Show", &source, |_| false).unwrap(), out.join("Show (2)"));
}

#[test]
fn giving_up_on_a_folder_keeps_the_files_that_arrived() {
    use r3_core::folders::{discard, pick_folder};
    let tmp = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let dest = pick_folder(tmp.path(), "Show", "x", |_| false).unwrap();
    std::fs::create_dir_all(dest.join("S01")).unwrap();
    std::fs::create_dir_all(dest.join("S02")).unwrap();
    for f in ["S01/E01.mkv", "S01/E02.mkv.r3part", "S01/E02.mkv.r3info", "S02/E01.mkv.r3part"] {
        std::fs::write(dest.join(f), b"x").unwrap();
    }
    discard(&dest);
    assert_eq!(files_under(tmp.path()), ["Show/S01/E01.mkv"]);
    assert!(!dest.join("S02").exists());
    // A folder that isn't one of ours is never touched.
    std::fs::write(dest.join("S01/other.r3part"), b"x").unwrap();
    discard(&dest);
    assert!(dest.join("S01/other.r3part").exists());
}
