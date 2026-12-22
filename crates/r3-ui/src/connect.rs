//! "Connect" on the PC: find PCs on the network, check their fingerprint,
//! log in to a share, browse, download and stream. The PCs and their folders
//! sit in the left rail (`ConnectRail`, drawn by main.rs); the files fill the
//! page (`ConnectPage`). The phone has its own screens in mobile.rs.

use leptos::{ev::KeyboardEvent, html, prelude::*, task::spawn_local};
use wasm_bindgen::JsCast;

use crate::{
    api::{
        self, call, AddrArgs, ConnArgs, ConnPathArgs, Entry, FoundServer, LoginArgs, NoArgs, PathArgs, Probe, SaveItem,
        ShareInfo, TitleArgs, TrustArgs,
    },
    library::{ContinueRow, Library, Thumb},
    player::Player,
    transfers::TransferList,
    util::{
        arrange, clock, folder_class, human, icons, join, logged_out, parent, unreachable, view_as, when, with_hint, Empty,
        Fingerprint, Icon, Kind, PasswordInput, Sort, Trail, LOGGED_OUT, PC_GONE,
    },
    viewer::Viewer,
    Tab,
};

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Mode {
    Empty,
    Shares,
    Browse,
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
    /// Playing, looking, saving and sending (library.rs).
    lib: Library,
    /// This folder takes files from friends.
    inbox: RwSignal<bool>,
    filter: RwSignal<String>,
    sort: RwSignal<Sort>,
    grid: RwSignal<bool>,
    selected: RwSignal<Option<String>>,
    /// The PC is taking more than a moment to answer.
    waiting: RwSignal<bool>,
    trail: StoredValue<Trail>,
    /// Counts what the person asked for. An answer that comes after they
    /// moved on (its number is no longer the latest) is ignored.
    turn: StoredValue<u32>,
}

impl Ctx {
    pub(crate) fn new() -> Self {
        let (conn, error) = (RwSignal::new(None), RwSignal::new(String::new()));
        let ctx = Self {
            lib: Library::new(conn, error, false),
            inbox: RwSignal::new(false),
            found: RwSignal::new(Vec::new()),
            searching: RwSignal::new(false),
            searched: RwSignal::new(false),
            error,
            mode: RwSignal::new(Mode::Empty),
            addr: RwSignal::new(String::new()),
            shares: RwSignal::new(Vec::new()),
            conn,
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
            filter: RwSignal::new(String::new()),
            sort: RwSignal::new(Sort::Name),
            grid: RwSignal::new(true),
            selected: RwSignal::new(None),
            waiting: RwSignal::new(false),
            trail: StoredValue::new(Trail::default()),
            turn: StoredValue::new(0),
        };
        set_interval(move || ctx.now.set(js_sys::Date::now()), std::time::Duration::from_secs(1));
        ctx
    }

    /// Starts something new: answers still on their way no longer count.
    fn next_turn(self) -> u32 {
        self.turn.update_value(|t| *t = t.wrapping_add(1));
        self.waiting.set(false);
        self.turn.get_value()
    }

    fn is_current(self, turn: u32) -> bool {
        self.turn.get_value() == turn
    }

    /// Like `next_turn`, and says "Waiting for the PC…" if it takes a while.
    fn asking(self) -> u32 {
        let turn = self.next_turn();
        set_timeout(
            move || {
                if self.is_current(turn) {
                    self.waiting.set(true);
                }
            },
            std::time::Duration::from_millis(1500),
        );
        turn
    }

    /// The answer to `turn` is here. False if it is no longer wanted.
    fn answered(self, turn: u32) -> bool {
        let wanted = self.is_current(turn);
        if wanted {
            self.next_turn();
        }
        wanted
    }

    /// The open PC doesn't answer any more: back to the start.
    fn lost(self) {
        self.next_turn();
        self.leave();
        self.login_for.set(None);
        self.mode.set(Mode::Empty);
        self.found.update(|f| f.retain(|pc| pc.addr != self.addr.get_untracked()));
        self.addr.set(String::new());
        self.shares.set(Vec::new());
        self.search();
        self.error.set(PC_GONE.into());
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
        let turn = self.asking();
        spawn_local(async move {
            let probed = call::<Probe>("probe", AddrArgs { addr }).await;
            if !self.answered(turn) {
                return;
            }
            match probed {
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
        self.leave();
        let turn = self.asking();
        let listed = call::<Vec<ShareInfo>>("list_shares", AddrArgs { addr: addr.clone() }).await;
        if !self.answered(turn) {
            return;
        }
        match listed {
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
        let turn = self.next_turn();
        spawn_local(async move {
            let addr = self.addr.get_untracked();
            let args = LoginArgs { addr: addr.clone(), share_id: share.id.clone(), password, name: share.name.clone() };
            let result = api::login(args).await;
            if !self.is_current(turn) {
                // The password box was closed meanwhile.
                match result {
                    Ok(conn) => Self::log_out(conn),
                    Err(e) => e.locked_secs.into_iter().for_each(|secs| self.pause(addr.clone(), secs)),
                }
                return;
            }
            match result {
                Ok(conn) => {
                    self.leave();
                    self.conn.set(Some(conn));
                    self.share_id.set(share.id);
                    self.share_name.set(share.name);
                    self.inbox.set(share.inbox);
                    self.login_for.set(None);
                    self.locked.set(None);
                    self.browse(String::new());
                }
                Err(e) => {
                    if let Some(secs) = e.locked_secs {
                        self.pause(addr, secs);
                        self.login_error.set(String::new());
                    } else if unreachable(&e.message) {
                        self.lost();
                    } else {
                        self.login_error.set(e.message);
                    }
                }
            }
            self.login_busy.set(false);
        });
    }

    /// That PC paused this device after wrong passwords.
    fn pause(self, addr: String, secs: u64) {
        self.locked.set(Some((addr, js_sys::Date::now() + secs as f64 * 1000.0)));
    }

    /// Leaves the password box; an answer still on its way is ignored.
    fn close_login(self) {
        self.login_for.set(None);
        if self.login_busy.get_untracked() {
            self.next_turn();
            self.login_busy.set(false);
        }
    }

    /// Tells the PC in the background: a PC that is gone can't hold this up.
    fn log_out(conn: u64) {
        spawn_local(async move {
            let _ = call::<()>("logout", ConnArgs { conn_id: conn }).await;
        });
    }

    /// Leaves the open folder.
    fn leave(self) {
        if let Some(c) = self.conn.get_untracked() {
            self.conn.set(None);
            Self::log_out(c);
        }
        self.trail.update_value(Trail::clear);
    }

    /// "Leave folder": back to the PC's folders, checking quietly that the
    /// PC is still there and which folders it shares now.
    fn close_folder(self) {
        self.leave();
        self.error.set(String::new());
        self.mode.set(Mode::Shares);
        let turn = self.next_turn();
        let addr = self.addr.get_untracked();
        spawn_local(async move {
            let listed = call::<Vec<ShareInfo>>("list_shares", AddrArgs { addr }).await;
            if !self.is_current(turn) {
                return;
            }
            match listed {
                Ok(shares) if shares != self.shares.get_untracked() => self.shares.set(shares),
                Err(e) if unreachable(&e) => self.lost(),
                _ => {}
            }
        });
    }

    /// Opens a folder. One we came through is shown at once, as it was, and
    /// brought up to date when the PC answers.
    fn browse(self, path: String) {
        let Some(conn) = self.conn.get_untracked() else { return };
        self.error.set(String::new());
        let seen = self.trail.with_value(|t| t.get(&path));
        let turn = if seen.is_some() { self.next_turn() } else { self.asking() };
        if let Some(entries) = seen {
            self.show_folder(path.clone(), entries);
        }
        spawn_local(async move {
            let listed = call::<Vec<Entry>>("list_dir", ConnPathArgs { conn_id: conn, path: path.clone() }).await;
            if !self.answered(turn) {
                return;
            }
            match listed {
                Ok(e) => {
                    let shown = self.mode.get_untracked() == Mode::Browse && self.path.with_untracked(|p| *p == path);
                    if !shown {
                        self.show_folder(path, e);
                    } else if self.entries.with_untracked(|now| *now != e) {
                        // Only new contents: the search text and the selected file stay.
                        self.trail.update_value(|t| t.enter(&path, e.clone()));
                        self.entries.set(e);
                    }
                }
                Err(e) if unreachable(&e) => self.lost(),
                // The login ended, or the shared folder itself is gone.
                Err(e) if logged_out(&e) || path.is_empty() => {
                    self.close_folder();
                    self.error.set(LOGGED_OUT.into());
                }
                Err(e) => self.error.set(e),
            }
        });
    }

    fn show_folder(self, path: String, entries: Vec<Entry>) {
        self.trail.update_value(|t| t.enter(&path, entries.clone()));
        // Coming back up, the folder we were in stays selected.
        let came_from = self
            .path
            .get_untracked()
            .strip_prefix(&path)
            .and_then(|rest| rest.trim_start_matches('/').split('/').next().map(String::from));
        self.filter.set(String::new());
        self.lib.clear_marks();
        self.selected.set(came_from.filter(|n| !n.is_empty() && entries.iter().any(|x| &x.name == n)));
        self.path.set(path);
        self.entries.set(entries);
        self.mode.set(Mode::Browse);
    }

    fn up(self) {
        let path = self.path.get_untracked();
        if let Some(above) = parent(&path) {
            self.browse(above.to_string());
        }
    }

    fn full_path(self, name: &str) -> String {
        join(&self.path.get_untracked(), name)
    }

    /// "Save to…": asks for a folder first.
    fn save_to(self, items: Vec<SaveItem>) {
        spawn_local(async move {
            if let Ok(Some(f)) = call::<Option<String>>("pick_folder", TitleArgs { title: "Save to folder".into() }).await {
                self.lib.save(items, Some(f));
            }
        });
    }

    /// What Save works on: everything chosen, or else the selected one.
    fn to_save(self, selected: Option<Entry>) -> Vec<SaveItem> {
        let marked = self.lib.marked_items();
        if marked.is_empty() { selected.map(|e| self.item(&e)).into_iter().collect() } else { marked }
    }

    fn item(self, e: &Entry) -> SaveItem {
        SaveItem { path: self.full_path(&e.name), is_dir: e.is_dir }
    }

    /// Enter or double-click: open a folder, play or show a file, else save it.
    fn activate(self, e: &Entry) {
        if e.is_dir {
            self.browse(self.full_path(&e.name));
        } else {
            let shown = arrange(&self.entries.get_untracked(), &self.filter.get_untracked(), self.sort.get_untracked());
            if !self.lib.open(&self.path.get_untracked(), &shown, &e.name) {
                self.lib.save(vec![self.item(e)], None);
            }
        }
    }

    /// The folder's entries after the filter and sort (folders first).
    fn visible(self) -> Vec<Entry> {
        arrange(&self.entries.get(), &self.filter.get(), self.sort.get())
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

    view! {
        <div class="cx">
            {move || match ctx.mode.get() {
                Mode::Empty => view! { <Start ctx=ctx /> }.into_any(),
                Mode::Shares => view! { <ShareList ctx=ctx /> }.into_any(),
                Mode::Browse => view! { <Browser ctx=ctx /> }.into_any(),
            }}
            <p class="error" role="alert">{move || ctx.error.get()}</p>
            <Show when=move || ctx.waiting.get()>
                <p class="cx-wait" role="status"><span class="m-spinner" aria-hidden="true"></span>"Waiting for the PC…"</p>
            </Show>
            <Show when=move || { ctx.lib.transfers.active() > 0 }>
                <DownloadPill ctx=ctx />
            </Show>
        </div>

        <DownloadsDialog ctx=ctx />
        <TrustDialog ctx=ctx />
        <PasswordDialog ctx=ctx />
        <Player lib=ctx.lib />
        <Viewer lib=ctx.lib />
    }
}

/// The Downloads key in each screen's header, with how many are going on.
#[component]
fn DownloadsKey(ctx: Ctx) -> impl IntoView {
    let count = move || ctx.lib.transfers.active();
    view! {
        <button class="btn dl-key" on:click=move |_| ctx.lib.transfers.shown.set(true)>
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

    // A new folder, or back from a photo or film: the keyboard goes to the files.
    Effect::new(move |_| {
        ctx.path.track();
        if ctx.lib.viewer.with(Option::is_some) || ctx.lib.player.with(Option::is_some) {
            return;
        }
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

    let mark_all = move || {
        ctx.lib.marking.set(true);
        ctx.lib.marked.set(visible.with_untracked(|v| v.iter().map(|e| (ctx.full_path(&e.name), e.is_dir)).collect()));
    };

    let on_key = move |ev: KeyboardEvent| {
        // Something is open over the files: the keys are for that.
        if ctx.lib.viewer.with_untracked(Option::is_some) || ctx.lib.player.with_untracked(Option::is_some) {
            return;
        }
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
            " " => {
                if let Some(e) = selected_entry() {
                    ctx.lib.mark(ctx.full_path(&e.name), e.is_dir);
                }
            }
            "a" | "A" if ev.ctrl_key() => mark_all(),
            "Escape" if ctx.lib.marking.get_untracked() => ctx.lib.clear_marks(),
            "s" | "S" if ev.ctrl_key() => {
                let items = ctx.to_save(selected_entry());
                if !items.is_empty() {
                    if ev.shift_key() {
                        ctx.save_to(items);
                    } else {
                        ctx.lib.save(items, None);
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
                    <Show when=move || ctx.inbox.get()>
                        <button class="btn" title="They land in a folder of their own on that PC" on:click=move |_| ctx.lib.send()>
                            <Icon d=icons::SHARE />"Send files"
                        </button>
                    </Show>
                    <DownloadsKey ctx=ctx />
                    <button class="btn" on:click=move |_| ctx.close_folder()>"Leave folder"</button>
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
                <button class="btn small" class:save=move || ctx.lib.marking.get() aria-pressed=move || ctx.lib.marking.get().to_string()
                    title="Choose several files or folders (Space, Ctrl+A)"
                    on:click=move |_| if ctx.lib.marking.get_untracked() { ctx.lib.clear_marks() } else { ctx.lib.marking.set(true) }>
                    <Icon d=icons::CHECK />"Select"
                </button>
                <label class="sort">
                    <span>"Sort"</span>
                    <select aria-label="Sort by"
                        on:change=move |ev| ctx.sort.set(Sort::from_value(&event_target_value(&ev)))>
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

            <Show when=move || ctx.path.with(String::is_empty) && ctx.filter.with(String::is_empty)>
                <ContinueRow lib=ctx.lib />
            </Show>
            <Show when=move || ctx.lib.marking.get()>
                <div class="mark-bar" role="status">
                    <strong>{move || match ctx.lib.marked.with(|m| m.len()) {
                        0 => "Click what you want to save".to_string(),
                        1 => "1 chosen".to_string(),
                        n => format!("{n} chosen"),
                    }}</strong>
                    <button class="btn small" on:click=move |_| mark_all()>"All"</button>
                    <button class="btn small save" disabled=move || ctx.lib.marked.with(|m| m.is_empty())
                        on:click=move |_| ctx.lib.save(ctx.to_save(None), None)>"Save"</button>
                    <button class="btn small" disabled=move || ctx.lib.marked.with(|m| m.is_empty())
                        on:click=move |_| ctx.save_to(ctx.to_save(None))>"Save to…"</button>
                    <button class="btn small" on:click=move |_| ctx.lib.clear_marks()>"Cancel"</button>
                </div>
            </Show>

            <div class="files" class:grid=move || ctx.grid.get() class:list=move || !ctx.grid.get()
                node_ref=list_ref tabindex="0" role="listbox"
                aria-label="Files. Arrow keys move, Enter opens or plays, Space chooses several, Ctrl+S saves, Backspace goes up."
                aria-multiselectable="true"
                aria-activedescendant=move || ctx.selected.get().map(|n| tile_id(&n))>
                {tiles}
            </div>
            <p class="keys-hint">"Arrow keys move · Enter opens or plays · Space chooses several · Ctrl+S saves · Backspace goes up"</p>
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
    let marked = {
        let (p, dir) = (full.clone(), e.is_dir);
        move || ctx.lib.is_marked(&p, dir)
    };
    let (marked2, sel2, sel3) = (marked.clone(), is_sel.clone(), is_sel.clone());
    let entry = StoredValue::new(e.clone());
    let sel_name = name.clone();
    // What Enter does with it, if it is more than saving.
    let open = if e.is_dir {
        Some("Open")
    } else if kind.playable() {
        Some("Play")
    } else {
        view_as(&e.name).map(|_| "View")
    };
    let open_class = if e.is_dir { "btn small" } else { "btn small primary" };
    view! {
        <div class="ftile" class:sel=sel2 class:marked=marked class:dir=e.is_dir id=tile_id(&name) role="option"
            aria-selected=move || (is_sel() || marked2()).to_string()
            on:click=move |ev| {
                ctx.selected.set(Some(sel_name.clone()));
                if ctx.lib.marking.get_untracked() || ev.ctrl_key() {
                    ctx.lib.mark(entry.with_value(|e| ctx.full_path(&e.name)), e.is_dir);
                }
            }
            on:dblclick=move |_| if !ctx.lib.marking.get_untracked() { entry.with_value(|e| ctx.activate(e)) }>
            <Thumb lib=ctx.lib path=full kind=kind modified=e.modified />
            <span class="fname" title=name.clone()>{name.clone()}</span>
            <span class="fmeta" class:mono=!e.is_dir>{meta}</span>
            <span class="fwhen">{when(e.modified)}</span>
            <Show when=move || sel3() && !ctx.lib.marking.get()>
                <span class="facts" on:dblclick=|ev| ev.stop_propagation()>
                    {open.map(|label| view! {
                        <button class=open_class on:click=move |_| entry.with_value(|e| ctx.activate(e))>{label}</button>
                    })}
                    <button class="btn small save" title="Save to the Downloads folder (Ctrl+S)"
                        on:click=move |_| ctx.lib.save(entry.with_value(|e| vec![ctx.item(e)]), None)>"Save"</button>
                    <button class="icon-btn small" title="Save to a folder… (Ctrl+Shift+S)" aria-label="Save to a folder"
                        on:click=move |_| ctx.save_to(entry.with_value(|e| vec![ctx.item(e)]))>
                        <Icon d=icons::FOLDER />
                    </button>
                </span>
            </Show>
        </div>
    }
}

// ---------- downloads ----------

/// While something is saved or sent: the current one, with a Downloads key.
#[component]
fn DownloadPill(ctx: Ctx) -> impl IntoView {
    let list = ctx.lib.transfers;
    let current = Memo::new(move |_| list.current().map(|r| r.id));
    view! {
        {move || current.get().and_then(|_| list.current()).map(|r| view! {
            <div class="dl-pill" role="status">
                <span class="name">{move || r.now.with(|t| t.name.clone())}</span>
                <div class="bar"><div style:width=move || r.width()></div></div>
                <span class="mono pct">{move || r.short()}</span>
                <Show when=move || { list.active() > 1 }>
                    <span class="more">{move || format!("+{}", list.active().saturating_sub(1))}</span>
                </Show>
                <button class="btn small" on:click=move |_| list.shown.set(true)>"Downloads"</button>
            </div>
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
        <Show when=move || ctx.lib.transfers.shown.get()>
            <div class="overlay" on:keydown=move |ev: KeyboardEvent| if ev.key() == "Escape" { ctx.lib.transfers.shown.set(false) }>
                <div class="dialog wide" role="dialog" aria-modal="true" aria-label="Downloads">
                    <div class="dlg-head">
                        <h2>"Downloads"</h2>
                        <div class="dlg-head-acts">
                            <button class="btn" on:click=open>"Open folder"</button>
                            <button class="icon-btn" aria-label="Close" title="Close" autofocus=true
                                on:click=move |_| ctx.lib.transfers.shown.set(false)>
                                <Icon d=icons::CLOSE />
                            </button>
                        </div>
                    </div>
                    <TransferList list=ctx.lib.transfers />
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
                    on:keydown=move |ev: KeyboardEvent| if ev.key() == "Escape" { ctx.close_login() }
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
                        <button type="button" class="btn" on:click=move |_| ctx.close_login()>"Cancel"</button>
                        <button class="btn primary" disabled=move || ctx.login_busy.get() || locked().is_some()>
                            {move || if ctx.login_busy.get() { "Checking…" } else { "Open" }}
                        </button>
                    </div>
                </form>
            </div>
        </Show>
    }
}
