//! R3-Drive desktop app (Tauri 2). The UI lives in `ui/`; everything that
//! touches the network or the disk happens here, through r3-core.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod proxy;

use std::{
    collections::HashMap,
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
    known::KnownServers,
    portable,
    server::{serve_tls, AppState as ServerState, Entry},
    share::{Share, ShareInfo},
    tls::{format_fingerprint, parse_fingerprint, Fingerprint, TlsIdentity},
};
use serde::{Deserialize, Serialize};
use tauri::{
    async_runtime::JoinHandle,
    window::{Effect, EffectsBuilder},
    AppHandle, Emitter, State, WebviewUrl, WebviewWindowBuilder,
};

type CmdResult<T> = Result<T, String>;

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

struct Desktop {
    data_dir: PathBuf,
    server: Mutex<Option<Running>>,
    conns: Conns,
    next_conn: AtomicU64,
    proxy: Proxy,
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
fn saved_shares(st: State<'_, Desktop>) -> Vec<SavedShare> {
    std::fs::read(shares_file(&st.data_dir))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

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

#[tauri::command]
fn server_status(st: State<'_, Desktop>) -> ServerStatus {
    lock(&st.server).as_ref().map(|r| r.status.clone()).unwrap_or_default()
}

#[tauri::command]
fn stop_server(st: State<'_, Desktop>) -> ServerStatus {
    lock(&st.server).take();
    ServerStatus::default()
}

#[tauri::command]
async fn start_server(st: State<'_, Desktop>, shares: Vec<ShareInput>, port: u16) -> CmdResult<ServerStatus> {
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

fn known(st: &Desktop) -> CmdResult<KnownServers> {
    KnownServers::load(&st.data_dir).map_err(err)
}

fn parse_addr(addr: &str) -> CmdResult<SocketAddr> {
    discovery::parse_addr(addr).ok_or_else(|| format!("\"{addr}\" is not an address like 192.168.1.20"))
}

#[tauri::command]
async fn discover(st: State<'_, Desktop>) -> CmdResult<Vec<FoundServer>> {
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
async fn probe(st: State<'_, Desktop>, addr: String) -> CmdResult<Probe> {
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
fn trust(st: State<'_, Desktop>, addr: String, fingerprint: String) -> CmdResult<()> {
    let sa = parse_addr(&addr)?;
    let fp = parse_fingerprint(&fingerprint).ok_or("bad fingerprint")?;
    let mut k = known(&st)?;
    k.insert(&sa.to_string(), &fp);
    k.save().map_err(err)
}

fn trusted_client(st: &Desktop, addr: &str) -> CmdResult<Client> {
    let sa = parse_addr(addr)?;
    let fp: Fingerprint = known(st)?.get(&sa.to_string()).ok_or("This server isn't trusted yet.")?;
    Ok(Client::new(sa, fp))
}

#[tauri::command]
async fn list_shares(st: State<'_, Desktop>, addr: String) -> CmdResult<Vec<ShareInfo>> {
    trusted_client(&st, &addr)?.shares().await.map_err(err)
}

#[tauri::command]
async fn login(st: State<'_, Desktop>, addr: String, share_id: String, password: String) -> CmdResult<u64> {
    let client = trusted_client(&st, &addr)?;
    let id = share_id.parse().map_err(err)?;
    let session = client.login(id, &password).await.map_err(err)?;
    let conn = st.next_conn.fetch_add(1, Ordering::Relaxed);
    lock(&st.conns).insert(conn, Arc::new(Conn { client, session }));
    Ok(conn)
}

fn conn(st: &Desktop, id: u64) -> CmdResult<Arc<Conn>> {
    lock(&st.conns).get(&id).cloned().ok_or_else(|| "Not logged in.".to_string())
}

#[tauri::command]
async fn list_dir(st: State<'_, Desktop>, conn_id: u64, path: String) -> CmdResult<Vec<Entry>> {
    let c = conn(&st, conn_id)?;
    c.client.list(&c.session, &path).await.map_err(err)
}

#[tauri::command]
async fn logout(st: State<'_, Desktop>, conn_id: u64) -> CmdResult<()> {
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
    st: State<'_, Desktop>,
    conn_id: u64,
    path: String,
    folder: Option<String>,
) -> CmdResult<String> {
    let c = conn(&st, conn_id)?;
    let name = Path::new(&path.replace('\\', "/"))
        .file_name()
        .ok_or("That path has no file name.")?
        .to_owned();
    let dir = match folder {
        Some(f) => PathBuf::from(f),
        None => portable::downloads_dir().map_err(err)?,
    };
    let dest = dir.join(name);
    let id = format!("{conn_id}:{path}");
    let dest_text = dest.display().to_string();

    let task_id = id.clone();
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
        let p = match result {
            Ok(n) => Progress { id: task_id, done: n, total: Some(n), finished: true, error: None },
            Err(e) => Progress { id: task_id, done: 0, total: None, finished: true, error: Some(e.to_string()) },
        };
        let _ = app.emit("download-progress", p);
    });
    Ok(dest_text)
}

#[tauri::command]
fn stream_url(st: State<'_, Desktop>, conn_id: u64, path: String) -> CmdResult<String> {
    conn(&st, conn_id)?;
    Ok(st.proxy.url(conn_id, &path))
}

#[tauri::command]
fn downloads_folder() -> CmdResult<String> {
    portable::downloads_dir().map(|p| p.display().to_string()).map_err(err)
}

#[tauri::command]
fn open_folder(path: String) -> CmdResult<()> {
    let p = PathBuf::from(&path);
    if !p.is_dir() {
        return Err("Folder not found.".into());
    }
    std::process::Command::new("explorer").arg(p).spawn().map(|_| ()).map_err(err)
}

/// The see-through backdrop, picked so dragging and resizing stay smooth.
/// Acrylic lags behind the cursor on Windows 10 (1903+) and Windows 11, so:
/// - Windows 11: Mica, the system's own lag-free backdrop.
/// - Windows 10: classic blur-behind, which is smooth there.
fn glass_effect() -> Effect {
    #[cfg(windows)]
    {
        if windows_version::OsVersion::current().build >= 22000 {
            return Effect::Mica;
        }
    }
    Effect::Blur
}

fn main() {
    let data_dir = portable::data_dir().expect("cannot create r3-data next to R3-Drive.exe");
    let conns: Conns = Arc::new(Mutex::new(HashMap::new()));

    tauri::Builder::default()
        .setup(move |app| {
            use tauri::Manager;
            let proxy = tauri::async_runtime::block_on(proxy::start(conns.clone()))?;
            app.manage(Desktop {
                data_dir: data_dir.clone(),
                server: Mutex::new(None),
                conns,
                next_conn: AtomicU64::new(1),
                proxy,
            });
            // Frosted glass: a transparent, frameless window over a Windows
            // backdrop effect (see `glass_effect`). The UI draws its own title bar.
            // WebView2 would otherwise keep its profile in AppData on C:.
            WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
                .title("R3-Drive")
                .inner_size(1100.0, 740.0)
                .min_inner_size(820.0, 560.0)
                .decorations(false)
                .transparent(true)
                .shadow(true)
                .effects(EffectsBuilder::new().effect(glass_effect()).build())
                .data_directory(data_dir.join("webview"))
                .build()?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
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
