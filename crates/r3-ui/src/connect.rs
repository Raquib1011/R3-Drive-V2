//! "Connect" on the PC: find PCs on the network, check their fingerprint,
//! log in to a share, browse, download and stream. The PCs and their folders
//! sit in the left rail (`ConnectRail`, drawn by main.rs); the files fill the
//! page (`ConnectPage`). The phone has its own screens in mobile.rs.

use leptos::{ev::KeyboardEvent, html, prelude::*, task::spawn_local};
use wasm_bindgen::JsCast;

use crate::{
    api::{
        self, call, AddrArgs, ConnArgs, ConnPathArgs, DownloadArgs, Entry, FoundServer, LoginArgs, NoArgs, PathArgs,
        Probe, Progress, ShareInfo, TitleArgs, TrustArgs,
    },
    util::{
        clock, folder_class, human, icons, time_left, when, with_hint, Empty, Fingerprint, Icon, Kind, KindTile,
        PasswordInput,
    },
    Tab,
};

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Mode {
    Empty,
    Shares,
    Browse,
}

#[derive(Clone, Copy, PartialEq)]
enum Sort {
    Name,
    Size,
    Newest,
}

#[derive(Clone, PartialEq)]
pub(crate) enum DlState {
    Running,
    Done,
    Failed(String),
}

#[derive(Clone)]
pub(crate) struct Download {
    pub id: String,
    pub name: String,
    pub dest: String,
    pub done: RwSignal<u64>,
    pub total: RwSignal<Option<u64>>,
    pub state: RwSignal<DlState>,
    /// Bytes per second, smoothed (0 until there is a measurement).
    pub rate: RwSignal<f64>,
    /// When and at how many bytes the speed was last measured.
    sample: StoredValue<(f64, u64)>,
}

impl Download {
    pub fn new(id: String, name: String, dest: String) -> Self {
        Self {
            id,
            name,
            dest,
            done: RwSignal::new(0),
            total: RwSignal::new(None),
            state: RwSignal::new(DlState::Running),
            rate: RwSignal::new(0.0),
            sample: StoredValue::new((js_sys::Date::now(), 0)),
        }
    }

    /// 0 to 100, or None while the size is unknown.
    pub fn percent(&self) -> Option<f64> {
        if self.state.get() == DlState::Done {
            return Some(100.0);
        }
        match self.total.get() {
            Some(t) if t > 0 => Some((self.done.get() as f64 / t as f64 * 100.0).min(100.0)),
            _ => None,
        }
    }

    /// "3.1 MB/s, 2 min left" while it runs and the numbers are known.
    pub fn speed_text(&self) -> Option<String> {
        let rate = self.rate.get();
        if self.state.get() != DlState::Running || rate < 1.0 {
            return None;
        }
        let speed = format!("{}/s", human(rate as u64));
        Some(match self.total.get() {
            Some(t) if t > self.done.get() => {
                format!("{speed}, {} left", time_left((t - self.done.get()) as f64 / rate))
            }
            _ => speed,
        })
    }
}

/// Applies a `download-progress` event to the matching row.
pub(crate) fn apply_progress(list: RwSignal<Vec<Download>>, p: Progress) {
    list.with_untracked(|v| {
        if let Some(d) = v.iter().find(|d| d.id == p.id) {
            if let Some(err) = p.error {
                d.state.set(DlState::Failed(err));
                return;
            }
            // Speed: measured at most twice a second, smoothed so it doesn't jump.
            let now = js_sys::Date::now();
            let (then, before) = d.sample.get_value();
            let secs = (now - then) / 1000.0;
            if secs >= 0.5 && p.done >= before {
                let instant = (p.done - before) as f64 / secs;
                let old = d.rate.get_untracked();
                d.rate.set(if old == 0.0 { instant } else { old * 0.7 + instant * 0.3 });
                d.sample.set_value((now, p.done));
            }
            d.done.set(p.done);
            d.total.set(p.total);
            if p.finished {
                d.state.set(DlState::Done);
            }
        }
    });
}

/// All of the Connect state. Every field is a signal, so this is `Copy` and
/// the methods below can be called from any event handler.
#[derive(Clone, Copy)]
pub(crate) struct Ctx {
    found: RwSignal<Vec<FoundServer>>,
    searching: RwSignal<bool>,
    searched: RwSignal<bool>,
    error: RwSignal<String>,
    mode: RwSignal<Mode>,
    addr: RwSignal<String>,
    shares: RwSignal<Vec<ShareInfo>>,
    conn: RwSignal<Option<u64>>,
    share_id: RwSignal<String>,
    share_name: RwSignal<String>,
    path: RwSignal<String>,
    entries: RwSignal<Vec<Entry>>,
    trust: RwSignal<Option<Probe>>,
    login_for: RwSignal<Option<ShareInfo>>,
    login_error: RwSignal<String>,
    login_busy: RwSignal<bool>,
    /// The PC that paused this device after wrong passwords, and until when
    /// (milliseconds, the browser's clock).
    locked: RwSignal<Option<(String, f64)>>,
    /// The time, once a second, for countdowns.
    now: RwSignal<f64>,
    player: RwSignal<Option<(String, String)>>,
    downloads: RwSignal<Vec<Download>>,
    show_downloads: RwSignal<bool>,
    filter: RwSignal<String>,
    sort: RwSignal<Sort>,
    grid: RwSignal<bool>,
    selected: RwSignal<Option<String>>,
}

impl Ctx {
    pub(crate) fn new() -> Self {
        let ctx = Self {
            found: RwSignal::new(Vec::new()),
            searching: RwSignal::new(false),
            searched: RwSignal::new(false),
            error: RwSignal::new(String::new()),
            mode: RwSignal::new(Mode::Empty),
            addr: RwSignal::new(String::new()),
            shares: RwSignal::new(Vec::new()),
            conn: RwSignal::new(None),
            share_id: RwSignal::new(String::new()),
            share_name: RwSignal::new(String::new()),
            path: RwSignal::new(String::new()),
            entries: RwSignal::new(Vec::new()),
            trust: RwSignal::new(None),
            login_for: RwSignal::new(None),
            login_error: RwSignal::new(String::new()),
            login_busy: RwSignal::new(false),
            locked: RwSignal::new(None),
            now: RwSignal::new(js_sys::Date::now()),
            player: RwSignal::new(None),
            downloads: RwSignal::new(Vec::new()),
            show_downloads: RwSignal::new(false),
            filter: RwSignal::new(String::new()),
            sort: RwSignal::new(Sort::Name),
            grid: RwSignal::new(true),
            selected: RwSignal::new(None),
        };
        set_interval(move || ctx.now.set(js_sys::Date::now()), std::time::Duration::from_secs(1));
        api::listen::<Progress>("download-progress", move |p| apply_progress(ctx.downloads, p));
        ctx
    }

    fn search(self) {
        self.error.set(String::new());
        self.searching.set(true);
        self.searched.set(true);
        spawn_local(async move {
            match call::<Vec<FoundServer>>("discover", NoArgs {}).await {
                Ok(f) => self.found.set(f),
                Err(e) => self.error.set(e),
            }
            self.searching.set(false);
        });
    }

    /// Checks the server's certificate; asks the user to trust it the first time.
    fn open_server(self, addr: String) {
        self.error.set(String::new());
        spawn_local(async move {
            match call::<Probe>("probe", AddrArgs { addr }).await {
                Ok(p) if p.trusted => self.load_shares(p.addr).await,
                Ok(p) => self.trust.set(Some(p)),
                Err(e) => self.error.set(with_hint(e)),
            }
        });
    }

    fn confirm_trust(self) {
        let Some(p) = self.trust.get_untracked() else { return };
        self.trust.set(None);
        spawn_local(async move {
            match call::<()>("trust", TrustArgs { addr: p.addr.clone(), fingerprint: p.fingerprint }).await {
                Ok(()) => self.load_shares(p.addr).await,
                Err(e) => self.error.set(e),
            }
        });
    }

    async fn load_shares(self, addr: String) {
        self.leave().await;
        match call::<Vec<ShareInfo>>("list_shares", AddrArgs { addr: addr.clone() }).await {
            Ok(s) => {
                self.addr.set(addr);
                self.shares.set(s);
                self.mode.set(Mode::Shares);
                self.search(); // refresh the "Trusted" marks
            }
            Err(e) => self.error.set(with_hint(e)),
        }
    }

    /// Opens a folder of the current PC: straight in if already logged in.
    fn open_share(self, s: ShareInfo) {
        if self.conn.get_untracked().is_some() && self.share_id.get_untracked() == s.id {
            self.browse(String::new());
        } else {
            self.login_error.set(String::new());
            self.login_for.set(Some(s));
        }
    }

    /// Seconds left of a lockout by the current PC, if any.
    fn locked_secs(self) -> Option<u64> {
        let now = self.now.get();
        let addr = self.addr.get();
        self.locked.with(|l| match l {
            Some((a, until)) if *a == addr && *until > now => Some(((until - now) / 1000.0).ceil() as u64),
            _ => None,
        })
    }

    fn submit_password(self, password: String) {
        let Some(share) = self.login_for.get_untracked() else { return };
        self.login_busy.set(true);
        spawn_local(async move {
            let addr = self.addr.get_untracked();
            let args = LoginArgs { addr: addr.clone(), share_id: share.id.clone(), password };
            match api::login(args).await {
                Ok(conn) => {
                    self.leave().await;
                    self.conn.set(Some(conn));
                    self.share_id.set(share.id);
                    self.share_name.set(share.name);
                    self.login_for.set(None);
                    self.locked.set(None);
                    self.browse(String::new());
                }
                Err(e) => {
                    if let Some(secs) = e.locked_secs {
                        self.locked.set(Some((addr, js_sys::Date::now() + secs as f64 * 1000.0)));
                        self.login_error.set(String::new());
                    } else {
                        self.login_error.set(e.message);
                    }
                }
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
        self.error.set(String::new());
        spawn_local(async move {
            match call::<Vec<Entry>>("list_dir", ConnPathArgs { conn_id: conn, path: path.clone() }).await {
                Ok(e) => {
                    // Coming back up, the folder we were in stays selected.
                    let came_from = self.path.get_untracked().strip_prefix(&path).and_then(|rest| {
                        rest.trim_start_matches('/').split('/').next().map(String::from)
                    });
                    self.filter.set(String::new());
                    self.selected.set(came_from.filter(|n| !n.is_empty() && e.iter().any(|x| &x.name == n)));
                    self.path.set(path);
                    self.entries.set(e);
                    self.mode.set(Mode::Browse);
                }
                Err(e) => {
                    if e.to_lowercase().contains("not logged in") || e.to_lowercase().contains("session expired") {
                        self.conn.set(None);
                        self.mode.set(Mode::Shares);
                    }
                    self.error.set(e);
                }
            }
        });
    }

    fn up(self) {
        let path = self.path.get_untracked();
        if !path.is_empty() {
            self.browse(path.rsplit_once('/').map(|(a, _)| a.to_string()).unwrap_or_default());
        }
    }

    fn full_path(self, name: &str) -> String {
        let path = self.path.get_untracked();
        if path.is_empty() {
            name.to_string()
        } else {
            format!("{path}/{name}")
        }
    }

    fn download(self, path: String, name: String, folder: Option<String>) {
        let Some(conn) = self.conn.get_untracked() else { return };
        spawn_local(async move {
            match call::<String>("download", DownloadArgs { conn_id: conn, path: path.clone(), folder }).await {
                Ok(dest) => {
                    // Downloading the same file again saves it under a new
                    // name ("x (1).ext"), so the row starts over with it.
                    let id = format!("{conn}:{path}");
                    self.downloads.update(|v| {
                        v.retain(|d| d.id != id);
                        v.insert(0, Download::new(id, name, dest))
                    });
                }
                Err(e) => self.error.set(e),
            }
        });
    }

    /// "Save to…": asks for a folder first.
    fn save_to(self, path: String, name: String) {
        spawn_local(async move {
            if let Ok(Some(f)) = call::<Option<String>>("pick_folder", TitleArgs { title: "Save to folder".into() }).await {
                self.download(path, name, Some(f));
            }
        });
    }

    fn play(self, path: String, name: String) {
        let Some(conn) = self.conn.get_untracked() else { return };
        spawn_local(async move {
            match call::<String>("stream_url", ConnPathArgs { conn_id: conn, path }).await {
                Ok(url) => self.player.set(Some((name, url))),
                Err(e) => self.error.set(e),
            }
        });
    }

    /// Enter or double-click: open a folder, play media, else save it.
    fn activate(self, e: &Entry) {
        let full = self.full_path(&e.name);
        if e.is_dir {
            self.browse(full);
        } else if Kind::of(&e.name, false).playable() {
            self.play(full, e.name.clone());
        } else {
            self.download(full, e.name.clone(), None);
        }
    }

    /// The folder's entries after the filter and sort (folders first).
    fn visible(self) -> Vec<Entry> {
        let filter = self.filter.get().trim().to_lowercase();
        let mut list: Vec<Entry> = self
            .entries
            .get()
            .into_iter()
            .filter(|e| filter.is_empty() || e.name.to_lowercase().contains(&filter))
            .collect();
        let sort = self.sort.get();
        list.sort_by(|a, b| {
            b.is_dir.cmp(&a.is_dir).then_with(|| match sort {
                Sort::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
                Sort::Size => b.size.cmp(&a.size).then_with(|| a.name.cmp(&b.name)),
                Sort::Newest => b.modified.cmp(&a.modified).then_with(|| a.name.cmp(&b.name)),
            })
        });
        list
    }
}

// ---------- left rail ----------

/// The PCs on this Wi-Fi and, under the open one, its folders. Drawn in the
/// app's left rail while the Connect tab is open.
#[component]
pub fn ConnectRail(ctx: Ctx) -> impl IntoView {
    let typing = RwSignal::new(false);
    let manual = RwSignal::new(String::new());
    let input: NodeRef<html::Input> = NodeRef::new();
    Effect::new(move |_| {
        if typing.get() {
            if let Some(el) = input.get() {
                let _ = el.focus();
            }
        }
    });

    // The PCs found, plus the open one if it was typed in.
    let pcs = move || {
        let mut list: Vec<(String, Option<bool>)> =
            ctx.found.get().into_iter().map(|f| (f.addr, Some(f.trusted))).collect();
        let open = ctx.addr.get();
        if ctx.mode.get() != Mode::Empty && !open.is_empty() && !list.iter().any(|(a, _)| *a == open) {
            list.insert(0, (open, None));
        }
        list
    };

    view! {
        <div class="rail-sec">
            <div class="rail-head">
                <span>"On this Wi-Fi"</span>
                <button class="icon-btn small" title="Search again" aria-label="Search again for PCs"
                    disabled=move || ctx.searching.get() on:click=move |_| ctx.search()>
                    <Icon d=icons::REFRESH />
                </button>
            </div>
            <div class="rail-list">
                {move || {
                    let list = pcs();
                    if list.is_empty() {
                        let text = if ctx.searching.get() { "Looking…" } else { "None found yet" };
                        return view! { <p class="rail-note">{text}</p> }.into_any();
                    }
                    list.into_iter().map(|(addr, trusted)| {
                        let is_open = {
                            let a = addr.clone();
                            move || ctx.mode.get() != Mode::Empty && ctx.addr.get() == a
                        };
                        let a2 = addr.clone();
                        let (open1, open2) = (is_open.clone(), is_open.clone());
                        view! {
                            <button class="rail-pc" class:current=open1 aria-current=move || open2().then_some("true")
                                on:click=move |_| ctx.open_server(a2.clone())>
                                <span class="mono">{addr.clone()}</span>
                                {match trusted {
                                    Some(true) => view! { <span class="tag trusted">"Trusted"</span> }.into_any(),
                                    Some(false) => view! { <span class="tag new">"New"</span> }.into_any(),
                                    None => ().into_any(),
                                }}
                            </button>
                            <Show when=is_open>
                                <div class="rail-shares">
                                    {move || ctx.shares.get().into_iter().map(|s| {
                                        let current = {
                                            let id = s.id.clone();
                                            move || ctx.mode.get() == Mode::Browse && ctx.conn.get().is_some() && ctx.share_id.get() == id
                                        };
                                        let dot = format!("dot {}", folder_class(&s.id));
                                        let name = s.name.clone();
                                        let cur2 = current.clone();
                                        view! {
                                            <button class="rail-share" class:current=current
                                                aria-current=move || cur2().then_some("true")
                                                on:click=move |_| ctx.open_share(s.clone())>
                                                <span class=dot aria-hidden="true"></span>
                                                <span class="name">{name}</span>
                                            </button>
                                        }
                                    }).collect_view()}
                                </div>
                            </Show>
                        }
                    }).collect_view().into_any()
                }}
            </div>
            <Show
                when=move || typing.get()
                fallback=move || view! {
                    <button class="text-btn rail-type" on:click=move |_| typing.set(true)>"Type an address"</button>
                }
            >
                <form class="rail-form" on:submit=move |ev| {
                    ev.prevent_default();
                    let a = manual.get_untracked().trim().to_string();
                    if !a.is_empty() {
                        ctx.open_server(a);
                    }
                }>
                    <input node_ref=input placeholder="192.168.0.181" autocomplete="off" spellcheck="false"
                        aria-label="The other PC's address"
                        prop:value=move || manual.get()
                        on:input=move |ev| manual.set(event_target_value(&ev))
                        on:keydown=move |ev: KeyboardEvent| if ev.key() == "Escape" { typing.set(false) } />
                    <button class="btn primary small">"Go"</button>
                </form>
            </Show>
        </div>
    }
}

// ---------- the page ----------

#[component]
pub fn ConnectPage(tab: RwSignal<Tab>, ctx: Ctx) -> impl IntoView {
    // Search the network the first time this page is opened.
    Effect::new(move |_| {
        if tab.get() == Tab::Connect && !ctx.searched.get_untracked() {
            ctx.search();
        }
    });

    let running = move || ctx.downloads.with(|d| d.iter().filter(|d| d.state.get() == DlState::Running).count());

    view! {
        <div class="cx">
            {move || match ctx.mode.get() {
                Mode::Empty => view! { <Start ctx=ctx /> }.into_any(),
                Mode::Shares => view! { <ShareList ctx=ctx /> }.into_any(),
                Mode::Browse => view! { <Browser ctx=ctx /> }.into_any(),
            }}
            <p class="error" role="alert">{move || ctx.error.get()}</p>
            <Show when=move || { running() > 0 }>
                <DownloadPill ctx=ctx />
            </Show>
        </div>

        <DownloadsDialog ctx=ctx />
        <TrustDialog ctx=ctx />
        <PasswordDialog ctx=ctx />
        <Player ctx=ctx />
    }
}

/// The Downloads key in each screen's header, with how many there are.
#[component]
fn DownloadsKey(ctx: Ctx) -> impl IntoView {
    let count = move || ctx.downloads.with(|d| d.len());
    view! {
        <button class="btn dl-key" on:click=move |_| ctx.show_downloads.set(true)>
            <Icon d=icons::DOWNLOAD />
            "Downloads"
            <Show when=move || { count() > 0 }>
                <span class="count mono">{count}</span>
            </Show>
        </button>
    }
}

/// Before a PC is chosen: what to do, or why nothing shows up.
#[component]
fn Start(ctx: Ctx) -> impl IntoView {
    view! {
        <header class="cx-head">
            <div class="cx-title">
                <h1>"Connect"</h1>
                <p>"Open folders shared by other PCs on this Wi-Fi."</p>
            </div>
            <DownloadsKey ctx=ctx />
        </header>
        {move || {
            if !ctx.found.with(|f| f.is_empty()) {
                view! { <Empty icon=icons::PC text="Choose a PC on the left to see the folders it shares." /> }.into_any()
            } else if ctx.searching.get() || !ctx.searched.get() {
                view! { <Empty icon=icons::SIGNAL text="Looking for PCs on this Wi-Fi…" /> }.into_any()
            } else {
                view! {
                    <div class="help-card">
                        <h2>"No PCs found yet"</h2>
                        <ul>
                            <li>"Both PCs need to be on the same Wi-Fi, and not a guest network."</li>
                            <li>"On the PC that shares, run "<span class="mono">"Allow-LAN-Access.cmd"</span>" once. It's in the R3-Drive folder."</li>
                            <li>"Still nothing? Type the PC's address under the list on the left. It's on that PC's Share screen."</li>
                        </ul>
                        <button class="btn" on:click=move |_| ctx.search()>
                            <Icon d=icons::REFRESH />"Search again"
                        </button>
                    </div>
                }.into_any()
            }
        }}
    }
}

/// The open PC's folders, drawn as folders.
#[component]
fn ShareList(ctx: Ctx) -> impl IntoView {
    view! {
        <header class="cx-head">
            <div class="cx-title">
                <h1 class="mono addr-title">{move || ctx.addr.get()}</h1>
                <p>"Pick a folder. Each one has its own password, told to you by the PC's owner."</p>
            </div>
            <DownloadsKey ctx=ctx />
        </header>
        {move || {
            let shares = ctx.shares.get();
            if shares.is_empty() {
                return view! { <Empty icon=icons::FOLDER text="This PC isn't sharing any folders right now." /> }.into_any();
            }
            view! {
                <div class="shelf">
                    {shares.into_iter().map(|s| {
                        let class = format!("folder pick {}", folder_class(&s.id));
                        let name = s.name.clone();
                        view! {
                            <button class=class on:click=move |_| ctx.open_share(s.clone())>
                                <span class="folder-tab" aria-hidden="true"></span>
                                <span class="folder-body">
                                    <span class="folder-name">{name}</span>
                                    <span class="folder-meta">"Needs its password"</span>
                                </span>
                            </button>
                        }
                    }).collect_view()}
                </div>
            }.into_any()
        }}
    }
}

/// A stable element id for a file tile (for aria-activedescendant).
fn tile_id(name: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in name.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("ft-{h:016x}")
}

/// Was this key pressed while typing in a text box (filter, address)?
fn in_text_box(ev: &KeyboardEvent) -> bool {
    ev.target()
        .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
        .is_some_and(|el| matches!(el.tag_name().as_str(), "INPUT" | "SELECT" | "TEXTAREA"))
}

#[component]
fn Browser(ctx: Ctx) -> impl IntoView {
    let list_ref: NodeRef<html::Div> = NodeRef::new();
    let visible = Memo::new(move |_| ctx.visible());

    // A new folder: put the keyboard on its files.
    Effect::new(move |_| {
        ctx.path.track();
        if let Some(el) = list_ref.get() {
            let _ = el.focus();
        }
    });

    let selected_entry = move || {
        let sel = ctx.selected.get()?;
        visible.with(|v| v.iter().find(|e| e.name == sel).cloned())
    };

    // How many tiles fit in a row (the grid is auto-fill, 168px + 16px gap).
    let columns = move || -> usize {
        if !ctx.grid.get_untracked() {
            return 1;
        }
        list_ref.get_untracked().map(|el| ((el.client_width() as usize + 16) / 184).max(1)).unwrap_or(1)
    };

    let select_at = move |i: usize| {
        let name = visible.with_untracked(|v| v.get(i).map(|e| e.name.clone()));
        if let Some(name) = name {
            if let Some(el) = document().get_element_by_id(&tile_id(&name)) {
                let opts = web_sys::ScrollIntoViewOptions::new();
                opts.set_block(web_sys::ScrollLogicalPosition::Nearest);
                el.scroll_into_view_with_scroll_into_view_options(&opts);
            }
            ctx.selected.set(Some(name));
        }
    };

    let on_key = move |ev: KeyboardEvent| {
        if in_text_box(&ev) {
            return;
        }
        let len = visible.with_untracked(|v| v.len());
        let at = ctx
            .selected
            .get_untracked()
            .and_then(|s| visible.with_untracked(|v| v.iter().position(|e| e.name == s)));
        let key = ev.key();
        let step = |delta: isize| {
            let next = match at {
                None => 0,
                Some(i) => (i as isize + delta).clamp(0, len as isize - 1) as usize,
            };
            select_at(next);
        };
        match key.as_str() {
            "ArrowRight" if len > 0 => step(1),
            "ArrowLeft" if len > 0 => step(-1),
            "ArrowDown" if len > 0 => step(columns() as isize),
            "ArrowUp" if len > 0 => step(-(columns() as isize)),
            "Home" if len > 0 => select_at(0),
            "End" if len > 0 => select_at(len - 1),
            "Enter" => {
                if let Some(e) = selected_entry() {
                    ctx.activate(&e);
                }
            }
            "Backspace" => ctx.up(),
            "s" | "S" if ev.ctrl_key() => {
                if let Some(e) = selected_entry().filter(|e| !e.is_dir) {
                    let full = ctx.full_path(&e.name);
                    if ev.shift_key() {
                        ctx.save_to(full, e.name);
                    } else {
                        ctx.download(full, e.name, None);
                    }
                }
            }
            _ => return,
        }
        ev.prevent_default();
    };

    let crumbs = move || {
        let path = ctx.path.get();
        let parts: Vec<String> = path.split('/').filter(|p| !p.is_empty()).map(String::from).collect();
        let n = parts.len();
        let root_class = if n == 0 { "crumb last" } else { "crumb" };
        let root = view! {
            <button class=root_class on:click=move |_| ctx.browse(String::new())>{ctx.share_name.get()}</button>
        };
        let rest = parts
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let sub = parts[..=i].join("/");
                let class = if i + 1 == n { "crumb last" } else { "crumb" };
                view! {
                    <span class="sep" aria-hidden="true">"›"</span>
                    <button class=class on:click=move |_| ctx.browse(sub.clone())>{p.clone()}</button>
                }
            })
            .collect_view();
        view! { {root} {rest} }
    };

    let tiles = move || {
        let list = visible.get();
        if list.is_empty() {
            let text = if ctx.entries.with(|e| e.is_empty()) { "This folder is empty." } else { "Nothing here matches." };
            return view! { <p class="files-empty">{text}</p> }.into_any();
        }
        list.into_iter()
            .map(|e| view! { <FileTile ctx=ctx e=e /> })
            .collect_view()
            .into_any()
    };

    view! {
        <div class="browse" on:keydown=on_key>
            <header class="cx-head">
                <nav class="crumbs" aria-label="Folder">
                    <Show when=move || !ctx.path.with(|p| p.is_empty())>
                        <button class="icon-btn" title="Up one folder (Backspace)" aria-label="Up one folder"
                            on:click=move |_| ctx.up()>
                            <Icon d=icons::UP />
                        </button>
                    </Show>
                    {crumbs}
                </nav>
                <div class="cx-actions">
                    <DownloadsKey ctx=ctx />
                    <button class="btn" on:click=move |_| spawn_local(async move {
                        ctx.leave().await;
                        ctx.mode.set(Mode::Shares);
                    })>"Leave folder"</button>
                </div>
            </header>

            <div class="toolbar">
                <label class="find">
                    <Icon d=icons::SEARCH />
                    <input placeholder="Find in this folder" aria-label="Find in this folder" spellcheck="false"
                        prop:value=move || ctx.filter.get()
                        on:input=move |ev| ctx.filter.set(event_target_value(&ev))
                        on:keydown=move |ev: KeyboardEvent| {
                            if ev.key() == "Escape" {
                                ctx.filter.set(String::new());
                            } else if ev.key() == "ArrowDown" {
                                ev.prevent_default();
                                if let Some(el) = list_ref.get_untracked() {
                                    let _ = el.focus();
                                }
                            }
                        } />
                </label>
                <label class="sort">
                    <span>"Sort"</span>
                    <select aria-label="Sort by"
                        on:change=move |ev| ctx.sort.set(match event_target_value(&ev).as_str() {
                            "size" => Sort::Size,
                            "newest" => Sort::Newest,
                            _ => Sort::Name,
                        })>
                        <option value="name" selected=move || ctx.sort.get() == Sort::Name>"Name"</option>
                        <option value="size" selected=move || ctx.sort.get() == Sort::Size>"Size"</option>
                        <option value="newest" selected=move || ctx.sort.get() == Sort::Newest>"Newest"</option>
                    </select>
                </label>
                <div class="seg" role="group" aria-label="View">
                    <button class="icon-btn" class:on=move || ctx.grid.get() title="Tiles" aria-label="Tiles"
                        aria-pressed=move || ctx.grid.get().to_string() on:click=move |_| ctx.grid.set(true)>
                        <Icon d=icons::GRID />
                    </button>
                    <button class="icon-btn" class:on=move || !ctx.grid.get() title="List" aria-label="List"
                        aria-pressed=move || (!ctx.grid.get()).to_string() on:click=move |_| ctx.grid.set(false)>
                        <Icon d=icons::LIST />
                    </button>
                </div>
            </div>

            <div class="files" class:grid=move || ctx.grid.get() class:list=move || !ctx.grid.get()
                node_ref=list_ref tabindex="0" role="listbox"
                aria-label="Files. Arrow keys choose, Enter opens or plays, Ctrl+S saves, Backspace goes up."
                aria-activedescendant=move || ctx.selected.get().map(|n| tile_id(&n))>
                {tiles}
            </div>
            <p class="keys-hint">"Arrow keys choose · Enter opens or plays · Ctrl+S saves · Backspace goes up"</p>
        </div>
    }
}

/// One file or folder: a tile in the grid, a row in the list. Selected, it
/// shows what can be done with it.
#[component]
fn FileTile(ctx: Ctx, e: Entry) -> impl IntoView {
    let kind = Kind::of(&e.name, e.is_dir);
    let name = e.name.clone();
    let is_sel = {
        let n = name.clone();
        move || ctx.selected.with(|s| s.as_deref() == Some(n.as_str()))
    };
    let meta = if e.is_dir { "Folder".to_string() } else { human(e.size) };
    let full = ctx.full_path(&e.name);
    let (p1, p2, p3, p4) = (full.clone(), full.clone(), full.clone(), full);
    let (n1, n2, n3) = (name.clone(), name.clone(), name.clone());
    let entry = e.clone();
    let sel_name = name.clone();
    view! {
        <div class="ftile" class:sel=is_sel.clone() class:dir=e.is_dir id=tile_id(&name) role="option"
            aria-selected=move || is_sel().to_string()
            on:click=move |_| ctx.selected.set(Some(sel_name.clone()))
            on:dblclick=move |_| ctx.activate(&entry)>
            <KindTile kind=kind />
            <span class="fname" title=name.clone()>{name.clone()}</span>
            <span class="fmeta" class:mono=!e.is_dir>{meta}</span>
            <span class="fwhen">{when(e.modified)}</span>
            <Show when=is_sel.clone()>
                <span class="facts" on:dblclick=|ev| ev.stop_propagation()>
                    {if e.is_dir {
                        let p = p4.clone();
                        view! { <button class="btn small save" on:click=move |_| ctx.browse(p.clone())>"Open"</button> }.into_any()
                    } else {
                        let (p1, p2, p3) = (p1.clone(), p2.clone(), p3.clone());
                        let (n1, n2, n3) = (n1.clone(), n2.clone(), n3.clone());
                        view! {
                            {kind.playable().then(|| view! {
                                <button class="btn small primary" on:click=move |_| ctx.play(p1.clone(), n1.clone())>"Play"</button>
                            })}
                            <button class="btn small save" title="Save to the Downloads folder (Ctrl+S)"
                                on:click=move |_| ctx.download(p2.clone(), n2.clone(), None)>"Save"</button>
                            <button class="icon-btn small" title="Save to a folder… (Ctrl+Shift+S)" aria-label="Save to a folder"
                                on:click=move |_| ctx.save_to(p3.clone(), n3.clone())>
                                <Icon d=icons::FOLDER />
                            </button>
                        }.into_any()
                    }}
                </span>
            </Show>
        </div>
    }
}

// ---------- downloads ----------

/// While something downloads: the newest one, with a Downloads key.
#[component]
fn DownloadPill(ctx: Ctx) -> impl IntoView {
    let current = move || ctx.downloads.with(|d| d.iter().find(|d| d.state.get() == DlState::Running).cloned());
    view! {
        {move || current().map(|d| {
            let (d1, d2) = (d.clone(), d.clone());
            let others = move || ctx.downloads.with(|v| v.iter().filter(|x| x.state.get() == DlState::Running).count()) - 1;
            view! {
                <div class="dl-pill" role="status">
                    <span class="name" title=d.dest.clone()>{d.name.clone()}</span>
                    <div class="bar"><div style:width=move || format!("{}%", d1.percent().unwrap_or(0.0))></div></div>
                    <span class="mono pct">
                        {move || {
                            let pct = d2.percent().map(|p| format!("{p:.0}%")).unwrap_or_else(|| human(d2.done.get()));
                            let left = match (d2.total.get(), d2.rate.get()) {
                                (Some(t), r) if r >= 1.0 && t > d2.done.get() => format!(", {}", time_left((t - d2.done.get()) as f64 / r)),
                                _ => String::new(),
                            };
                            format!("{pct}{left}")
                        }}
                    </span>
                    <Show when=move || { others() > 0 }>
                        <span class="more">{move || format!("+{}", others())}</span>
                    </Show>
                    <button class="btn small" on:click=move |_| ctx.show_downloads.set(true)>"Downloads"</button>
                </div>
            }
        })}
    }
}

#[component]
fn DownloadsDialog(ctx: Ctx) -> impl IntoView {
    let open = move |_| {
        spawn_local(async move {
            if let Ok(path) = call::<String>("downloads_folder", NoArgs {}).await {
                if let Err(e) = call::<()>("open_folder", PathArgs { path }).await {
                    ctx.error.set(e);
                }
            }
        });
    };
    view! {
        <Show when=move || ctx.show_downloads.get()>
            <div class="overlay" on:keydown=move |ev: KeyboardEvent| if ev.key() == "Escape" { ctx.show_downloads.set(false) }>
                <div class="dialog wide" role="dialog" aria-modal="true" aria-label="Downloads">
                    <div class="dlg-head">
                        <h2>"Downloads"</h2>
                        <div class="dlg-head-acts">
                            <button class="btn" on:click=open>"Open folder"</button>
                            <button class="icon-btn" aria-label="Close" title="Close" autofocus=true
                                on:click=move |_| ctx.show_downloads.set(false)>
                                <Icon d=icons::CLOSE />
                            </button>
                        </div>
                    </div>
                    <div class="dl-list">
                        <Show when=move || ctx.downloads.with(|d| d.is_empty())>
                            <p class="muted">"Files you save appear here."</p>
                        </Show>
                        <For each=move || ctx.downloads.get() key=|d| d.id.clone() children=move |d| {
                            let (d1, d2, d3, d4) = (d.clone(), d.clone(), d.clone(), d.clone());
                            view! {
                                <div class="dl"
                                    class:done=move || d1.state.get() == DlState::Done
                                    class:failed=move || matches!(d1.state.get(), DlState::Failed(_))>
                                    <div class="name" title=d.dest.clone()>{d.name.clone()}</div>
                                    <div class="bar"><div style:width=move || format!("{}%", d2.percent().unwrap_or(0.0))></div></div>
                                    <div class="state" title=move || match d4.state.get() { DlState::Failed(e) => e, _ => String::new() }>
                                        {move || match d3.state.get() {
                                            DlState::Done => format!("Done, {}", human(d3.done.get())),
                                            DlState::Failed(_) => "Failed".to_string(),
                                            DlState::Running => {
                                                let amount = match (d3.percent(), d3.total.get()) {
                                                    (Some(p), Some(t)) => format!("{p:.0}% of {}", human(t)),
                                                    _ if d3.done.get() > 0 => human(d3.done.get()),
                                                    _ => "Starting…".to_string(),
                                                };
                                                match d3.speed_text() {
                                                    Some(s) => format!("{amount}, {s}"),
                                                    None => amount,
                                                }
                                            }
                                        }}
                                    </div>
                                </div>
                            }
                        } />
                    </div>
                </div>
            </div>
        </Show>
    }
}

// ---------- dialogs ----------

#[component]
fn TrustDialog(ctx: Ctx) -> impl IntoView {
    let fp = Signal::derive(move || ctx.trust.with(|t| t.as_ref().map(|p| p.fingerprint.clone()).unwrap_or_default()));
    view! {
        <Show when=move || ctx.trust.with(|t| t.is_some())>
            <div class="overlay">
                <div class="dialog" role="dialog" aria-modal="true" aria-labelledby="trust-title">
                    <h2 id="trust-title">"Is this the right PC?"</h2>
                    <Show when=move || ctx.trust.with(|t| t.as_ref().is_some_and(|p| p.changed))>
                        <p class="warn">"This address had a different fingerprint before. Only continue if the owner reinstalled R3-Drive or reset it."</p>
                    </Show>
                    <p class="muted">"Fingerprint of "<span class="mono">{move || ctx.trust.with(|t| t.as_ref().map(|p| p.addr.clone()).unwrap_or_default())}</span></p>
                    <Fingerprint fp=fp />
                    <p>"Compare it with the grid on the sharing PC's Share screen. Trust it only if every tile matches."</p>
                    <div class="dlg-actions">
                        <button class="btn" on:click=move |_| ctx.trust.set(None)>"Cancel"</button>
                        <button class="btn primary" on:click=move |_| ctx.confirm_trust()>"It matches, trust it"</button>
                    </div>
                </div>
            </div>
        </Show>
    }
}

#[component]
fn PasswordDialog(ctx: Ctx) -> impl IntoView {
    let password = RwSignal::new(String::new());
    let input: NodeRef<html::Input> = NodeRef::new();
    // Focus the box whenever the dialog opens, and empty it after each try.
    Effect::new(move |_| {
        ctx.login_error.track();
        ctx.locked.track();
        if ctx.login_for.with(|s| s.is_some()) {
            password.set(String::new());
            if let Some(el) = input.get() {
                let _ = el.focus();
            }
        }
    });
    let locked = move || ctx.locked_secs();
    view! {
        <Show when=move || ctx.login_for.with(|s| s.is_some())>
            <div class="overlay">
                <form class="dialog" role="dialog" aria-modal="true" aria-labelledby="pw-title"
                    on:keydown=move |ev: KeyboardEvent| if ev.key() == "Escape" { ctx.login_for.set(None) }
                    on:submit=move |ev| {
                        ev.prevent_default();
                        if locked().is_some() || password.with_untracked(|p| p.is_empty()) {
                            return;
                        }
                        ctx.login_error.set(String::new());
                        // Hand it over and forget it here.
                        let typed = password.get_untracked();
                        password.set(String::new());
                        ctx.submit_password(typed);
                    }>
                    <div class="dlg-title">
                        {move || ctx.login_for.with(|s| s.as_ref().map(|s| {
                            let class = format!("tile share {}", folder_class(&s.id));
                            view! { <span class=class aria-hidden="true"><Icon d=icons::FOLDER /></span> }
                        }))}
                        <h2 id="pw-title">"Open "{move || ctx.login_for.with(|s| s.as_ref().map(|s| s.name.clone()).unwrap_or_default())}</h2>
                    </div>
                    <p class="muted">"Enter the password the owner told you."</p>
                    <PasswordInput value=password placeholder="Password" label="Password" node_ref=input />
                    {move || match locked() {
                        Some(secs) => view! {
                            <p class="warn" role="alert">"Too many wrong passwords. Try again in "<span class="mono">{clock(secs)}</span></p>
                        }.into_any(),
                        None => view! { <p class="error" role="alert">{move || ctx.login_error.get()}</p> }.into_any(),
                    }}
                    <div class="dlg-actions">
                        <button type="button" class="btn" on:click=move |_| ctx.login_for.set(None)>"Cancel"</button>
                        <button class="btn primary" disabled=move || ctx.login_busy.get() || locked().is_some()>
                            {move || if ctx.login_busy.get() { "Checking…" } else { "Open" }}
                        </button>
                    </div>
                </form>
            </div>
        </Show>
    }
}

#[component]
fn Player(ctx: Ctx) -> impl IntoView {
    let copy_label = RwSignal::new("Copy stream link");
    let copy = move |_| {
        let Some((_, url)) = ctx.player.get_untracked() else { return };
        spawn_local(async move {
            let ok = match web_sys::window() {
                Some(w) => wasm_bindgen_futures::JsFuture::from(w.navigator().clipboard().write_text(&url)).await.is_ok(),
                None => false,
            };
            copy_label.set(if ok { "Copied" } else { "Couldn't copy" });
        });
    };
    let close = move || {
        copy_label.set("Copy stream link");
        ctx.player.set(None);
    };
    view! {
        <Show when=move || ctx.player.with(|p| p.is_some())>
            <div class="overlay" on:keydown=move |ev: KeyboardEvent| if ev.key() == "Escape" { close() }>
                <div class="dialog wide" role="dialog" aria-modal="true" aria-labelledby="player-title">
                    <div class="dlg-head">
                        <h2 id="player-title">{move || ctx.player.with(|p| p.as_ref().map(|p| p.0.clone()).unwrap_or_default())}</h2>
                        <button class="icon-btn" title="Close" aria-label="Close player" on:click=move |_| close()>
                            <Icon d=icons::CLOSE />
                        </button>
                    </div>
                    <video controls=true autoplay=true src=move || ctx.player.with(|p| p.as_ref().map(|p| p.1.clone()).unwrap_or_default())></video>
                    <p class="player-hint">
                        "Won't play? Some formats like MKV need VLC. "
                        <button class="text-btn" on:click=copy>{move || copy_label.get()}</button>
                        " and open it in VLC with Media › Open Network Stream."
                    </p>
                </div>
            </div>
        </Show>
    }
}
