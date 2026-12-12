//! The phone app (Android). Connect only, one screen at a time, big touch
//! targets:
//!
//!   Home (scan the PC's QR code, or tap a PC found nearby)
//!     → the PC's shared folders → password → files
//!
//! Tapping a file offers Play, Play in a video app (VLC and the like, for
//! MKV and friends) and Download. Android's back button walks back through
//! the same steps and leaves the app from Home.

use std::time::Duration;

use leptos::{html, prelude::*, task::spawn_local};

use crate::{
    api::{
        self, call, AddrArgs, AppInfo, AskArgs, CameraPermission, ConnArgs, ConnPathArgs, DownloadArgs, Entry,
        FoundServer, LoginArgs, NoArgs, Probe, Progress, QrArgs, ScanArgs, Scanned, ShareInfo, TrustArgs,
    },
    connect::{apply_progress, file_icon, is_media, DlState, Download},
    util::{human, icons, Fingerprint, Icon},
};

#[derive(Clone, Copy, PartialEq)]
enum Screen {
    Home,
    Pc,
    Files,
}

#[derive(Clone, PartialEq)]
struct FileRef {
    path: String,
    name: String,
    size: u64,
}

/// Formats the phone's built-in player handles. Everything else (MKV, AVI,
/// ...) goes to a video app first.
fn plays_here(name: &str) -> bool {
    let n = name.to_lowercase();
    [".mp4", ".m4v", ".webm", ".mov", ".mp3", ".m4a", ".aac", ".ogg", ".oga", ".opus", ".wav", ".flac"]
        .iter()
        .any(|e| n.ends_with(e))
}

/// "Can't reach …: timed out" means the phone never got through to the PC.
fn unreachable(msg: &str) -> bool {
    let m = msg.to_lowercase();
    // "not permitted": Android blocking the local network for this app.
    ["timed out", "refused", "unreachable", "no route", "network error", "not permitted", "permission denied"]
        .iter()
        .any(|s| m.contains(s))
}

/// Everything the phone app knows. All signals, so it is `Copy`.
#[derive(Clone, Copy)]
struct M {
    screen: RwSignal<Screen>,
    /// Local network permission: "granted", "prompt", "denied", or "" before the first check.
    net: RwSignal<String>,
    found: RwSignal<Vec<FoundServer>>,
    searching: RwSignal<bool>,
    notice: RwSignal<String>,
    camera_blocked: RwSignal<bool>,
    busy: RwSignal<Option<String>>,
    scanning: RwSignal<bool>,
    addr: RwSignal<String>,
    shares: RwSignal<Vec<ShareInfo>>,
    trust: RwSignal<Option<Probe>>,
    login_for: RwSignal<Option<ShareInfo>>,
    login_error: RwSignal<String>,
    login_busy: RwSignal<bool>,
    conn: RwSignal<Option<u64>>,
    share_name: RwSignal<String>,
    path: RwSignal<String>,
    entries: RwSignal<Vec<Entry>>,
    loading: RwSignal<bool>,
    sheet: RwSignal<Option<FileRef>>,
    player: RwSignal<Option<(FileRef, String)>>,
    downloads: RwSignal<Vec<Download>>,
    show_downloads: RwSignal<bool>,
    saved_in: RwSignal<String>,
    toast: RwSignal<String>,
    toast_seq: RwSignal<u32>,
    /// This phone's own address on the Wi-Fi, for "can't reach" advice.
    me: RwSignal<String>,
}

impl M {
    fn new() -> Self {
        Self {
            screen: RwSignal::new(Screen::Home),
            net: RwSignal::new(String::new()),
            found: RwSignal::new(Vec::new()),
            searching: RwSignal::new(false),
            notice: RwSignal::new(String::new()),
            camera_blocked: RwSignal::new(false),
            busy: RwSignal::new(None),
            scanning: RwSignal::new(false),
            addr: RwSignal::new(String::new()),
            shares: RwSignal::new(Vec::new()),
            trust: RwSignal::new(None),
            login_for: RwSignal::new(None),
            login_error: RwSignal::new(String::new()),
            login_busy: RwSignal::new(false),
            conn: RwSignal::new(None),
            share_name: RwSignal::new(String::new()),
            path: RwSignal::new(String::new()),
            entries: RwSignal::new(Vec::new()),
            loading: RwSignal::new(false),
            sheet: RwSignal::new(None),
            player: RwSignal::new(None),
            downloads: RwSignal::new(Vec::new()),
            show_downloads: RwSignal::new(false),
            saved_in: RwSignal::new(String::new()),
            toast: RwSignal::new(String::new()),
            toast_seq: RwSignal::new(0),
            me: RwSignal::new(String::new()),
        }
    }

    fn go(self, screen: Screen) {
        self.notice.set(String::new());
        self.camera_blocked.set(false);
        self.screen.set(screen);
    }

    fn say(self, text: impl Into<String>) {
        let seq = self.toast_seq.get_untracked() + 1;
        self.toast_seq.set(seq);
        self.toast.set(text.into());
        set_timeout(
            move || {
                if self.toast_seq.get_untracked() == seq {
                    self.toast.set(String::new());
                }
            },
            Duration::from_millis(3200),
        );
    }

    /// Adds advice to "can't reach the PC" errors.
    fn explain(self, msg: String) -> String {
        if !unreachable(&msg) {
            return msg;
        }
        if self.net.get_untracked() != "granted" {
            return format!("{msg}\nR3-Drive isn't allowed to use your Wi-Fi network yet: tap Allow above.");
        }
        let me = self.me.get_untracked();
        let mine = if me.is_empty() {
            String::new()
        } else {
            let start = me.rsplit_once('.').map(|(a, _)| a).unwrap_or(&me);
            format!(" This phone is {me}, so the PC's address should also start with {start}.")
        };
        format!(
            "{msg}\nCheck that this phone is on the same Wi-Fi as the PC (not a guest network) and that the PC \
             is sharing.{mine} Still stuck? On the PC, run Allow-LAN-Access.cmd once."
        )
    }

    // ---------- local network permission (Android 17+) ----------

    async fn net_state(ask: bool) -> String {
        call::<String>("local_network", AskArgs { ask }).await.unwrap_or_else(|_| "granted".into())
    }

    fn apply_net(self, state: String) {
        let was = self.net.get_untracked();
        self.net.set(state.clone());
        if state == "granted" && was != "granted" {
            self.search();
            spawn_local(async move {
                if let Ok(list) = call::<Vec<String>>("my_addresses", NoArgs {}).await {
                    self.me.set(list.into_iter().next().unwrap_or_default());
                }
            });
        }
    }

    fn check_network(self) {
        spawn_local(async move { self.apply_net(Self::net_state(false).await) });
    }

    fn allow_network(self) {
        spawn_local(async move { self.apply_net(Self::net_state(true).await) });
    }

    // ---------- finding a PC ----------

    fn search(self) {
        if self.searching.get_untracked() {
            return;
        }
        self.searching.set(true);
        spawn_local(async move {
            match call::<Vec<FoundServer>>("discover", NoArgs {}).await {
                Ok(f) => self.found.set(f),
                Err(e) => self.notice.set(self.explain(e)),
            }
            self.searching.set(false);
        });
    }

    fn open_pc(self, addr: String) {
        self.notice.set(String::new());
        self.busy.set(Some("Connecting…".into()));
        spawn_local(async move {
            match call::<Probe>("probe", AddrArgs { addr }).await {
                Ok(p) if p.trusted => self.show_pc(p.addr).await,
                Ok(p) => self.trust.set(Some(p)),
                Err(e) => self.notice.set(self.explain(e)),
            }
            self.busy.set(None);
        });
    }

    fn confirm_trust(self) {
        let Some(p) = self.trust.get_untracked() else { return };
        self.trust.set(None);
        self.busy.set(Some("Connecting…".into()));
        spawn_local(async move {
            match call::<()>("trust", TrustArgs { addr: p.addr.clone(), fingerprint: p.fingerprint }).await {
                Ok(()) => self.show_pc(p.addr).await,
                Err(e) => self.notice.set(e),
            }
            self.busy.set(None);
        });
    }

    /// The PC's folders. With only one, its password box opens right away.
    async fn show_pc(self, addr: String) {
        self.leave().await;
        match call::<Vec<ShareInfo>>("list_shares", AddrArgs { addr: addr.clone() }).await {
            Ok(shares) => {
                self.addr.set(addr);
                if let [only] = shares.as_slice() {
                    self.ask_password(only.clone());
                }
                self.shares.set(shares);
                self.go(Screen::Pc);
            }
            Err(e) => self.notice.set(self.explain(e)),
        }
    }

    // ---------- QR code ----------

    fn set_scanning(self, on: bool) {
        self.scanning.set(on);
        api::set_root_class("scanning", on);
    }

    fn scan(self) {
        self.notice.set(String::new());
        self.camera_blocked.set(false);
        spawn_local(async move {
            match call::<CameraPermission>("plugin:barcode-scanner|request_permissions", NoArgs {}).await {
                Ok(p) if p.camera == "granted" => {}
                Ok(_) => {
                    self.notice.set("R3-Drive needs the camera to read the QR code. If Android doesn't ask, allow Camera in Settings.".into());
                    self.camera_blocked.set(true);
                    return;
                }
                Err(e) => {
                    self.notice.set(e);
                    return;
                }
            }
            self.set_scanning(true);
            let result = call::<Scanned>(
                "plugin:barcode-scanner|scan",
                ScanArgs { windowed: true, formats: vec!["QR_CODE"] },
            )
            .await;
            self.set_scanning(false);
            match result {
                Ok(s) => self.connect_qr(s.content),
                Err(e) if e.to_lowercase().contains("cancel") => {}
                Err(e) => self.notice.set(e),
            }
        });
    }

    fn cancel_scan(self) {
        spawn_local(async move {
            let _ = call::<()>("plugin:barcode-scanner|cancel", NoArgs {}).await;
        });
    }

    /// The QR code carries the PC's addresses and certificate fingerprint;
    /// the backend connects only if the PC shows exactly that certificate.
    fn connect_qr(self, text: String) {
        self.busy.set(Some("Connecting…".into()));
        spawn_local(async move {
            match call::<String>("connect_qr", QrArgs { text }).await {
                Ok(addr) => self.show_pc(addr).await,
                Err(e) => self.notice.set(self.explain(e)),
            }
            self.busy.set(None);
        });
    }

    // ---------- opening a folder ----------

    fn ask_password(self, share: ShareInfo) {
        self.login_error.set(String::new());
        self.login_for.set(Some(share));
    }

    fn submit_password(self, password: String) {
        let Some(share) = self.login_for.get_untracked() else { return };
        self.login_busy.set(true);
        self.login_error.set(String::new());
        spawn_local(async move {
            let args = LoginArgs { addr: self.addr.get_untracked(), share_id: share.id.clone(), password };
            match call::<u64>("login", args).await {
                Ok(conn) => {
                    self.conn.set(Some(conn));
                    self.share_name.set(share.name);
                    self.login_for.set(None);
                    self.entries.set(Vec::new());
                    self.browse(String::new());
                }
                Err(e) => self.login_error.set(e),
            }
            self.login_busy.set(false);
        });
    }

    async fn leave(self) {
        if let Some(c) = self.conn.get_untracked() {
            self.conn.set(None);
            let _ = call::<()>("logout", ConnArgs { conn_id: c }).await;
        }
    }

    fn browse(self, path: String) {
        let Some(conn) = self.conn.get_untracked() else { return };
        self.loading.set(true);
        spawn_local(async move {
            match call::<Vec<Entry>>("list_dir", ConnPathArgs { conn_id: conn, path: path.clone() }).await {
                Ok(e) => {
                    self.path.set(path);
                    self.entries.set(e);
                    self.go(Screen::Files);
                }
                Err(e) => {
                    let lower = e.to_lowercase();
                    if lower.contains("not logged in") || lower.contains("session") {
                        self.conn.set(None);
                        self.go(Screen::Pc);
                    }
                    self.notice.set(self.explain(e));
                }
            }
            self.loading.set(false);
        });
    }

    // ---------- files ----------

    fn play_here(self, f: FileRef) {
        let Some(conn) = self.conn.get_untracked() else { return };
        self.sheet.set(None);
        spawn_local(async move {
            match call::<String>("stream_url", ConnPathArgs { conn_id: conn, path: f.path.clone() }).await {
                Ok(url) => self.player.set(Some((f, url))),
                Err(e) => self.notice.set(e),
            }
        });
    }

    fn play_in_app(self, f: FileRef) {
        let Some(conn) = self.conn.get_untracked() else { return };
        self.sheet.set(None);
        spawn_local(async move {
            if let Err(e) = call::<()>("open_in_app", ConnPathArgs { conn_id: conn, path: f.path }).await {
                self.notice.set(e);
            }
        });
    }

    fn download(self, f: FileRef) {
        let Some(conn) = self.conn.get_untracked() else { return };
        self.sheet.set(None);
        spawn_local(async move {
            let args = DownloadArgs { conn_id: conn, path: f.path.clone(), folder: None };
            match call::<String>("download", args).await {
                Ok(dest) => {
                    let id = format!("{conn}:{}", f.path);
                    self.downloads.update(|v| {
                        v.retain(|d| d.id != id);
                        v.insert(0, Download::new(id, f.name.clone(), dest));
                    });
                    self.say(format!("Downloading {}", f.name));
                }
                Err(e) => self.notice.set(e),
            }
        });
    }

    // ---------- back ----------

    /// Android's back button: close whatever is on top, else go one step back.
    fn back(self) {
        if self.scanning.get_untracked() {
            self.cancel_scan();
        } else if self.player.with_untracked(Option::is_some) {
            self.player.set(None);
        } else if self.sheet.with_untracked(Option::is_some) {
            self.sheet.set(None);
        } else if self.login_for.with_untracked(Option::is_some) {
            self.login_for.set(None);
        } else if self.trust.with_untracked(Option::is_some) {
            self.trust.set(None);
        } else if self.show_downloads.get_untracked() {
            self.show_downloads.set(false);
        } else if self.busy.with_untracked(Option::is_some) {
            // wait for the connection attempt to finish
        } else {
            match self.screen.get_untracked() {
                Screen::Files => {
                    let path = self.path.get_untracked();
                    if path.is_empty() {
                        spawn_local(async move {
                            self.leave().await;
                            self.go(Screen::Pc);
                        });
                    } else {
                        self.browse(path.rsplit_once('/').map(|(a, _)| a.to_string()).unwrap_or_default());
                    }
                }
                Screen::Pc => {
                    self.go(Screen::Home);
                    self.search();
                }
                Screen::Home => spawn_local(async move {
                    let _ = call::<()>("leave_app", NoArgs {}).await;
                }),
            }
        }
    }
}

#[component]
pub fn MobileApp() -> impl IntoView {
    let m = M::new();
    api::listen::<Progress>("download-progress", move |p| apply_progress(m.downloads, p));
    api::on_back_button(move || m.back());

    // First start: Android 17 asks whether R3-Drive may use the local
    // network; nothing on the Wi-Fi can be reached until it may.
    spawn_local(async move {
        if let Ok(info) = call::<AppInfo>("app_info", NoArgs {}).await {
            m.saved_in.set(info.downloads_label);
        }
        let mut state = M::net_state(false).await;
        if state == "prompt" {
            state = M::net_state(true).await;
        }
        m.apply_net(state);
    });
    // Back from Settings: see whether the permission was turned on.
    let _ = window_event_listener_untyped("visibilitychange", move |_| {
        if m.net.get_untracked() != "granted" {
            m.check_network();
        }
    });

    view! {
        <div class="app mobile m" class:m-hide=move || m.scanning.get()>
            {move || match m.screen.get() {
                Screen::Home => view! { <Home m=m /> }.into_any(),
                Screen::Pc => view! { <PcScreen m=m /> }.into_any(),
                Screen::Files => view! { <Files m=m /> }.into_any(),
            }}
            <FileSheet m=m />
            <TrustSheet m=m />
            <PasswordSheet m=m />
            <DownloadsPanel m=m />
            <PlayerPanel m=m />
            <Busy m=m />
            <Show when=move || !m.toast.with(String::is_empty)>
                <div class="m-toast" role="status">{move || m.toast.get()}</div>
            </Show>
        </div>
        <Show when=move || m.scanning.get()>
            <ScanView m=m />
        </Show>
    }
}

// ---------- pieces used on several screens ----------

#[component]
fn DownloadsButton(m: M) -> impl IntoView {
    let running = move || m.downloads.with(|v| v.iter().filter(|d| d.state.get() == DlState::Running).count());
    view! {
        <button class="m-icon" aria-label="Downloads" on:click=move |_| m.show_downloads.set(true)>
            <Icon d=icons::DOWNLOAD />
            <Show when=move || { running() > 0 }>
                <span class="m-badge">{running}</span>
            </Show>
        </button>
    }
}

/// Back arrow, title and subtitle, the downloads button on the right.
#[component]
fn TopBar(m: M, #[prop(into)] title: Signal<String>, #[prop(into)] sub: Signal<String>) -> impl IntoView {
    view! {
        <header class="m-bar">
            <button class="m-icon" aria-label="Back" on:click=move |_| m.back()>
                <Icon d=icons::BACK />
            </button>
            <div class="m-bar-text">
                <span class="m-bar-title">{move || title.get()}</span>
                <span class="m-bar-sub">{move || sub.get()}</span>
            </div>
            <DownloadsButton m=m />
        </header>
    }
}

#[component]
fn Notice(m: M) -> impl IntoView {
    view! {
        <Show when=move || !m.notice.with(String::is_empty)>
            <div class="m-notice" role="alert">
                <p>{move || m.notice.get()}</p>
                <Show when=move || m.camera_blocked.get()>
                    <button class="btn small" on:click=move |_| spawn_local(async move {
                        let _ = call::<()>("open_app_settings", NoArgs {}).await;
                    })>"Open settings"</button>
                </Show>
            </div>
        </Show>
    }
}

#[component]
fn Row(
    icon: &'static str,
    #[prop(into)] icon_class: String,
    #[prop(into)] name: String,
    #[prop(into)] sub: String,
    #[prop(optional)] chevron: bool,
    on_tap: impl Fn() + 'static,
) -> impl IntoView {
    view! {
        <button class="m-row" on:click=move |_| on_tap()>
            <span class=format!("m-ic {icon_class}")><Icon d=icon /></span>
            <span class="m-main">
                <span class="m-name">{name}</span>
                {(!sub.is_empty()).then(|| view! { <span class="m-sub">{sub}</span> })}
            </span>
            {chevron.then(|| view! { <span class="m-chev"><Icon d=icons::CHEVRON /></span> })}
        </button>
    }
}

// ---------- Home ----------

#[component]
fn NetCard(m: M) -> impl IntoView {
    move || match m.net.get().as_str() {
        "prompt" => Some(
            view! {
                <div class="m-card">
                    <span class="m-card-ic"><Icon d=icons::WIFI /></span>
                    <div>
                        <strong>"Allow R3-Drive to find PCs"</strong>
                        <p>"Android asks before an app may reach devices on your Wi-Fi. R3-Drive only talks to PCs that are sharing."</p>
                        <button class="btn primary" on:click=move |_| m.allow_network()>"Allow"</button>
                    </div>
                </div>
            }
            .into_any(),
        ),
        "denied" => Some(
            view! {
                <div class="m-card">
                    <span class="m-card-ic"><Icon d=icons::WIFI /></span>
                    <div>
                        <strong>"Turn on Nearby devices"</strong>
                        <p>"R3-Drive can't reach any PC until it may use your Wi-Fi network. In Settings, open Permissions and allow Nearby devices."</p>
                        <button class="btn primary" on:click=move |_| spawn_local(async move {
                            let _ = call::<()>("open_app_settings", NoArgs {}).await;
                        })>"Open settings"</button>
                    </div>
                </div>
            }
            .into_any(),
        ),
        _ => None,
    }
}

#[component]
fn Home(m: M) -> impl IntoView {
    let typing = RwSignal::new(false);
    let manual = RwSignal::new(String::new());

    let pcs = move || {
        let found = m.found.get();
        if found.is_empty() {
            let text = if m.searching.get() {
                "Looking for PCs on this Wi-Fi…"
            } else if m.net.get() != "granted" {
                ""
            } else {
                "No PCs found yet. Check that the PC is sharing and this phone is on the same Wi-Fi, or scan its QR code."
            };
            return (!text.is_empty()).then(|| view! { <p class="m-empty">{text}</p> }).into_any();
        }
        found
            .into_iter()
            .map(|f| {
                let name = if f.shares.is_empty() { format!("PC at {}", f.addr) } else { f.shares.join(", ") };
                let sub = if f.trusted { format!("{}  ·  Trusted", f.addr) } else { f.addr.clone() };
                let addr = f.addr.clone();
                view! { <Row icon=icons::PC icon_class="" name=name sub=sub chevron=true on_tap=move || m.open_pc(addr.clone()) /> }
            })
            .collect_view()
            .into_any()
    };

    view! {
        <header class="m-bar">
            <span class="logo">"R3"</span>
            <div class="m-bar-text"><span class="m-bar-title">"R3-Drive"</span></div>
            <DownloadsButton m=m />
        </header>
        <main class="m-body">
            <NetCard m=m />
            <button class="m-scan" on:click=move |_| m.scan()>
                <Icon d=icons::SCAN />
                <span>
                    <strong>"Scan QR code"</strong>
                    <span>"The code on the sharing PC's screen"</span>
                </span>
            </button>
            <Notice m=m />

            <div class="m-section">
                <h2>"PCs nearby"</h2>
                <button class="m-icon" aria-label="Search again" disabled=move || m.searching.get()
                    on:click=move |_| m.search()>
                    <Icon d=icons::REFRESH />
                </button>
            </div>
            <div class="m-list">{pcs}</div>

            {move || if typing.get() {
                view! {
                    <form class="m-manual" on:submit=move |ev| {
                        ev.prevent_default();
                        let a = manual.get_untracked().trim().to_string();
                        if !a.is_empty() { m.open_pc(a); }
                    }>
                        <input placeholder="PC address, e.g. 192.168.0.181" inputmode="decimal" autocomplete="off"
                            spellcheck="false" enterkeyhint="go" aria-label="PC address"
                            prop:value=move || manual.get()
                            on:input=move |ev| manual.set(event_target_value(&ev)) />
                        <button class="btn primary">"Connect"</button>
                    </form>
                }.into_any()
            } else {
                view! {
                    <button class="text-btn m-type" on:click=move |_| typing.set(true)>"Type the PC's address instead"</button>
                }.into_any()
            }}
        </main>
    }
}

// ---------- the PC's folders ----------

#[component]
fn PcScreen(m: M) -> impl IntoView {
    let list = move || {
        let shares = m.shares.get();
        if shares.is_empty() {
            return view! { <p class="m-empty">"This PC isn't sharing any folders right now."</p> }.into_any();
        }
        shares
            .into_iter()
            .map(|s| {
                let name = s.name.clone();
                view! {
                    <Row icon=icons::FOLDER icon_class="dir" name=name sub="Needs its password" chevron=true
                        on_tap=move || m.ask_password(s.clone()) />
                }
            })
            .collect_view()
            .into_any()
    };
    view! {
        <TopBar m=m title=Signal::derive(move || m.addr.get()) sub="Shared folders" />
        <main class="m-body">
            <Notice m=m />
            <div class="m-list">{list}</div>
            <p class="m-hint">"The PC's owner tells you each folder's password."</p>
        </main>
    }
}

// ---------- files ----------

#[component]
fn Files(m: M) -> impl IntoView {
    let title = Signal::derive(move || {
        let path = m.path.get();
        match path.rsplit('/').next().filter(|s| !s.is_empty()) {
            Some(last) => last.to_string(),
            None => m.share_name.get(),
        }
    });
    let sub = Signal::derive(move || {
        let path = m.path.get();
        if path.is_empty() {
            format!("on {}", m.addr.get())
        } else {
            format!("{} / {}", m.share_name.get(), path)
        }
    });

    let rows = move || {
        let path = m.path.get();
        let entries = m.entries.get();
        if entries.is_empty() {
            let text = if m.loading.get() { "Loading…" } else { "This folder is empty." };
            return view! { <p class="m-empty">{text}</p> }.into_any();
        }
        entries
            .into_iter()
            .map(|e| {
                let full = if path.is_empty() { e.name.clone() } else { format!("{path}/{}", e.name) };
                if e.is_dir {
                    view! {
                        <Row icon=icons::FOLDER icon_class="dir" name=e.name.clone() sub="" chevron=true
                            on_tap=move || m.browse(full.clone()) />
                    }
                    .into_any()
                } else {
                    let (icon, class) = file_icon(&e.name);
                    let f = FileRef { path: full, name: e.name.clone(), size: e.size };
                    view! {
                        <Row icon=icon icon_class=class.replace("ico", "") name=e.name.clone() sub=human(e.size)
                            on_tap=move || m.sheet.set(Some(f.clone())) />
                    }
                    .into_any()
                }
            })
            .collect_view()
            .into_any()
    };

    view! {
        <TopBar m=m title=title sub=sub />
        <main class="m-body" class:m-dim=move || m.loading.get()>
            <Notice m=m />
            <div class="m-list m-files">{rows}</div>
        </main>
    }
}

/// What to do with a tapped file.
#[component]
fn FileSheet(m: M) -> impl IntoView {
    move || {
        m.sheet.get().map(|f| {
            let (icon, class) = file_icon(&f.name);
            let icon_class = format!("m-ic {}", class.replace("ico", ""));
            let media = is_media(&f.name);
            let here_first = plays_here(&f.name);
            let (f1, f2, f3) = (f.clone(), f.clone(), f.clone());
            let play_here = move || {
                let f = f1.clone();
                view! {
                    <button class="m-action" class:primary=here_first on:click=move |_| m.play_here(f.clone())>
                        <Icon d=icons::PLAY />
                        <span>{if here_first { "Play" } else { "Try playing here" }}</span>
                    </button>
                }
            };
            let play_app = move || {
                let f = f2.clone();
                view! {
                    <button class="m-action" class:primary=!here_first on:click=move |_| m.play_in_app(f.clone())>
                        <Icon d=icons::OPEN_APP />
                        <span>"Play in a video app"<small>"VLC or another player on this phone"</small></span>
                    </button>
                }
            };
            view! {
                <div class="overlay m-overlay">
                    <div class="m-scrim" on:click=move |_| m.sheet.set(None)></div>
                    <div class="m-sheet" role="dialog" aria-modal="true">
                        <div class="m-sheet-head">
                            <span class=icon_class><Icon d=icon /></span>
                            <div class="m-main">
                                <span class="m-name">{f.name.clone()}</span>
                                <span class="m-sub">{human(f.size)}</span>
                            </div>
                        </div>
                        {media.then(|| if here_first {
                            view! { {play_here()} {play_app()} }.into_any()
                        } else {
                            view! { {play_app()} {play_here()} }.into_any()
                        })}
                        <button class="m-action" class:primary=!media on:click=move |_| m.download(f3.clone())>
                            <Icon d=icons::DOWNLOAD />
                            <span>"Download"<small>"Save it on this phone"</small></span>
                        </button>
                        <button class="btn m-cancel" on:click=move |_| m.sheet.set(None)>"Cancel"</button>
                    </div>
                </div>
            }
        })
    }
}

// ---------- dialogs ----------

/// First visit to a PC found nearby: check its fingerprint, or scan its QR
/// code (which checks it automatically).
#[component]
fn TrustSheet(m: M) -> impl IntoView {
    let fp = Signal::derive(move || m.trust.with(|t| t.as_ref().map(|p| p.fingerprint.clone()).unwrap_or_default()));
    view! {
        <Show when=move || m.trust.with(Option::is_some)>
            <div class="overlay m-overlay">
                <div class="m-scrim" on:click=move |_| m.trust.set(None)></div>
                <div class="m-sheet" role="dialog" aria-modal="true">
                    <h2>"Is this the right PC?"</h2>
                    <Show when=move || m.trust.with(|t| t.as_ref().is_some_and(|p| p.changed))>
                        <p class="warn">"This PC looks different from last time. Only continue if its owner reinstalled or reset R3-Drive."</p>
                    </Show>
                    <p>"The quickest way to be sure: scan the QR code on the PC's Share page."</p>
                    <button class="btn primary m-wide" on:click=move |_| { m.trust.set(None); m.scan(); }>
                        "Scan QR code"
                    </button>
                    <p class="m-or">"or check that every tile matches the PC's screen"</p>
                    <Fingerprint fp=fp />
                    <div class="dlg-actions">
                        <button class="btn" on:click=move |_| m.trust.set(None)>"Cancel"</button>
                        <button class="btn" on:click=move |_| m.confirm_trust()>"They match"</button>
                    </div>
                </div>
            </div>
        </Show>
    }
}

#[component]
fn PasswordSheet(m: M) -> impl IntoView {
    let password = RwSignal::new(String::new());
    let input: NodeRef<html::Input> = NodeRef::new();
    // Focus the box whenever it opens, and empty it after each try.
    Effect::new(move |_| {
        m.login_error.track();
        if m.login_for.with(Option::is_some) {
            password.set(String::new());
            if let Some(el) = input.get() {
                let _ = el.focus();
            }
        }
    });
    view! {
        <Show when=move || m.login_for.with(Option::is_some)>
            <div class="overlay m-overlay">
                <div class="m-scrim" on:click=move |_| m.login_for.set(None)></div>
                <form class="m-sheet" role="dialog" aria-modal="true" on:submit=move |ev| {
                    ev.prevent_default();
                    m.submit_password(password.get_untracked());
                }>
                    <h2>"Open "{move || m.login_for.with(|s| s.as_ref().map(|s| s.name.clone()).unwrap_or_default())}</h2>
                    <p class="muted">"Type the password the PC's owner told you."</p>
                    <input type="password" autocomplete="off" aria-label="Password" enterkeyhint="go" node_ref=input
                        prop:value=move || password.get()
                        on:input=move |ev| password.set(event_target_value(&ev)) />
                    <p class="error" role="alert">{move || m.login_error.get()}</p>
                    <div class="dlg-actions">
                        <button type="button" class="btn" on:click=move |_| m.login_for.set(None)>"Cancel"</button>
                        <button class="btn primary" disabled=move || m.login_busy.get()>
                            {move || if m.login_busy.get() { "Checking…" } else { "Open" }}
                        </button>
                    </div>
                </form>
            </div>
        </Show>
    }
}

// ---------- full-screen panels ----------

#[component]
fn DownloadsPanel(m: M) -> impl IntoView {
    view! {
        <Show when=move || m.show_downloads.get()>
            <div class="m-panel">
                <header class="m-bar">
                    <button class="m-icon" aria-label="Back" on:click=move |_| m.show_downloads.set(false)>
                        <Icon d=icons::BACK />
                    </button>
                    <div class="m-bar-text"><span class="m-bar-title">"Downloads"</span></div>
                </header>
                <main class="m-body">
                    <p class="m-hint">"Saved to "<strong>{move || m.saved_in.get()}</strong>". Open them from your Files app."</p>
                    <Show when=move || m.downloads.with(Vec::is_empty)>
                        <p class="m-empty">"Files you download appear here."</p>
                    </Show>
                    <div class="m-list">
                        <For each=move || m.downloads.get() key=|d| d.id.clone() children=move |d| {
                            let (done, total, state) = (d.done, d.total, d.state);
                            let pct = move || match (state.get(), total.get()) {
                                (DlState::Done, _) => 100.0,
                                (_, Some(t)) if t > 0 => (done.get() as f64 / t as f64 * 100.0).min(100.0),
                                _ => 0.0,
                            };
                            view! {
                                <div class="m-dl"
                                    class:done=move || state.get() == DlState::Done
                                    class:failed=move || matches!(state.get(), DlState::Failed(_))>
                                    <span class="m-name">{d.name.clone()}</span>
                                    <div class="bar"><div style:width=move || format!("{}%", pct())></div></div>
                                    <span class="m-sub">{move || match state.get() {
                                        DlState::Done => format!("Done, {}", human(done.get())),
                                        DlState::Failed(e) => format!("Failed: {e}"),
                                        DlState::Running => match total.get() {
                                            Some(t) => format!("{:.0}% of {}", pct(), human(t)),
                                            None if done.get() > 0 => human(done.get()),
                                            None => "Starting…".to_string(),
                                        },
                                    }}</span>
                                </div>
                            }
                        } />
                    </div>
                </main>
            </div>
        </Show>
    }
}

#[component]
fn PlayerPanel(m: M) -> impl IntoView {
    move || {
        m.player.get().map(|(f, url)| {
            let name = f.name.clone();
            view! {
                <div class="m-panel m-player">
                    <header class="m-bar">
                        <button class="m-icon" aria-label="Close player" on:click=move |_| m.player.set(None)>
                            <Icon d=icons::BACK />
                        </button>
                        <div class="m-bar-text"><span class="m-bar-title">{name}</span></div>
                    </header>
                    <video controls=true autoplay=true playsinline=true src=url></video>
                    <p class="m-hint">
                        "No picture or sound? "
                        <button class="text-btn" on:click=move |_| {
                            m.player.set(None);
                            m.play_in_app(f.clone());
                        }>"Play it in a video app"</button>
                    </p>
                </div>
            }
        })
    }
}

#[component]
fn Busy(m: M) -> impl IntoView {
    view! {
        <Show when=move || m.busy.with(Option::is_some)>
            <div class="m-busy" role="status">
                <span class="m-spinner"></span>
                <span>{move || m.busy.get().unwrap_or_default()}</span>
            </div>
        </Show>
    }
}

/// Shown over the camera picture while scanning (the page turns see-through).
#[component]
fn ScanView(m: M) -> impl IntoView {
    view! {
        <div class="m-scan-view">
            <p class="m-scan-tip">"Point the camera at the QR code on the sharing PC"</p>
            <div class="m-scan-frame"></div>
            <button class="btn m-scan-cancel" on:click=move |_| m.cancel_scan()>"Cancel"</button>
        </div>
    }
}
