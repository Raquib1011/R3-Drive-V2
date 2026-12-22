//! R3-Drive app (Tauri 2), shared by the Windows exe (main.rs) and the
//! Android app (`mobile_entry_point` below). The UI lives in crates/r3-ui;
//! everything that touches the network or the disk happens here, through
//! r3-core.

// Public only so tests/stream_tests.rs can drive it like a video player.
#[doc(hidden)]
pub mod proxy;
#[doc(hidden)]
pub mod transfers;
#[doc(hidden)]
pub mod view;

#[cfg(windows)]
mod pc;
mod watch;

/// The app's own Kotlin helper on Android (gen/android/app/src/main/java/
/// com/raquib/r3drive/R3Plugin.kt): local network permission, handing a
/// stream to a video app, leaving the app. Only the Rust commands below call
/// it; the page has no permission to reach it directly.
#[cfg(target_os = "android")]
mod android {
    use serde::{de::DeserializeOwned, Serialize};
    use tauri::{
        plugin::{mobile::PluginInvokeError, Builder, PluginHandle, TauriPlugin},
        Manager, Wry,
    };

    #[derive(Clone)]
    pub struct Native(PluginHandle<Wry>);

    impl Native {
        pub async fn call<T: DeserializeOwned>(&self, cmd: &str, args: impl Serialize) -> Result<T, String> {
            self.0.run_mobile_plugin_async(cmd, args).await.map_err(|e| match e {
                PluginInvokeError::InvokeRejected(r) => r.message.unwrap_or_else(|| "Android said no.".into()),
                other => other.to_string(),
            })
        }
    }

    pub fn init() -> TauriPlugin<Wry> {
        Builder::new("r3-android")
            .setup(|app, api| {
                app.manage(Native(api.register_android_plugin("com.raquib.r3drive", "R3Plugin")?));
                Ok(())
            })
            .build()
    }
}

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
    auth::AuthError,
    client::{fetch_fingerprint, Client, ClientError},
    discovery::{self, Announcement},
    kdf::KdfParams,
    known::KnownServers,
    activity::{Activity, Doing},
    server::{serve_tls, AppState as ServerState, Entry},
    share::{Share, ShareInfo},
    tls::{format_fingerprint, parse_fingerprint, Fingerprint, TlsIdentity},
};
use serde::{Deserialize, Serialize};
use tauri::{async_runtime::JoinHandle, Emitter, State, WebviewUrl, WebviewWindowBuilder};
use uuid::Uuid;

use transfers::{Transfer, Transfers};
use watch::{Watch, Watched};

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
    /// Names of the shared folders opened, by connection.
    names: Mutex<HashMap<u64, String>>,
    transfers: Transfers,
    watch: Arc<Watch>,
    /// Draws PDFs and the photos the window can't.
    system: view::System,
    settings: Mutex<Settings>,
    #[cfg(windows)]
    awake: Mutex<Option<pc::Awake>>,
}

/// Choices kept between runs (`r3-data/settings.json`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    /// Don't let this PC fall asleep while it shares.
    keep_awake: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self { keep_awake: true }
    }
}

impl Settings {
    fn file(data_dir: &Path) -> PathBuf {
        data_dir.join("settings.json")
    }

    fn load(data_dir: &Path) -> Self {
        std::fs::read(Self::file(data_dir)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }
}

impl Backend {
    /// Files sent by friends land here.
    fn inbox_dir(&self) -> PathBuf {
        self.downloads_dir.join("Received")
    }

    /// Keeps the PC awake exactly while it shares, if that is wanted.
    fn update_awake(&self) {
        #[cfg(windows)]
        {
            let wanted = lock(&self.server).is_some() && lock(&self.settings).keep_awake;
            let mut awake = lock(&self.awake);
            if !wanted {
                awake.take();
            } else if awake.is_none() {
                *awake = pc::Awake::new();
            }
        }
    }
}

struct Running {
    /// Aborting it also closes every open connection (`serve_tls`).
    server: JoinHandle<()>,
    responder: JoinHandle<()>,
    /// The running server's shares and logins, so Apply can change the
    /// folders without disturbing the people using the others.
    state: ServerState,
    fingerprint: Fingerprint,
    status: ServerStatus,
    /// The shares being served (with their password hashes, never the
    /// passwords), so Apply can keep a folder's password.
    shares: Vec<Share>,
    /// Who is using the shares (read by `whos_here`, never sent anywhere).
    activity: Arc<Activity>,
}

impl Running {
    /// Apply while sharing on the same port: swaps the folders in place.
    /// Only people in a folder that was removed, moved or given a new
    /// password are cut off.
    fn apply(&mut self, shares: Vec<Share>) -> ServerStatus {
        self.state.replace_shares(shares.clone());
        self.status = sharing_status(self.status.port, &self.fingerprint, &shares);
        self.shares = shares;
        self.responder.abort();
        self.responder = announce(&self.status);
        self.status.clone()
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.server.abort();
        self.responder.abort();
    }
}

/// Answers "who is sharing?" on the network. The previous answerer may still
/// be closing (they use the same port), so this waits a moment first.
fn announce(status: &ServerStatus) -> JoinHandle<()> {
    let announcement = Announcement {
        port: status.port,
        fingerprint: status.fingerprint.clone(),
        shares: status.shares.iter().map(|s| s.name.clone()).collect(),
    };
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        let _ = discovery::respond(announcement).await;
    })
}

/// What the Share tab shows while sharing: addresses, fingerprint, QR code.
fn sharing_status(port: u16, fp: &Fingerprint, shares: &[Share]) -> ServerStatus {
    let addrs: Vec<SocketAddr> = discovery::lan_ips().into_iter().map(|ip| SocketAddr::new(ip, port)).collect();
    ServerStatus {
        running: true,
        port,
        addresses: addrs.iter().map(|a| a.to_string()).collect(),
        fingerprint: format_fingerprint(fp),
        // Every address (a phone may reach only one of them) + the fingerprint.
        qr: (!addrs.is_empty()).then(|| qr_data_url(&discovery::qr_text(&addrs, fp))).flatten(),
        shares: shares.iter().map(Share::info).collect(),
    }
}

// ---------- about this device ----------

#[derive(Debug, Serialize)]
struct AppInfo {
    /// Phone app: connect only (no sharing yet), no folder picker.
    mobile: bool,
    downloads: String,
    /// Where downloads go, the way the phone's Files app shows it.
    downloads_label: String,
}

#[tauri::command]
fn app_info(st: State<'_, Backend>) -> AppInfo {
    AppInfo {
        mobile: cfg!(mobile),
        downloads: st.downloads_dir.display().to_string(),
        downloads_label: friendly_location(&st.downloads_dir),
    }
}

/// `/storage/emulated/0/Download/R3-Drive` (or the older `/sdcard/...` name
/// for the same place) is the phone's own storage, not a memory card. Show
/// it the way the Files app does: "Internal storage › Download › R3-Drive".
fn friendly_location(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let rest = ["/sdcard/", "/storage/self/primary/"]
        .iter()
        .find_map(|p| text.strip_prefix(p).map(str::to_string))
        .or_else(|| {
            // /storage/emulated/<user>/...
            let after = text.strip_prefix("/storage/emulated/")?;
            let (user, rest) = after.split_once('/')?;
            user.chars().all(|c| c.is_ascii_digit()).then(|| rest.to_string())
        });
    match rest {
        Some(rest) => {
            let parts: Vec<&str> = rest.split('/').filter(|s| !s.is_empty()).collect();
            std::iter::once("Internal storage").chain(parts).collect::<Vec<_>>().join(" › ")
        }
        None => path.display().to_string(),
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
    /// Id and name of each shared folder (the id picks its colour in the UI).
    shares: Vec<ShareInfo>,
}

#[derive(Debug, Deserialize)]
struct ShareInput {
    /// The id the folder had before (from `saved_shares` or `new_share_id`).
    #[serde(default)]
    id: Option<String>,
    name: String,
    folder: String,
    password: String,
    /// People in it can send files to this PC.
    #[serde(default)]
    inbox: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SavedShare {
    /// Kept between runs so a folder keeps its id, and with it its colour on
    /// this PC and on every device that connects. Files from older versions
    /// have none; one is made the first time they are read.
    #[serde(default)]
    id: String,
    name: String,
    folder: String,
    #[serde(default)]
    inbox: bool,
}

/// One id per folder: the saved one if it is a valid id not used twice,
/// otherwise a new random one.
fn share_ids(wanted: &[Option<String>]) -> Vec<Uuid> {
    let mut used = HashSet::new();
    wanted
        .iter()
        .map(|w| {
            let id = w
                .as_deref()
                .and_then(|t| Uuid::parse_str(t.trim()).ok())
                .filter(|id| !id.is_nil() && !used.contains(id))
                .unwrap_or_else(Uuid::new_v4);
            used.insert(id);
            id
        })
        .collect()
}

/// Turns the folders from the Share tab into shares. A typed password is
/// hashed; an empty one keeps the hash of the running share with the same id
/// (Apply while sharing), and is refused if there is none.
/// Files people send go to `inbox`, which must not be in a shared folder:
/// others could then see them.
fn build_shares(inputs: Vec<ShareInput>, ids: Vec<Uuid>, current: &[Share], inbox: &Path) -> Result<Vec<Share>, String> {
    let shares: Vec<Share> = inputs
        .into_iter()
        .zip(ids)
        .map(|(s, id)| {
            let name = s.name.trim().to_string();
            let built = if s.password.is_empty() {
                match current.iter().find(|c| c.id == id) {
                    Some(old) => old.renamed(&name, &s.folder),
                    None => return Err(format!("\"{name}\" needs a password.")),
                }
            } else {
                Share::with_id(id, &name, &s.folder, &s.password, KdfParams::DEFAULT)
            };
            let built = built.map_err(|e| format!("\"{name}\": {e}"))?;
            Ok(built.with_inbox(s.inbox.then(|| inbox.to_path_buf())))
        })
        .collect::<Result<_, String>>()?;
    if shares.iter().any(|s| s.inbox().is_some()) {
        std::fs::create_dir_all(inbox).map_err(|e| format!("Can't make {}: {e}", inbox.display()))?;
        let real = std::fs::canonicalize(inbox).map_err(err)?;
        if let Some(s) = shares.iter().find(|s| real.starts_with(s.root())) {
            return Err(format!(
                "\"{}\" contains the folder where sent files arrive, so everyone in it would see them. \
                 Turn off \"Friends can send files\", or share a different folder.",
                s.name
            ));
        }
    }
    Ok(shares)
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
    let file = shares_file(&st.data_dir);
    let mut saved: Vec<SavedShare> =
        std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let ids = share_ids(&saved.iter().map(|s| Some(s.id.clone())).collect::<Vec<_>>());
    let mut changed = false;
    for (s, id) in saved.iter_mut().zip(ids) {
        if s.id != id.to_string() {
            s.id = id.to_string();
            changed = true;
        }
    }
    if changed {
        let _ = std::fs::write(&file, serde_json::to_vec_pretty(&saved).unwrap_or_default());
    }
    saved
}

/// An id for a folder just added on the Share tab.
#[tauri::command]
fn new_share_id() -> String {
    Uuid::new_v4().to_string()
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

/// A device using one of this PC's shares, for "Who's here".
#[derive(Debug, Serialize, PartialEq)]
struct Visitor {
    ip: String,
    share_id: String,
    share: String,
    doing: Doing,
    idle_secs: u64,
}

/// Who is using this PC's shares right now. A local command for this PC's
/// own window: the list is never sent over the network.
#[tauri::command]
fn whos_here(st: State<'_, Backend>) -> Vec<Visitor> {
    let server = lock(&st.server);
    let Some(run) = server.as_ref() else { return Vec::new() };
    visitors(&run.activity, &run.shares, Instant::now())
}

fn visitors(activity: &Activity, shares: &[Share], now: Instant) -> Vec<Visitor> {
    activity
        .now(now)
        .into_iter()
        .filter_map(|v| {
            let share = shares.iter().find(|s| s.id == v.share_id)?;
            Some(Visitor {
                ip: v.ip.to_string(),
                share_id: v.share_id.to_string(),
                share: share.name.clone(),
                doing: v.doing,
                idle_secs: v.idle_secs,
            })
        })
        .collect()
}

/// Files friends have sent, newest first.
#[tauri::command]
fn received(st: State<'_, Backend>) -> Vec<r3_core::inbox::Received> {
    lock(&st.server).as_ref().map(|r| r.state.inbox().received()).unwrap_or_default()
}

#[tauri::command]
fn inbox_folder(st: State<'_, Backend>) -> String {
    st.inbox_dir().display().to_string()
}

#[tauri::command]
fn settings(st: State<'_, Backend>) -> Settings {
    lock(&st.settings).clone()
}

#[tauri::command]
fn change_settings(st: State<'_, Backend>, settings: Settings) -> CmdResult<()> {
    let json = serde_json::to_vec_pretty(&settings).map_err(err)?;
    *lock(&st.settings) = settings;
    st.update_awake();
    std::fs::write(Settings::file(&st.data_dir), json).map_err(err)
}

#[tauri::command]
fn server_status(st: State<'_, Backend>) -> ServerStatus {
    lock(&st.server).as_ref().map(|r| r.status.clone()).unwrap_or_default()
}

#[tauri::command]
fn stop_server(st: State<'_, Backend>) -> ServerStatus {
    lock(&st.server).take();
    st.update_awake();
    ServerStatus::default()
}

#[tauri::command]
async fn start_server(st: State<'_, Backend>, shares: Vec<ShareInput>, port: u16) -> CmdResult<ServerStatus> {
    // While sharing, a folder sent with no password keeps the one it has.
    let current: Vec<Share> = lock(&st.server).as_ref().map(|r| r.shares.clone()).unwrap_or_default();
    if shares.is_empty() {
        return Err("Add at least one folder to share.".into());
    }
    let mut names: Vec<String> = shares.iter().map(|s| s.name.trim().to_lowercase()).collect();
    names.sort();
    names.dedup();
    if names.len() != shares.len() {
        return Err("Each shared folder needs a different name.".into());
    }

    let ids = share_ids(&shares.iter().map(|s| s.id.clone()).collect::<Vec<_>>());
    let saved: Vec<SavedShare> = shares
        .iter()
        .zip(&ids)
        .map(|(s, id)| SavedShare {
            id: id.to_string(),
            name: s.name.clone(),
            folder: s.folder.clone(),
            inbox: s.inbox,
        })
        .collect();
    // Argon2 is deliberately slow: hash off the async threads. Everything is
    // checked before the old server stops, so a mistake leaves sharing on.
    let inbox = st.inbox_dir();
    let built = tauri::async_runtime::spawn_blocking(move || build_shares(shares, ids, &current, &inbox))
        .await
        .map_err(err)??;
    let _ = std::fs::write(shares_file(&st.data_dir), serde_json::to_vec_pretty(&saved).unwrap_or_default());
    if let Some(run) = lock(&st.server).as_mut().filter(|r| r.status.port == port) {
        return Ok(run.apply(built));
    }
    // Another port (or not sharing yet): start afresh.
    if lock(&st.server).take().is_some() {
        // Let the old listener close first.
        tokio::time::sleep(Duration::from_millis(300)).await;
    }

    let identity = TlsIdentity::load_or_create(&st.data_dir).map_err(err)?;
    let fp = identity.fingerprint();
    let tls = identity.server_config().map_err(err)?;
    let listener = tokio::net::TcpListener::bind(("0.0.0.0", port))
        .await
        .map_err(|e| format!("Could not use port {port}: {e}"))?;
    let port = listener.local_addr().map_err(err)?.port();
    let status = sharing_status(port, &fp, &built);
    let state = ServerState::new(built.clone(), fp);
    let serving = state.clone();
    let server = tauri::async_runtime::spawn(async move {
        let _ = serve_tls(listener, serving, tls).await;
    });
    *lock(&st.server) = Some(Running {
        server,
        responder: announce(&status),
        activity: state.activity(),
        state,
        fingerprint: fp,
        status: status.clone(),
        shares: built,
    });
    st.update_awake();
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

/// This device's own LAN addresses, to help when a PC can't be reached (a
/// phone on a guest network or behind an extender has a different range).
#[tauri::command]
fn my_addresses() -> Vec<String> {
    discovery::lan_ips().into_iter().map(|ip| ip.to_string()).collect()
}

#[tauri::command]
async fn discover(st: State<'_, Backend>) -> CmdResult<Vec<FoundServer>> {
    let found = discovery::discover(Duration::from_millis(1200)).await.map_err(err)?;
    let mut k = known(&st)?;
    // A trusted PC at a new address (routers hand those out). Anyone can
    // answer a search with its fingerprint, so check its certificate there.
    let mut moved = tokio::task::JoinSet::new();
    for f in &found {
        let Some(fp) = parse_fingerprint(&f.fingerprint) else { continue };
        if k.trusts(&fp) && k.get(&f.addr.to_string()) != Some(fp) {
            let addr = f.addr;
            moved.spawn(async move { (addr, fp, fetch_fingerprint(addr).await.is_ok_and(|real| real == fp)) });
        }
    }
    let mut changed = false;
    let _ = tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(done) = moved.join_next().await {
            if let Ok((addr, fp, true)) = done {
                k.insert(&addr.to_string(), &fp);
                changed = true;
            }
        }
    })
    .await;
    if changed {
        let _ = k.save();
    }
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
    let mut k = known(&st)?;
    let prev = k.get(&sa.to_string());
    // The certificate is what was trusted, wherever the PC is now.
    let trusted = k.trusts(&fp);
    if trusted && prev != Some(fp) {
        k.insert(&sa.to_string(), &fp);
        k.save().map_err(err)?;
    }
    Ok(Probe {
        addr: sa.to_string(),
        fingerprint: format_fingerprint(&fp),
        trusted,
        changed: !trusted && prev.is_some(),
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

/// Connects to the PC whose QR code was scanned and returns the address that
/// worked. The QR code (read off the PC's own screen) carries the PC's
/// certificate fingerprint, so a PC that shows exactly that certificate is
/// trusted without the manual check. A different certificate is refused:
/// someone else may be answering on that address.
#[tauri::command]
async fn connect_qr(st: State<'_, Backend>, text: String) -> CmdResult<String> {
    let (addrs, want) = discovery::parse_qr(&text)
        .ok_or("That isn't an R3-Drive code. Scan the QR code shown on the PC's Share page.")?;
    let mut tries = tokio::task::JoinSet::new();
    for a in addrs.clone() {
        tries.spawn(async move { (a, fetch_fingerprint(a).await) });
    }
    let mut wrong_pc = false;
    let mut last_error = None;
    while let Some(done) = tries.join_next().await {
        let Ok((addr, result)) = done else { continue };
        match result {
            Ok(fp) if fp == want => {
                tries.abort_all();
                let mut k = known(&st)?;
                k.insert(&addr.to_string(), &fp);
                k.save().map_err(err)?;
                return Ok(addr.to_string());
            }
            Ok(_) => wrong_pc = true,
            Err(e) => last_error = Some(e.to_string()),
        }
    }
    if wrong_pc {
        return Err("The PC at that address doesn't match its QR code, so R3-Drive didn't connect. \
                    Make sure you scanned the code on the PC you meant, then try again."
            .into());
    }
    let list: Vec<String> = addrs.iter().map(|a| a.to_string()).collect();
    Err(format!("Can't reach {}: {}", list.join(" or "), last_error.unwrap_or_else(|| "no answer".into())))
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
async fn login(
    st: State<'_, Backend>,
    addr: String,
    share_id: String,
    password: String,
    name: Option<String>,
) -> Result<u64, LoginError> {
    let client = trusted_client(&st, &addr).map_err(LoginError::other)?;
    let id = share_id.parse().map_err(LoginError::other)?;
    let session = client.login(id, &password).await.map_err(LoginError::from)?;
    let conn = st.next_conn.fetch_add(1, Ordering::Relaxed);
    lock(&st.conns).insert(conn, Arc::new(Conn { client, session }));
    lock(&st.names).insert(conn, name.unwrap_or_default());
    Ok(conn)
}

/// Why a login failed. A lockout says how long it lasts, so the password
/// screen can count down and keep Open off until then.
#[derive(Debug, Serialize, PartialEq)]
struct LoginError {
    message: String,
    /// Seconds until this device may try again (the sharing PC decides).
    locked_secs: Option<u64>,
}

impl LoginError {
    fn other(e: impl std::fmt::Display) -> Self {
        Self { message: e.to_string(), locked_secs: None }
    }
}

impl From<ClientError> for LoginError {
    fn from(e: ClientError) -> Self {
        match e {
            ClientError::Auth(AuthError::Locked { retry_after }) => Self {
                message: "Too many wrong passwords.".into(),
                // A server can't make the screen wait more than an hour.
                locked_secs: Some(retry_after.as_secs().clamp(1, 3600)),
            },
            ClientError::Auth(AuthError::WrongPassword { attempts_left }) => Self {
                message: match attempts_left {
                    0 => "Wrong password.".to_string(),
                    1 => "Wrong password. 1 more try before a pause.".to_string(),
                    n => format!("Wrong password. {n} more tries before a pause."),
                },
                locked_secs: None,
            },
            other => Self::other(other),
        }
    }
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
    st.proxy.forget(conn_id);
    lock(&st.names).remove(&conn_id);
    let removed = lock(&st.conns).remove(&conn_id);
    // Still saving something: it logs out when that is done.
    if let Some(c) = removed.and_then(|c| Arc::try_unwrap(c).ok()) {
        let _ = c.client.logout(c.session).await;
    }
    Ok(())
}

/// Something to save: a file or a whole folder.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SaveItem {
    path: String,
    is_dir: bool,
}

/// Starts saving files and folders. How it goes arrives as `transfer`
/// events. With no `folder` they go to the downloads folder.
#[tauri::command]
async fn save(st: State<'_, Backend>, conn_id: u64, items: Vec<SaveItem>, folder: Option<String>) -> CmdResult<()> {
    let c = conn(&st, conn_id)?;
    let dir = folder.map(PathBuf::from).unwrap_or_else(|| st.downloads_dir.clone());
    let mut problem = None;
    for i in items {
        // The shared folder itself is saved under its own name.
        let name = i.path.is_empty().then(|| lock(&st.names).get(&conn_id).cloned().unwrap_or_else(|| "Shared folder".into()));
        if let Err(e) = st.transfers.save(c.clone(), &i.path, i.is_dir, name.as_deref(), &dir) {
            problem.get_or_insert(e);
        }
    }
    problem.map_or(Ok(()), Err)
}

#[tauri::command]
fn transfers(st: State<'_, Backend>) -> Vec<Transfer> {
    st.transfers.list()
}

#[tauri::command]
fn stop_transfer(st: State<'_, Backend>, id: u64) {
    st.transfers.stop(id);
}

#[tauri::command]
fn continue_transfer(st: State<'_, Backend>, id: u64) -> CmdResult<()> {
    st.transfers.resume(id)
}

#[tauri::command]
async fn remove_transfer(st: State<'_, Backend>, id: u64) -> CmdResult<()> {
    let transfers = st.transfers.clone();
    // Deleting what is unfinished can take a moment.
    tauri::async_runtime::spawn_blocking(move || transfers.remove(id)).await.map_err(err)
}

/// Asks which files to send, and sends them to the PC's inbox for this
/// folder. Returns how many were chosen.
#[cfg(desktop)]
#[tauri::command]
async fn send_files(st: State<'_, Backend>, conn_id: u64) -> CmdResult<usize> {
    let c = conn(&st, conn_id)?;
    let picked = tauri::async_runtime::spawn_blocking(|| {
        rfd::FileDialog::new().set_title("Choose files to send").pick_files().unwrap_or_default()
    })
    .await
    .map_err(err)?;
    for path in &picked {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let opened = std::fs::File::open(path).and_then(|f| f.metadata().map(|m| (f, m.len())));
        let (file, len) = opened.map_err(|e| format!("Can't read {name}: {e}"))?;
        st.transfers.send(c.clone(), name, file, len);
    }
    Ok(picked.len())
}

#[cfg(target_os = "android")]
#[tauri::command]
async fn send_files(st: State<'_, Backend>, native: State<'_, android::Native>, conn_id: u64) -> CmdResult<usize> {
    use std::os::fd::{FromRawFd, OwnedFd};
    #[derive(Deserialize)]
    struct Picked {
        fd: i32,
        name: String,
    }
    #[derive(Deserialize)]
    struct Reply {
        files: Vec<Picked>,
    }
    let c = conn(&st, conn_id)?;
    let picked: Reply = native.call("pickFiles", serde_json::json!({})).await?;
    // SAFETY: Kotlin detached each descriptor, so it is ours alone to close.
    let files: Vec<(String, std::fs::File)> =
        picked.files.into_iter().map(|p| (p.name, unsafe { OwnedFd::from_raw_fd(p.fd) }.into())).collect();
    let count = files.len();
    for (name, file) in files {
        // Some cloud files are only a stream of unknown length.
        let len = file.metadata().ok().filter(|m| m.is_file()).map(|m| m.len());
        let len = len.ok_or_else(|| format!("{name} isn't stored on this phone. Download it first, then send it."))?;
        st.transfers.send(c.clone(), name, file, len);
    }
    Ok(count)
}

// ---------- looking at files ----------

#[derive(Debug, Serialize)]
struct TextFile {
    text: String,
    /// There is more of it than is shown.
    cut: bool,
}

#[tauri::command]
async fn read_text(st: State<'_, Backend>, conn_id: u64, path: String) -> CmdResult<TextFile> {
    let c = conn(&st, conn_id)?;
    let (bytes, cut) = c.client.read_start(&c.session, &path, view::MAX_TEXT).await.map_err(err)?;
    Ok(TextFile { text: view::decode_text(&bytes), cut })
}

/// A link to a photo, converted first if the window can't show its format.
#[tauri::command]
async fn picture(st: State<'_, Backend>, conn_id: u64, path: String) -> CmdResult<String> {
    let c = conn(&st, conn_id)?;
    if !view::needs_converting(&path) {
        return st.proxy.url(conn_id, &path).map_err(err);
    }
    let jpeg = view::photo(&c, &path, &st.system).await?;
    st.proxy.picture_url(conn_id, jpeg).map_err(err)
}

#[derive(Debug, Serialize)]
struct PdfInfo {
    /// Add `/page/width` for a picture of a page.
    url: String,
    /// Width and height of each page.
    pages: Vec<(f32, f32)>,
}

#[tauri::command]
async fn open_pdf(st: State<'_, Backend>, conn_id: u64, path: String) -> CmdResult<PdfInfo> {
    let c = conn(&st, conn_id)?;
    let pdf = view::open_pdf(&c, &path, &st.system).await?;
    let pages = pdf.pages().to_vec();
    Ok(PdfInfo { url: st.proxy.pdf_url(conn_id, pdf).map_err(err)?, pages })
}

/// Start of the links to small previews of the files in this folder.
#[tauri::command]
fn previews(st: State<'_, Backend>, conn_id: u64) -> CmdResult<String> {
    conn(&st, conn_id)?;
    st.proxy.previews_url(conn_id).map_err(err)
}

// ---------- continue watching ----------

fn is_audio(path: &str) -> bool {
    media_type(path).starts_with("audio/")
}

#[tauri::command]
fn watch_list(st: State<'_, Backend>, conn_id: u64) -> CmdResult<Vec<Watched>> {
    Ok(st.watch.list(&conn(&st, conn_id)?.key()))
}

/// The player in the window got this far (in seconds).
#[tauri::command]
fn watched(st: State<'_, Backend>, conn_id: u64, path: String, pos: f64, dur: f64) -> CmdResult<()> {
    st.watch.note(&conn(&st, conn_id)?.key(), &path, pos, dur, is_audio(&path));
    Ok(())
}

#[tauri::command]
fn forget_watch(st: State<'_, Backend>, conn_id: u64, path: String) -> CmdResult<()> {
    st.watch.forget(&conn(&st, conn_id)?.key(), &path);
    Ok(())
}

#[tauri::command]
fn stream_url(st: State<'_, Backend>, conn_id: u64, path: String) -> CmdResult<String> {
    conn(&st, conn_id)?;
    st.proxy.url(conn_id, &path).map_err(err)
}

/// Media type for a file name, so video apps know what they're getting.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
fn media_type(path: &str) -> &'static str {
    let ext = path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "mp4" | "m4v" => "video/mp4",
        "mkv" => "video/x-matroska",
        "webm" => "video/webm",
        "avi" => "video/x-msvideo",
        "mov" => "video/quicktime",
        "wmv" => "video/x-ms-wmv",
        "flv" => "video/x-flv",
        "ts" | "m2ts" | "mts" => "video/mp2t",
        "3gp" => "video/3gpp",
        "mpg" | "mpeg" => "video/mpeg",
        "ogv" => "video/ogg",
        "mp3" => "audio/mpeg",
        "m4a" | "aac" => "audio/mp4",
        "flac" => "audio/flac",
        "wav" => "audio/wav",
        "ogg" | "opus" => "audio/ogg",
        _ => "video/*",
    }
}

/// A file's name, for a player's title.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
fn file_title(path: &str) -> String {
    path.rsplit(['/', '\\']).find(|s| !s.is_empty()).unwrap_or_default().chars().take(200).collect()
}

/// Something to play, with its subtitle files.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
#[derive(Debug, Deserialize)]
struct PlayItem {
    path: String,
    #[serde(default)]
    subs: Vec<SubFile>,
    /// Go on to the one after it by itself.
    #[serde(default)]
    then_next: bool,
}

#[cfg_attr(not(target_os = "android"), allow(dead_code))]
#[derive(Debug, Deserialize)]
struct SubFile {
    path: String,
    /// "English", or what the file name says.
    label: String,
    /// "en", if the file name says so.
    lang: String,
}

/// More files than anyone plays in one go.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
const MAX_PLAYLIST: usize = 101;

/// Phone: plays files in the app's own player (Media3, with FFmpeg for
/// Dolby and DTS sound), starting with number `index`. Each gets a stream
/// link for that one file.
#[cfg(target_os = "android")]
#[tauri::command]
async fn play_native(
    st: State<'_, Backend>,
    native: State<'_, android::Native>,
    conn_id: u64,
    items: Vec<PlayItem>,
    index: usize,
    music: bool,
) -> CmdResult<()> {
    let key = conn(&st, conn_id)?.key();
    let mut list = Vec::new();
    for i in items.iter().take(MAX_PLAYLIST) {
        let url = st.proxy.url(conn_id, &i.path).map_err(err)?;
        let mut subs = Vec::new();
        for s in i.subs.iter().take(8) {
            let ext = s.path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
            let mime = match ext.as_str() {
                "vtt" => "text/vtt",
                "ass" | "ssa" => "text/x-ssa",
                _ => "application/x-subrip",
            };
            let url = st.proxy.subtitles_url(conn_id, &s.path).map_err(err)?;
            subs.push(serde_json::json!({ "url": url, "mime": mime, "label": s.label, "lang": s.lang }));
        }
        list.push(serde_json::json!({
            "report": st.proxy.report_url(&url),
            "url": url,
            "title": file_title(&i.path),
            "start": (st.watch.position(&key, &i.path) * 1000.0) as u64,
            "subs": subs,
            "next": i.then_next,
        }));
    }
    if index >= list.len() {
        return Err("There is nothing to play.".into());
    }
    let args = serde_json::json!({ "items": list, "index": index, "music": music });
    native.call::<serde_json::Value>("playMedia", args).await.map(|_| ())
}

#[cfg(not(target_os = "android"))]
#[tauri::command]
async fn play_native(conn_id: u64, items: Vec<PlayItem>, index: usize, music: bool) -> CmdResult<()> {
    let _ = (conn_id, items, index, music);
    Err("The built-in player is part of the phone app.".into())
}

/// Is there another player to hand a film to? On the PC: is VLC installed?
#[tauri::command]
fn has_other_player() -> bool {
    #[cfg(windows)]
    return pc::vlc().is_some();
    #[cfg(not(windows))]
    return cfg!(target_os = "android");
}

#[cfg_attr(not(target_os = "android"), allow(dead_code))]
#[derive(Debug, Default, Deserialize)]
struct ScanReply {
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    blocked: bool,
}

/// What the phone's QR scanner came back with.
#[derive(Debug, Default, Serialize)]
struct Scan {
    /// The code's text, when one was read (still to be checked by connect_qr).
    text: Option<String>,
    /// The camera permission is off; only the app's Settings page can turn it on.
    camera_blocked: bool,
}

/// Phone: opens the camera to read a sharing PC's QR code. Nothing is
/// trusted here: the text goes to `connect_qr`, which checks it.
#[cfg(target_os = "android")]
#[tauri::command]
async fn scan_qr(native: State<'_, android::Native>) -> CmdResult<Scan> {
    let r: ScanReply = native.call("scanQr", serde_json::json!({})).await?;
    Ok(Scan { text: r.content.filter(|t| !t.is_empty() && t.len() <= 1024), camera_blocked: r.blocked })
}

#[cfg(not(target_os = "android"))]
#[tauri::command]
async fn scan_qr() -> CmdResult<Scan> {
    Err("Scanning QR codes is part of the phone app.".into())
}

/// Phone: plays a file in another app (VLC etc.), for the odd file the
/// built-in player can't handle.
#[cfg(target_os = "android")]
#[tauri::command]
async fn open_in_app(
    st: State<'_, Backend>,
    native: State<'_, android::Native>,
    conn_id: u64,
    path: String,
) -> CmdResult<()> {
    conn(&st, conn_id)?;
    let url = st.proxy.url(conn_id, &path).map_err(err)?;
    let args = serde_json::json!({ "url": url, "mime": media_type(&path), "title": file_title(&path) });
    native.call::<serde_json::Value>("openMedia", args).await.map(|_| ())
}

/// PC: plays a file in VLC, through a stream link for that one file.
#[cfg(windows)]
#[tauri::command]
async fn open_in_app(st: State<'_, Backend>, conn_id: u64, path: String) -> CmdResult<()> {
    conn(&st, conn_id)?;
    let vlc = pc::vlc().ok_or("VLC isn't installed on this PC.")?;
    let url = st.proxy.url(conn_id, &path).map_err(err)?;
    // The link is made by the proxy (http://127.0.0.1...), never an option.
    std::process::Command::new(vlc).arg(url).spawn().map(|_| ()).map_err(err)
}

#[cfg(not(any(windows, target_os = "android")))]
#[tauri::command]
async fn open_in_app(conn_id: u64, path: String) -> CmdResult<()> {
    let _ = (conn_id, path);
    Err("Use \"Copy stream link\" and paste it into VLC.".into())
}

#[cfg_attr(not(target_os = "android"), allow(dead_code))]
#[derive(Debug, Deserialize)]
struct NetState {
    state: String,
}

/// Phone: whether the app may use the local network ("granted", "prompt" or
/// "denied"). With `ask`, Android shows its permission question first, if
/// it still may. Always "granted" where no such permission exists.
#[cfg(target_os = "android")]
#[tauri::command]
async fn local_network(native: State<'_, android::Native>, ask: bool) -> CmdResult<String> {
    let cmd = if ask { "requestLocalNetwork" } else { "localNetworkState" };
    native.call::<NetState>(cmd, serde_json::json!({})).await.map(|s| s.state)
}

#[cfg(not(target_os = "android"))]
#[tauri::command]
async fn local_network(ask: bool) -> CmdResult<String> {
    let _ = ask;
    Ok("granted".into())
}

/// Phone: the app's page in Settings (to turn on a refused permission).
#[cfg(target_os = "android")]
#[tauri::command]
async fn open_app_settings(native: State<'_, android::Native>) -> CmdResult<()> {
    native.call::<serde_json::Value>("openAppSettings", serde_json::json!({})).await.map(|_| ())
}

#[cfg(not(target_os = "android"))]
#[tauri::command]
async fn open_app_settings() -> CmdResult<()> {
    Ok(())
}

/// Phone: back button on the first screen leaves the app.
#[cfg(target_os = "android")]
#[tauri::command]
async fn leave_app(native: State<'_, android::Native>) -> CmdResult<()> {
    native.call::<serde_json::Value>("moveToBack", serde_json::json!({})).await.map(|_| ())
}

#[cfg(not(target_os = "android"))]
#[tauri::command]
async fn leave_app() -> CmdResult<()> {
    Ok(())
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

/// Phone: while files are being saved or sent, Android keeps the app going
/// with the screen off, and shows how far it is in a notification.
#[cfg(target_os = "android")]
async fn keep_running(native: android::Native, transfers: Transfers, news: Arc<tokio::sync::Notify>) {
    let mut shown = Default::default();
    loop {
        news.notified().await;
        let now = transfers.summary();
        if now != shown {
            let _ = native.call::<serde_json::Value>("showTransfers", &now).await;
            shown = now;
        }
        // Often enough to look alive, seldom enough to cost nothing.
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

// ---------- start ----------

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let conns: Conns = Arc::new(Mutex::new(HashMap::new()));

    let builder = tauri::Builder::default();
    // Phone: the app's own Android helper (QR scanner, player, permissions).
    #[cfg(target_os = "android")]
    let builder = builder.plugin(android::init());

    builder
        .setup(move |app| {
            use tauri::Manager;
            let (data_dir, downloads_dir) = folders(app)?;
            let proxy = tauri::async_runtime::block_on(proxy::start(conns.clone()))?;
            let watch = Arc::new(Watch::load(&data_dir));
            {
                let (watch, conns, app) = (watch.clone(), conns.clone(), app.handle().clone());
                proxy.on_watched(move |conn_id, path, pos, dur| {
                    let key = lock(&conns).get(&conn_id).map(|c| c.key());
                    if let Some(key) = key {
                        watch.note(&key, &path, pos, dur, is_audio(&path));
                        let _ = app.emit("watched", ());
                    }
                });
            }
            let news = Arc::new(tokio::sync::Notify::new());
            let transfers = {
                let (news, app) = (news.clone(), app.handle().clone());
                Transfers::new(conns.clone(), move |t| {
                    let _ = app.emit("transfer", t);
                    news.notify_one();
                })
            };
            #[cfg(target_os = "android")]
            let system = {
                let native = app.state::<android::Native>().inner().clone();
                tauri::async_runtime::spawn(keep_running(native.clone(), transfers.clone(), news));
                view::System::new(native, &data_dir)
            };
            #[cfg(not(target_os = "android"))]
            let system = view::System;
            app.manage(Backend {
                data_dir: data_dir.clone(),
                downloads_dir,
                server: Mutex::new(None),
                conns,
                next_conn: AtomicU64::new(1),
                proxy,
                names: Mutex::new(HashMap::new()),
                transfers,
                watch,
                system,
                settings: Mutex::new(Settings::load(&data_dir)),
                #[cfg(windows)]
                awake: Mutex::new(None),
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
            new_share_id,
            pick_folder,
            server_status,
            whos_here,
            start_server,
            stop_server,
            my_addresses,
            discover,
            probe,
            trust,
            connect_qr,
            list_shares,
            login,
            list_dir,
            logout,
            save,
            transfers,
            stop_transfer,
            continue_transfer,
            remove_transfer,
            send_files,
            read_text,
            picture,
            open_pdf,
            previews,
            watch_list,
            watched,
            forget_watch,
            received,
            inbox_folder,
            settings,
            change_settings,
            stream_url,
            play_native,
            has_other_player,
            scan_qr,
            open_in_app,
            local_network,
            open_app_settings,
            leave_app,
            downloads_folder,
            open_folder,
        ])
        .run(tauri::generate_context!())
        .expect("error while running R3-Drive");
}

/// Tests write next to their own program, on the build drive.
#[cfg(test)]
fn test_dir() -> PathBuf {
    std::env::current_exe().unwrap().parent().unwrap().to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whos_here_names_each_share_and_skips_ones_no_longer_shared() {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR"));
        let fast = KdfParams { m_cost: 64, t_cost: 1, p_cost: 1 };
        let movies = Share::with_id(Uuid::new_v4(), "Movies", folder, "secret one", fast).unwrap();
        let gone = Uuid::new_v4();
        let activity = Activity::default();
        let now = Instant::now();
        let phone: std::net::IpAddr = "192.168.0.42".parse().unwrap();
        activity.record(phone, movies.id, Doing::file("Marvel/Thunderbolts.mkv"), now);
        activity.record(phone, gone, Doing::browsing(""), now);

        let list = visitors(&activity, &[movies.clone()], now + Duration::from_secs(3));
        assert_eq!(
            list,
            vec![Visitor {
                ip: "192.168.0.42".into(),
                share_id: movies.id.to_string(),
                share: "Movies".into(),
                doing: Doing::File { name: "Thunderbolts.mkv".into() },
                idle_secs: 3,
            }]
        );
    }

    /// Apply keeps people logged in to folders that didn't change; Stop
    /// (dropping `Running`) closes everything.
    #[test]
    fn apply_keeps_people_connected_and_stop_does_not() {
        tauri::async_runtime::block_on(async {
            let folder = Path::new(env!("CARGO_MANIFEST_DIR"));
            let fast = KdfParams { m_cost: 64, t_cost: 1, p_cost: 1 };
            let movies = Share::with_params("Movies", folder, "secret one", fast).unwrap();
            let music = Share::with_params("Music", folder, "secret two", fast).unwrap();
            let id = TlsIdentity::generate().unwrap();
            let fp = id.fingerprint();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let state = ServerState::new(vec![movies.clone(), music.clone()], fp);
            let (serving, tls) = (state.clone(), id.server_config().unwrap());
            let mut run = Running {
                server: tauri::async_runtime::spawn(async move {
                    let _ = serve_tls(listener, serving, tls).await;
                }),
                responder: tauri::async_runtime::spawn(async {}),
                activity: state.activity(),
                state,
                fingerprint: fp,
                status: sharing_status(addr.port(), &fp, &[movies.clone(), music.clone()]),
                shares: vec![movies.clone(), music.clone()],
            };
            let client = Client::new(addr, fp);
            let in_movies = client.login(movies.id, "secret one").await.unwrap();
            let in_music = client.login(music.id, "secret two").await.unwrap();

            let status = run.apply(vec![movies.renamed("Films", folder).unwrap()]);
            assert_eq!((status.running, status.port, status.shares.len()), (true, addr.port(), 1));
            assert_eq!(status.shares[0].name, "Films");
            assert!(client.list(&in_movies, "").await.is_ok());
            assert!(client.list(&in_music, "").await.is_err());

            drop(run);
            tokio::time::sleep(Duration::from_millis(200)).await;
            assert!(client.shares().await.is_err());
        });
    }

    #[test]
    fn a_lockout_says_how_long_it_lasts() {
        let locked = LoginError::from(ClientError::Auth(AuthError::Locked { retry_after: Duration::from_secs(299) }));
        assert_eq!(locked.locked_secs, Some(299));
        // A server can't make the screen wait for days.
        let long = LoginError::from(ClientError::Auth(AuthError::Locked { retry_after: Duration::from_secs(1 << 40) }));
        assert_eq!(long.locked_secs, Some(3600));
        let wrong = LoginError::from(ClientError::Auth(AuthError::WrongPassword { attempts_left: 2 }));
        assert_eq!(wrong.locked_secs, None);
        assert!(wrong.message.contains("2 more tries"));
    }

    #[test]
    fn apply_keeps_a_password_only_for_a_folder_already_shared() {
        // Any existing folder will do (nothing is written): this crate's own.
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let fast = KdfParams { m_cost: 64, t_cost: 1, p_cost: 1 };
        let old = Share::with_params("Movies", dir, "correct horse", fast).unwrap();
        let input = |id: &Uuid, name: &str, pw: &str| ShareInput {
            id: Some(id.to_string()),
            name: name.into(),
            folder: dir.display().to_string(),
            password: pw.into(),
            inbox: false,
        };
        // Same id, no password typed: renamed, same password hash.
        let kept = build_shares(vec![input(&old.id, "Films", "")], vec![old.id], &[old.clone()], Path::new("unused")).unwrap();
        assert_eq!(kept[0].id, old.id);
        assert_eq!(kept[0].name, "Films");
        assert_eq!(kept[0].verifier().salt(), old.verifier().salt());
        // A new folder with no password is refused, naming the folder.
        let new_id = Uuid::new_v4();
        let e = build_shares(vec![input(&new_id, "Games", "")], vec![new_id], &[old.clone()], Path::new("unused")).unwrap_err();
        assert!(e.contains("Games") && e.contains("needs a password"));
        // Not sharing: nothing to keep.
        assert!(build_shares(vec![input(&old.id, "Movies", "")], vec![old.id], &[], Path::new("unused")).is_err());
    }

    #[test]
    fn folders_keep_their_ids_but_never_share_one() {
        let a = Uuid::new_v4();
        let ids = share_ids(&[
            Some(a.to_string()),
            Some(a.to_string()),             // used twice: the second gets a new one
            Some("not an id".into()),        // made up
            None,                            // a folder added just now
            Some(Uuid::nil().to_string()),   // all zeros: never used
        ]);
        assert_eq!(ids[0], a);
        assert_eq!(ids.len(), 5);
        let unique: HashSet<_> = ids.iter().collect();
        assert_eq!(unique.len(), 5);
        assert!(ids.iter().all(|id| !id.is_nil()));
    }

    #[test]
    fn players_are_told_just_the_file_name() {
        assert_eq!(file_title("Movies/Big Film.mkv"), "Big Film.mkv");
        assert_eq!(file_title("Big Film.mkv"), "Big Film.mkv");
        assert_eq!(file_title("a\\b.mp4"), "b.mp4");
        assert_eq!(file_title(&"x".repeat(500)).len(), 200);
    }

    #[test]
    fn phone_storage_is_called_internal_storage() {
        let want = "Internal storage › Download › R3-Drive";
        assert_eq!(friendly_location(Path::new("/sdcard/Download/R3-Drive")), want);
        assert_eq!(friendly_location(Path::new("/storage/emulated/0/Download/R3-Drive")), want);
        assert_eq!(friendly_location(Path::new("/storage/self/primary/Download/R3-Drive")), want);
        assert_eq!(friendly_location(Path::new("/data/user/0/app/downloads")), "/data/user/0/app/downloads");
    }

    #[test]
    fn video_apps_get_a_media_type() {
        assert_eq!(media_type("a/Film.MKV"), "video/x-matroska");
        assert_eq!(media_type("song.mp3"), "audio/mpeg");
        assert_eq!(media_type("noext"), "video/*");
    }
}
