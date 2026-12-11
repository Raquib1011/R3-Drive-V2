//! R3-Drive app (Tauri 2), shared by the Windows exe (main.rs) and the
//! Android app (`mobile_entry_point` below). The UI lives in crates/r3-ui;
//! everything that touches the network or the disk happens here, through
//! r3-core.

mod proxy;

use std::{
    collections::{HashMap, HashSet},
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

use base64::{engine::general_purpose::STANDARD, Engine};
use proxy::{Conn, Conns, Proxy};
use r3_core::{
    client::{fetch_fingerprint, Client},
    discovery::{self, Announcement},
    downloads::{pick_destination, safe_file_name},
    known::KnownServers,
    server::{serve_tls, AppState as ServerState, Entry},
    share::{Share, ShareInfo},
    tls::{format_fingerprint, parse_fingerprint, Fingerprint, TlsIdentity},
};
use serde::{Deserialize, Serialize};
use tauri::{async_runtime::JoinHandle, AppHandle, Emitter, State, WebviewUrl, WebviewWindowBuilder};

type CmdResult<T> = Result<T, String>;

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

struct Backend {
    /// Certificate, key, trusted servers, saved shares.
    data_dir: PathBuf,
    /// Where downloads go unless the user picks a folder.
    downloads_dir: PathBuf,
    server: Mutex<Option<Running>>,
    conns: Conns,
    next_conn: AtomicU64,
    proxy: Proxy,
    /// Files being downloaded right now, so the same file isn't written twice at once.
    active_downloads: Arc<Mutex<HashSet<PathBuf>>>,
}

struct Running {
    tasks: Vec<JoinHandle<()>>,
    status: ServerStatus,
}

impl Drop for Running {
    fn drop(&mut self) {
        for t in &self.tasks {
            t.abort();
        }
    }
}

// ---------- about this device ----------

#[derive(Debug, Serialize)]
struct AppInfo {
    /// Phone app: connect only (no sharing yet), no folder picker.
    mobile: bool,
    downloads: String,
}

#[tauri::command]
fn app_info(st: State<'_, Backend>) -> AppInfo {
    AppInfo { mobile: cfg!(mobile), downloads: st.downloads_dir.display().to_string() }
}

// ---------- sharing ----------

#[derive(Debug, Clone, Serialize, Default)]
struct ServerStatus {
    running: bool,
    port: u16,
    addresses: Vec<String>,
    fingerprint: String,
    /// QR code (SVG data URL) with address + fingerprint. Never the password.
    qr: Option<String>,
    shares: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct ShareInput {
    name: String,
    folder: String,
    password: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SavedShare {
    name: String,
    folder: String,
}

fn qr_data_url(text: &str) -> Option<String> {
    use qrcode::render::svg;
    let code = qrcode::QrCode::new(text.as_bytes()).ok()?;
    let image = code
        .render::<svg::Color>()
        .min_dimensions(220, 220)
        .dark_color(svg::Color("#111111"))
        .light_color(svg::Color("#ffffff"))
        .build();
    Some(format!("data:image/svg+xml;base64,{}", STANDARD.encode(image)))
}

fn shares_file(data_dir: &Path) -> PathBuf {
    data_dir.join("shares.json")
}

/// Folders and names from last time. Passwords are never saved.
#[tauri::command]
fn saved_shares(st: State<'_, Backend>) -> Vec<SavedShare> {
    std::fs::read(shares_file(&st.data_dir))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

#[cfg(desktop)]
#[tauri::command]
async fn pick_folder(title: Option<String>) -> CmdResult<Option<String>> {
    tauri::async_runtime::spawn_blocking(move || {
        rfd::FileDialog::new()
            .set_title(title.as_deref().unwrap_or("Choose a folder"))
            .pick_folder()
            .map(|p| p.display().to_string())
    })
    .await
    .map_err(err)
}

#[cfg(mobile)]
#[tauri::command]
async fn pick_folder(title: Option<String>) -> CmdResult<Option<String>> {
    let _ = title;
    Err("Choosing a folder isn't available on the phone yet.".into())
}

#[tauri::command]
fn server_status(st: State<'_, Backend>) -> ServerStatus {
    lock(&st.server).as_ref().map(|r| r.status.clone()).unwrap_or_default()
}

#[tauri::command]
fn stop_server(st: State<'_, Backend>) -> ServerStatus {
    lock(&st.server).take();
    ServerStatus::default()
}

#[tauri::command]
async fn start_server(st: State<'_, Backend>, shares: Vec<ShareInput>, port: u16) -> CmdResult<ServerStatus> {
    let was_running = lock(&st.server).take().is_some();
    if was_running {
        // Let the old listener close before binding the port again.
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    if shares.is_empty() {
        return Err("Add at least one folder to share.".into());
    }
    let mut names: Vec<String> = shares.iter().map(|s| s.name.trim().to_lowercase()).collect();
    names.sort();
    names.dedup();
    if names.len() != shares.len() {
        return Err("Each shared folder needs a different name.".into());
    }

    let saved: Vec<SavedShare> =
        shares.iter().map(|s| SavedShare { name: s.name.clone(), folder: s.folder.clone() }).collect();
    // Argon2 is deliberately slow: hash off the async threads.
    let built = tauri::async_runtime::spawn_blocking(move || {
        shares
            .into_iter()
            .map(|s| Share::new(s.name.clone(), &s.folder, &s.password).map_err(|e| format!("\"{}\": {e}", s.name)))
            .collect::<Result<Vec<_>, String>>()
    })
    .await
    .map_err(err)??;
    let _ = std::fs::write(shares_file(&st.data_dir), serde_json::to_vec_pretty(&saved).unwrap_or_default());

    let identity = TlsIdentity::load_or_create(&st.data_dir).map_err(err)?;
    let fp = identity.fingerprint();
    let tls = identity.server_config().map_err(err)?;
    let listener = tokio::net::TcpListener::bind(("0.0.0.0", port))
        .await
        .map_err(|e| format!("Could not use port {port}: {e}"))?;
    let port = listener.local_addr().map_err(err)?.port();
    let share_names: Vec<String> = built.iter().map(|s| s.name.clone()).collect();

    let server = tauri::async_runtime::spawn(async move {
        let _ = serve_tls(listener, ServerState::new(built, fp), tls).await;
    });
    let announcement = Announcement { port, fingerprint: format_fingerprint(&fp), shares: share_names.clone() };
    let responder = tauri::async_runtime::spawn(async move {
        let _ = discovery::respond(announcement).await;
    });

    let addresses: Vec<String> =
        discovery::lan_ips().into_iter().map(|ip| SocketAddr::new(ip, port).to_string()).collect();
    let hex = format_fingerprint(&fp).replace(':', "");
    let qr = addresses.first().and_then(|a| qr_data_url(&format!("r3://{a}?fp={hex}")));
    let status = ServerStatus {
        running: true,
        port,
        addresses,
        fingerprint: format_fingerprint(&fp),
        qr,
        shares: share_names,
    };
    *lock(&st.server) = Some(Running { tasks: vec![server, responder], status: status.clone() });
    Ok(status)
}

// ---------- connecting ----------

#[derive(Debug, Serialize)]
struct FoundServer {
    addr: String,
    fingerprint: String,
    shares: Vec<String>,
    trusted: bool,
}

fn known(st: &Backend) -> CmdResult<KnownServers> {
    KnownServers::load(&st.data_dir).map_err(err)
}

fn parse_addr(addr: &str) -> CmdResult<SocketAddr> {
    discovery::parse_addr(addr).ok_or_else(|| format!("\"{addr}\" is not an address like 192.168.1.20"))
}

#[tauri::command]
async fn discover(st: State<'_, Backend>) -> CmdResult<Vec<FoundServer>> {
    let found = discovery::discover(Duration::from_millis(1200)).await.map_err(err)?;
    let k = known(&st)?;
    Ok(found
        .into_iter()
        .map(|f| {
            let addr = f.addr.to_string();
            let trusted = k.get(&addr).map(|fp| format_fingerprint(&fp)) == Some(f.fingerprint.clone());
            FoundServer { addr, fingerprint: f.fingerprint, shares: f.shares, trusted }
        })
        .collect())
}

#[derive(Debug, Serialize)]
struct Probe {
    addr: String,
    /// What the server presented just now, read from its certificate.
    fingerprint: String,
    trusted: bool,
    /// We trusted a different certificate for this address before.
    changed: bool,
}

#[tauri::command]
async fn probe(st: State<'_, Backend>, addr: String) -> CmdResult<Probe> {
    let sa = parse_addr(&addr)?;
    let fp = fetch_fingerprint(sa).await.map_err(|e| format!("Can't reach {sa}: {e}"))?;
    let prev = known(&st)?.get(&sa.to_string());
    Ok(Probe {
        addr: sa.to_string(),
        fingerprint: format_fingerprint(&fp),
        trusted: prev == Some(fp),
        changed: prev.is_some_and(|p| p != fp),
    })
}

#[tauri::command]
fn trust(st: State<'_, Backend>, addr: String, fingerprint: String) -> CmdResult<()> {
    let sa = parse_addr(&addr)?;
    let fp = parse_fingerprint(&fingerprint).ok_or("bad fingerprint")?;
    let mut k = known(&st)?;
    k.insert(&sa.to_string(), &fp);
    k.save().map_err(err)
}

fn trusted_client(st: &Backend, addr: &str) -> CmdResult<Client> {
    let sa = parse_addr(addr)?;
    let fp: Fingerprint = known(st)?.get(&sa.to_string()).ok_or("This server isn't trusted yet.")?;
    Ok(Client::new(sa, fp))
}

#[tauri::command]
async fn list_shares(st: State<'_, Backend>, addr: String) -> CmdResult<Vec<ShareInfo>> {
    trusted_client(&st, &addr)?.shares().await.map_err(err)
}

#[tauri::command]
async fn login(st: State<'_, Backend>, addr: String, share_id: String, password: String) -> CmdResult<u64> {
    let client = trusted_client(&st, &addr)?;
    let id = share_id.parse().map_err(err)?;
    let session = client.login(id, &password).await.map_err(err)?;
    let conn = st.next_conn.fetch_add(1, Ordering::Relaxed);
    lock(&st.conns).insert(conn, Arc::new(Conn { client, session }));
    Ok(conn)
}

fn conn(st: &Backend, id: u64) -> CmdResult<Arc<Conn>> {
    lock(&st.conns).get(&id).cloned().ok_or_else(|| "Not logged in.".to_string())
}

#[tauri::command]
async fn list_dir(st: State<'_, Backend>, conn_id: u64, path: String) -> CmdResult<Vec<Entry>> {
    let c = conn(&st, conn_id)?;
    c.client.list(&c.session, &path).await.map_err(err)
}

#[tauri::command]
async fn logout(st: State<'_, Backend>, conn_id: u64) -> CmdResult<()> {
    let removed = lock(&st.conns).remove(&conn_id);
    if let Some(c) = removed.and_then(|c| Arc::try_unwrap(c).ok()) {
        let _ = c.client.logout(c.session).await;
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize)]
struct Progress {
    id: String,
    done: u64,
    total: Option<u64>,
    finished: bool,
    error: Option<String>,
}

/// Starts a download and returns its id at once; progress arrives as
/// `download-progress` events.
#[tauri::command]
async fn download(
    app: AppHandle,
    st: State<'_, Backend>,
    conn_id: u64,
    path: String,
    folder: Option<String>,
) -> CmdResult<String> {
    let c = conn(&st, conn_id)?;
    // The name comes from the server: make it a plain, safe file name.
    let name = safe_file_name(&path).ok_or("That file has no usable name.")?;
    let dir = match folder {
        Some(f) => PathBuf::from(f),
        None => st.downloads_dir.clone(),
    };
    std::fs::create_dir_all(&dir).map_err(|e| format!("Can't use {}: {e}", dir.display()))?;
    let dest = {
        let mut active = lock(&st.active_downloads);
        // Never over an existing file: "name (1).ext" etc. An unfinished
        // download of the same name continues instead.
        let dest = pick_destination(&dir, &name).ok_or_else(|| format!("Too many files named {name} already."))?;
        if !active.insert(dest.clone()) {
            return Err(format!("{name} is already downloading."));
        }
        dest
    };
    let id = format!("{conn_id}:{path}");
    let dest_text = dest.display().to_string();

    let task_id = id.clone();
    let active = st.active_downloads.clone();
    tauri::async_runtime::spawn(async move {
        let mut last = Instant::now() - Duration::from_secs(1);
        let result = c
            .client
            .download(&c.session, &path, &dest, |done, total| {
                if last.elapsed() >= Duration::from_millis(200) {
                    last = Instant::now();
                    let _ = app.emit(
                        "download-progress",
                        Progress { id: task_id.clone(), done, total, finished: false, error: None },
                    );
                }
            })
            .await;
        lock(&active).remove(&dest);
        let p = match result {
            Ok(n) => Progress { id: task_id, done: n, total: Some(n), finished: true, error: None },
            Err(e) => Progress { id: task_id, done: 0, total: None, finished: true, error: Some(e.to_string()) },
        };
        let _ = app.emit("download-progress", p);
    });
    Ok(dest_text)
}

#[tauri::command]
fn stream_url(st: State<'_, Backend>, conn_id: u64, path: String) -> CmdResult<String> {
    conn(&st, conn_id)?;
    Ok(st.proxy.url(conn_id, &path))
}

#[tauri::command]
fn downloads_folder(st: State<'_, Backend>) -> String {
    st.downloads_dir.display().to_string()
}

#[cfg(desktop)]
#[tauri::command]
fn open_folder(path: String) -> CmdResult<()> {
    let p = PathBuf::from(&path);
    if !p.is_dir() {
        return Err("Folder not found.".into());
    }
    std::process::Command::new("explorer").arg(p).spawn().map(|_| ()).map_err(err)
}

#[cfg(mobile)]
#[tauri::command]
fn open_folder(path: String) -> CmdResult<()> {
    Err(format!("Open your Files app and look in {path}."))
}

// ---------- folders ----------

type SetupResult<T> = Result<T, Box<dyn std::error::Error>>;

/// Windows: `r3-data\` and `r3-downloads\` beside R3-Drive.exe (portable, never C:).
#[cfg(desktop)]
fn folders(_app: &tauri::App) -> SetupResult<(PathBuf, PathBuf)> {
    Ok((r3_core::portable::data_dir()?, r3_core::portable::downloads_dir()?))
}

/// Android: data in the app's private storage (removed with the app);
/// downloads in the phone's shared Download/R3-Drive folder so the Files app
/// and video players can see them. Android 10 and older don't let apps write
/// there without a storage permission, so downloads then go to the app's own
/// download folder, and failing that to private storage.
#[cfg(mobile)]
fn folders(app: &tauri::App) -> SetupResult<(PathBuf, PathBuf)> {
    use tauri::Manager;
    let data = app.path().app_data_dir()?;
    std::fs::create_dir_all(&data)?;
    let storage = std::env::var("EXTERNAL_STORAGE").unwrap_or_else(|_| "/storage/emulated/0".into());
    let mut candidates = vec![PathBuf::from(storage).join("Download").join("R3-Drive")];
    if let Ok(d) = app.path().download_dir() {
        candidates.push(d.join("R3-Drive"));
    }
    let downloads = candidates.into_iter().find(|d| writable(d)).unwrap_or_else(|| data.join("downloads"));
    std::fs::create_dir_all(&downloads)?;
    Ok((data, downloads))
}

#[cfg(mobile)]
fn writable(dir: &Path) -> bool {
    let probe = dir.join(".r3-write-test");
    let ok = std::fs::create_dir_all(dir).is_ok() && std::fs::write(&probe, b"").is_ok();
    let _ = std::fs::remove_file(probe);
    ok
}

// ---------- start ----------

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let conns: Conns = Arc::new(Mutex::new(HashMap::new()));

    tauri::Builder::default()
        .setup(move |app| {
            use tauri::Manager;
            let (data_dir, downloads_dir) = folders(app)?;
            let proxy = tauri::async_runtime::block_on(proxy::start(conns.clone()))?;
            app.manage(Backend {
                data_dir: data_dir.clone(),
                downloads_dir,
                server: Mutex::new(None),
                conns,
                next_conn: AtomicU64::new(1),
                proxy,
                active_downloads: Arc::new(Mutex::new(HashSet::new())),
            });
            let window = WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()));
            // Frameless window: the UI draws its own title bar, so the app looks
            // the same on every Windows version.
            // WebView2 would otherwise keep its profile in AppData on C:.
            #[cfg(desktop)]
            let window = window
                .title("R3-Drive")
                .inner_size(1100.0, 740.0)
                .min_inner_size(820.0, 560.0)
                .decorations(false)
                .shadow(true)
                .data_directory(data_dir.join("webview"));
            window.build()?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            app_info,
            saved_shares,
            pick_folder,
            server_status,
            start_server,
            stop_server,
            discover,
            probe,
            trust,
            list_shares,
            login,
            list_dir,
            logout,
            download,
            stream_url,
            downloads_folder,
            open_folder,
        ])
        .run(tauri::generate_context!())
        .expect("error while running R3-Drive");
}
