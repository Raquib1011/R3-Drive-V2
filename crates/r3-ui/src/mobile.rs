//! The phone app (Android). Connect only, one screen at a time, big touch
//! targets:
//!
//!   Home (scan the PC's QR code, or tap a PC found nearby)
//!     → the PC's shared folders → password → files
//!
//! Tapping a file selects it and raises a bar with Play (the app's own
//! player, which also handles MKV with Dolby or DTS sound) or View, Save and
//! Open in another app. Holding one chooses several, folders too. Scanning and playing happen in native Android screens
//! (src/lib.rs → R3Plugin.kt). Android's back button walks back through the
//! same steps and leaves the app from Home.

use std::{collections::HashMap, time::Duration};

use leptos::{html, prelude::*, task::spawn_local};

use crate::{
    api::{
        self, call, AddrArgs, AppInfo, AskArgs, ConnArgs, ConnPathArgs, Entry, FoundServer, LoginArgs, NoArgs, Probe,
        QrArgs, SaveItem, Scan, ShareInfo, TrustArgs,
    },
    library::{ContinueRow, Library, LongPress, Thumb},
    transfers::TransferList,
    util::{
        arrange, clock, folder_class, human, icons, join, logged_out, parent, unreachable, view_as, Fingerprint, Icon, Kind,
        PasswordInput, Sort, Trail, LOGGED_OUT, PC_GONE,
    },
    viewer::Viewer,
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

/// Everything the phone app knows. All signals, so it is `Copy`.
#[derive(Clone, Copy)]
struct M {
    screen: RwSignal<Screen>,
    /// Local network permission: "granted", "prompt", "denied", or "" before the first check.
    net: RwSignal<String>,
    found: RwSignal<Vec<FoundServer>>,
    /// The folders (with their ids, so their colours) of PCs this phone
    /// trusts, read over the PC's checked connection. Discovery only gives
    /// names, so a PC not trusted yet shows its folders without colours.
    known: RwSignal<HashMap<String, Vec<ShareInfo>>>,
    searching: RwSignal<bool>,
    notice: RwSignal<String>,
    camera_blocked: RwSignal<bool>,
    busy: RwSignal<Option<String>>,
    addr: RwSignal<String>,
    shares: RwSignal<Vec<ShareInfo>>,
    /// A folder chip tapped on Home: ask its password once the PC is open.
    want: RwSignal<Option<String>>,
    trust: RwSignal<Option<Probe>>,
    login_for: RwSignal<Option<ShareInfo>>,
    login_error: RwSignal<String>,
    login_busy: RwSignal<bool>,
    /// The PC that paused this phone after wrong passwords, and until when
    /// (milliseconds, the phone's clock).
    locked: RwSignal<Option<(String, f64)>>,
    /// The time, once a second while a pause lasts.
    now: RwSignal<f64>,
    ticker: StoredValue<Option<IntervalHandle>>,
    conn: RwSignal<Option<u64>>,
    share_name: RwSignal<String>,
    path: RwSignal<String>,
    entries: RwSignal<Vec<Entry>>,
    loading: RwSignal<bool>,
    /// `loading` for more than a moment: say what is being waited for.
    waiting: RwSignal<bool>,
    trail: StoredValue<Trail>,
    /// Counts what the person asked for. An answer that comes after they
    /// moved on (its number is no longer the latest) is ignored.
    turn: StoredValue<u32>,
    /// The file tapped last: the action bar shows what can be done with it.
    picked: RwSignal<Option<FileRef>>,
    /// Playing, looking, saving and sending (library.rs).
    lib: Library,
    /// This folder takes files from friends.
    inbox: RwSignal<bool>,
    filter: RwSignal<String>,
    sort: RwSignal<Sort>,
    saved_in: RwSignal<String>,
    toast: RwSignal<String>,
    toast_seq: RwSignal<u32>,
    /// This phone's own address on the Wi-Fi, for "can't reach" advice.
    me: RwSignal<String>,
}

impl M {
    fn new() -> Self {
        let (conn, notice) = (RwSignal::new(None), RwSignal::new(String::new()));
        Self {
            lib: Library::new(conn, notice, true),
            inbox: RwSignal::new(false),
            filter: RwSignal::new(String::new()),
            sort: RwSignal::new(Sort::Name),
            screen: RwSignal::new(Screen::Home),
            net: RwSignal::new(String::new()),
            found: RwSignal::new(Vec::new()),
            known: RwSignal::new(HashMap::new()),
            searching: RwSignal::new(false),
            notice,
            camera_blocked: RwSignal::new(false),
            busy: RwSignal::new(None),
            addr: RwSignal::new(String::new()),
            shares: RwSignal::new(Vec::new()),
            want: RwSignal::new(None),
            trust: RwSignal::new(None),
            login_for: RwSignal::new(None),
            login_error: RwSignal::new(String::new()),
            login_busy: RwSignal::new(false),
            locked: RwSignal::new(None),
            now: RwSignal::new(js_sys::Date::now()),
            ticker: StoredValue::new(None),
            conn,
            share_name: RwSignal::new(String::new()),
            path: RwSignal::new(String::new()),
            entries: RwSignal::new(Vec::new()),
            loading: RwSignal::new(false),
            waiting: RwSignal::new(false),
            trail: StoredValue::new(Trail::default()),
            turn: StoredValue::new(0),
            picked: RwSignal::new(None),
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

    /// Starts something new: answers still on their way no longer count.
    fn next_turn(self) -> u32 {
        self.turn.update_value(|t| *t = t.wrapping_add(1));
        self.loading.set(false);
        self.waiting.set(false);
        self.busy.set(None);
        self.turn.get_value()
    }

    fn is_current(self, turn: u32) -> bool {
        self.turn.get_value() == turn
    }

    /// The open PC doesn't answer any more: back to the first screen.
    fn lost(self, error: String) {
        self.next_turn();
        self.leave();
        self.picked.set(None);
        self.login_for.set(None);
        self.go(Screen::Home);
        self.notice.set(if self.net.get_untracked() == "granted" { PC_GONE.into() } else { self.explain(error) });
        self.found.update(|f| f.retain(|pc| pc.addr != self.addr.get_untracked()));
        self.search();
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
                Ok(f) => {
                    self.learn_folders(&f);
                    self.found.set(f);
                }
                Err(e) => self.notice.set(self.explain(e)),
            }
            self.searching.set(false);
        });
    }

    /// For trusted PCs whose folders changed, reads the folders (with ids)
    /// over the PC's checked connection, so the chips get their colours.
    fn learn_folders(self, found: &[FoundServer]) {
        for f in found.iter().filter(|f| f.trusted) {
            let mut names = f.shares.clone();
            names.sort();
            let same = self.known.with_untracked(|k| {
                k.get(&f.addr).is_some_and(|list| {
                    let mut have: Vec<String> = list.iter().map(|s| s.name.clone()).collect();
                    have.sort();
                    have == names
                })
            });
            if same {
                continue;
            }
            let addr = f.addr.clone();
            spawn_local(async move {
                if let Ok(list) = call::<Vec<ShareInfo>>("list_shares", AddrArgs { addr: addr.clone() }).await {
                    self.known.update(|k| {
                        k.insert(addr, list);
                    });
                }
            });
        }
    }

    /// Opens a PC; with `want`, then asks for that folder's password.
    fn open_pc(self, addr: String, want: Option<String>) {
        self.notice.set(String::new());
        self.want.set(want);
        let turn = self.connecting();
        spawn_local(async move {
            let probed = call::<Probe>("probe", AddrArgs { addr }).await;
            if !self.is_current(turn) {
                return;
            }
            match probed {
                Ok(p) if p.trusted => return self.show_pc(p.addr, turn).await,
                Ok(p) => self.trust.set(Some(p)),
                Err(e) => self.notice.set(self.explain(e)),
            }
            self.busy.set(None);
        });
    }

    /// Shows "Connecting…" until the PC answers (or back is pressed).
    fn connecting(self) -> u32 {
        let turn = self.next_turn();
        self.busy.set(Some("Connecting…".into()));
        turn
    }

    fn confirm_trust(self) {
        let Some(p) = self.trust.get_untracked() else { return };
        self.trust.set(None);
        let turn = self.connecting();
        spawn_local(async move {
            match call::<()>("trust", TrustArgs { addr: p.addr.clone(), fingerprint: p.fingerprint }).await {
                Ok(()) => self.show_pc(p.addr, turn).await,
                Err(e) => {
                    self.busy.set(None);
                    self.notice.set(e);
                }
            }
        });
    }

    /// The PC's folders. With only one, or a folder chip tapped on Home, its
    /// password box opens right away.
    async fn show_pc(self, addr: String, turn: u32) {
        if !self.is_current(turn) {
            return;
        }
        self.leave();
        let want = self.want.get_untracked();
        self.want.set(None);
        let listed = call::<Vec<ShareInfo>>("list_shares", AddrArgs { addr: addr.clone() }).await;
        if !self.is_current(turn) {
            return;
        }
        self.busy.set(None);
        match listed {
            Ok(shares) => {
                self.addr.set(addr.clone());
                self.known.update(|k| {
                    k.insert(addr, shares.clone());
                });
                let chosen = want.and_then(|w| shares.iter().find(|s| s.name == w).cloned());
                match (chosen, shares.as_slice()) {
                    (Some(s), _) => self.ask_password(s),
                    (None, [only]) => self.ask_password(only.clone()),
                    _ => {}
                }
                self.shares.set(shares);
                self.go(Screen::Pc);
            }
            Err(e) => self.notice.set(self.explain(e)),
        }
    }

    /// On the PC's screen: checks quietly that it is still there, and which
    /// folders it shares now.
    fn refresh_pc(self) {
        let turn = self.next_turn();
        let addr = self.addr.get_untracked();
        spawn_local(async move {
            let listed = call::<Vec<ShareInfo>>("list_shares", AddrArgs { addr }).await;
            if !self.is_current(turn) {
                return;
            }
            match listed {
                Ok(shares) if shares != self.shares.get_untracked() => self.shares.set(shares),
                Err(e) if unreachable(&e) => self.lost(e),
                _ => {}
            }
        });
    }

    // ---------- QR code ----------

    /// Opens the camera screen; Android asks for the camera the first time.
    fn scan(self) {
        self.notice.set(String::new());
        self.camera_blocked.set(false);
        spawn_local(async move {
            match call::<Scan>("scan_qr", NoArgs {}).await {
                Ok(Scan { text: Some(text), .. }) => self.connect_qr(text),
                Ok(Scan { camera_blocked: true, .. }) => {
                    self.notice.set(
                        "R3-Drive needs the camera to read the QR code. Turn on Camera in the app's settings."
                            .into(),
                    );
                    self.camera_blocked.set(true);
                }
                Ok(_) => {} // cancelled
                Err(e) => self.notice.set(e),
            }
        });
    }

    /// The QR code carries the PC's addresses and certificate fingerprint;
    /// the backend connects only if the PC shows exactly that certificate.
    fn connect_qr(self, text: String) {
        self.want.set(None);
        let turn = self.connecting();
        spawn_local(async move {
            match call::<String>("connect_qr", QrArgs { text }).await {
                Ok(addr) => self.show_pc(addr, turn).await,
                Err(e) if self.is_current(turn) => {
                    self.busy.set(None);
                    self.notice.set(self.explain(e));
                }
                Err(_) => {}
            }
        });
    }

    // ---------- opening a folder ----------

    fn ask_password(self, share: ShareInfo) {
        self.login_error.set(String::new());
        self.login_for.set(Some(share));
    }

    /// Seconds left of a pause by the open PC, if any.
    fn locked_secs(self) -> Option<u64> {
        let now = self.now.get();
        let addr = self.addr.get();
        self.locked.with(|l| match l {
            Some((a, until)) if *a == addr && *until > now => Some(((until - now) / 1000.0).ceil() as u64),
            _ => None,
        })
    }

    /// Starts the countdown; the clock ticks only while a pause lasts.
    fn pause(self, addr: String, secs: u64) {
        self.now.set(js_sys::Date::now());
        self.locked.set(Some((addr, self.now.get_untracked() + secs as f64 * 1000.0)));
        if self.ticker.with_value(Option::is_some) {
            return;
        }
        let tick = move || {
            self.now.set(js_sys::Date::now());
            let over = self.locked.with_untracked(|l| l.as_ref().map_or(true, |(_, until)| *until <= js_sys::Date::now()));
            if over {
                self.locked.set(None);
                if let Some(h) = self.ticker.get_value() {
                    h.clear();
                }
                self.ticker.set_value(None);
            }
        };
        if let Ok(h) = set_interval_with_handle(tick, Duration::from_secs(1)) {
            self.ticker.set_value(Some(h));
        }
    }

    fn submit_password(self, password: String) {
        let Some(share) = self.login_for.get_untracked() else { return };
        let turn = self.next_turn();
        self.login_busy.set(true);
        self.login_error.set(String::new());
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
                    self.share_name.set(share.name);
                    self.inbox.set(share.inbox);
                    self.login_for.set(None);
                    self.locked.set(None);
                    self.entries.set(Vec::new());
                    self.browse(String::new());
                }
                Err(e) => match e.locked_secs {
                    Some(secs) => self.pause(addr, secs),
                    None if unreachable(&e.message) => self.lost(e.message),
                    None => self.login_error.set(e.message),
                },
            }
            self.login_busy.set(false);
        });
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

    /// Leaves the password box; an answer still on its way is ignored.
    fn close_login(self) {
        self.login_for.set(None);
        if self.login_busy.get_untracked() {
            self.next_turn();
            self.login_busy.set(false);
        }
    }

    /// Opens a folder. One we came through is shown at once, as it was, and
    /// brought up to date when the PC answers.
    fn browse(self, path: String) {
        let Some(conn) = self.conn.get_untracked() else { return };
        let turn = self.next_turn();
        let seen = self.trail.with_value(|t| t.get(&path));
        match seen {
            Some(entries) => self.show_folder(path.clone(), entries),
            None => {
                self.loading.set(true);
                set_timeout(
                    move || {
                        if self.is_current(turn) && self.loading.get_untracked() {
                            self.waiting.set(true);
                        }
                    },
                    Duration::from_millis(1500),
                );
            }
        }
        spawn_local(async move {
            let listed = call::<Vec<Entry>>("list_dir", ConnPathArgs { conn_id: conn, path: path.clone() }).await;
            if !self.is_current(turn) {
                return;
            }
            self.loading.set(false);
            self.waiting.set(false);
            match listed {
                Ok(e) => {
                    let shown = self.screen.get_untracked() == Screen::Files
                        && self.path.with_untracked(|p| *p == path)
                        && self.entries.with_untracked(|now| *now == e);
                    if !shown {
                        self.show_folder(path, e);
                    }
                }
                Err(e) if unreachable(&e) => self.lost(e),
                // The login ended, or the shared folder itself is gone.
                Err(e) if logged_out(&e) || path.is_empty() => {
                    self.leave();
                    self.picked.set(None);
                    self.go(Screen::Pc);
                    self.refresh_pc();
                    self.notice.set(LOGGED_OUT.into());
                }
                Err(e) => self.notice.set(e),
            }
        });
    }

    fn show_folder(self, path: String, entries: Vec<Entry>) {
        self.trail.update_value(|t| t.enter(&path, entries.clone()));
        self.picked.set(None);
        self.lib.clear_marks();
        if self.path.with_untracked(|p| *p != path) {
            self.filter.set(String::new());
        }
        self.path.set(path);
        self.entries.set(entries);
        self.go(Screen::Files);
    }

    // ---------- files ----------

    /// Tapping a file selects it; tapping it again lets go.
    fn pick(self, f: FileRef) {
        let same = self.picked.with_untracked(|p| p.as_ref().is_some_and(|p| p.path == f.path));
        self.picked.set(if same { None } else { Some(f) });
    }

    /// The entries on screen: searched and sorted, folders first.
    fn visible(self) -> Vec<Entry> {
        arrange(&self.entries.get(), &self.filter.get(), self.sort.get())
    }

    /// Plays or shows the file.
    fn open(self, f: &FileRef) {
        self.lib.open(&self.path.get_untracked(), &untrack(|| self.visible()), &f.name);
    }

    fn save(self, items: Vec<SaveItem>) {
        self.picked.set(None);
        let first = items.first().map(|i| i.path.rsplit('/').next().unwrap_or_default().to_string());
        match (items.len(), first) {
            (0, _) | (_, None) => return,
            (1, Some(name)) => self.say(format!("Saving {name}")),
            (n, _) => self.say(format!("Saving {n} items")),
        }
        self.lib.save(items, None);
    }

    // ---------- back ----------

    /// Android's back button: close whatever is on top, else go one step
    /// back. Never waits for the PC.
    fn back(self) {
        if self.lib.viewer.with_untracked(Option::is_some) {
            self.lib.viewer.set(None);
        } else if self.lib.transfers.shown.get_untracked() {
            self.lib.transfers.shown.set(false);
        } else if self.lib.marking.get_untracked() {
            self.lib.clear_marks();
        } else if self.picked.with_untracked(Option::is_some) {
            self.picked.set(None);
        } else if self.login_for.with_untracked(Option::is_some) {
            self.close_login();
        } else if self.trust.with_untracked(Option::is_some) {
            self.trust.set(None);
        } else if self.busy.with_untracked(Option::is_some) || self.loading.get_untracked() {
            // Stop waiting for the PC and stay here.
            self.next_turn();
        } else {
            match self.screen.get_untracked() {
                Screen::Files => {
                    let path = self.path.get_untracked();
                    match parent(&path) {
                        Some(above) => self.browse(above.to_string()),
                        None => {
                            self.leave();
                            self.go(Screen::Pc);
                            self.refresh_pc();
                        }
                    }
                }
                Screen::Pc => {
                    self.next_turn();
                    self.leave();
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
        <div class="app mobile m">
            {move || match m.screen.get() {
                Screen::Home => view! { <Home m=m /> }.into_any(),
                Screen::Pc => view! { <PcScreen m=m /> }.into_any(),
                Screen::Files => view! { <Files m=m /> }.into_any(),
            }}
            <ActionBar m=m />
            <TrustSheet m=m />
            <PasswordSheet m=m />
            <DownloadsPanel m=m />
            <Viewer lib=m.lib />
            <Busy m=m />
            <Show when=move || m.waiting.get()>
                <div class="m-toast" role="status">"Waiting for the PC…"</div>
            </Show>
            <Show when=move || !m.toast.with(String::is_empty)>
                <div class="m-toast" role="status">{move || m.toast.get()}</div>
            </Show>
        </div>
    }
}

// ---------- pieces used on several screens ----------

#[component]
fn DownloadsButton(m: M) -> impl IntoView {
    let running = move || m.lib.transfers.active();
    view! {
        <button class="m-icon" aria-label="Downloads" on:click=move |_| m.lib.transfers.shown.set(true)>
            <Icon d=icons::DOWNLOAD />
            <Show when=move || { running() > 0 }>
                <span class="m-badge">{running}</span>
            </Show>
        </button>
    }
}

/// Back arrow, title and subtitle, the downloads button on the right.
#[component]
fn TopBar(
    m: M,
    #[prop(into)] title: Signal<String>,
    #[prop(into)] sub: Signal<String>,
    /// The title is a PC's address: smaller on small phones so it fits on one line.
    #[prop(optional)]
    addr: bool,
) -> impl IntoView {
    view! {
        <header class="m-bar">
            <button class="m-icon" aria-label="Back" on:click=move |_| m.back()>
                <Icon d=icons::BACK />
            </button>
            <div class="m-bar-text">
                <span class="m-bar-title" class:addr=addr>{move || title.get()}</span>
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

/// While something downloads: the newest one, as a sunken pill. Tapping it
/// opens Downloads.
#[component]
fn DownloadPill(m: M) -> impl IntoView {
    let list = m.lib.transfers;
    let current = Memo::new(move |_| list.current().map(|r| r.id));
    view! {
        {move || current.get().and_then(|_| list.current()).map(|r| view! {
            <button class="m-pill" aria-label="Downloads" on:click=move |_| list.shown.set(true)>
                <span class="name">{move || r.now.with(|t| t.name.clone())}</span>
                <span class="bar"><span style:width=move || r.width()></span></span>
                // Just the percentage: speed and time left are in Downloads.
                <span class="mono pct">{move || r.short()}</span>
            </button>
        })}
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

/// A PC found on the Wi-Fi: its address, whether this phone trusts it, and
/// its folders as chips. The card opens the PC; a chip goes straight to that
/// folder's password.
#[component]
fn PcCard(m: M, f: FoundServer) -> impl IntoView {
    let addr = f.addr.clone();
    let a1 = addr.clone();
    let chips = f
        .shares
        .iter()
        .map(|name| {
            let (a, n, n2) = (addr.clone(), name.clone(), name.clone());
            // A colour only for folders read from a PC this phone trusts.
            let class = {
                let a = addr.clone();
                let n = name.clone();
                move || {
                    m.known.with(|k| {
                        let id = k.get(&a).and_then(|l| l.iter().find(|s| s.name == n).map(|s| s.id.clone()));
                        match id {
                            Some(id) => format!("m-chip {}", folder_class(&id)),
                            None => "m-chip plain".to_string(),
                        }
                    })
                }
            };
            view! {
                <button class=class on:click=move |_| m.open_pc(a.clone(), Some(n.clone()))>{n2}</button>
            }
        })
        .collect_view();
    view! {
        <div class="m-pc">
            <button class="m-pc-open" on:click=move |_| m.open_pc(a1.clone(), None)>
                <span class="m-pc-addr mono">{addr.clone()}</span>
                {if f.trusted {
                    view! { <span class="tag trusted">"Trusted"</span> }.into_any()
                } else {
                    view! { <span class="tag new">"New"</span> }.into_any()
                }}
            </button>
            {(!f.shares.is_empty()).then(|| view! { <div class="m-chips">{chips}</div> })}
        </div>
    }
}

#[component]
fn Home(m: M) -> impl IntoView {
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

    let pcs = move || {
        let found = m.found.get();
        if found.is_empty() {
            if m.searching.get() || m.net.get() != "granted" {
                return ().into_any();
            }
            return view! {
                <div class="m-help">
                    <strong>"No PCs found yet"</strong>
                    <p>"The phone and the PC need to be on the same Wi-Fi, not a guest network, and the PC needs to be sharing."</p>
                    <p>"Still nothing? On the PC, run Allow-LAN-Access.cmd once, or scan its QR code."</p>
                </div>
            }
            .into_any();
        }
        found.into_iter().map(|f| view! { <PcCard m=m f=f /> }).collect_view().into_any()
    };

    view! {
        <header class="m-bar m-home-bar">
            <span class="logo">"R3"</span>
            <div class="m-bar-text"><span class="m-bar-title">"R3-Drive"</span></div>
            <DownloadsButton m=m />
        </header>
        <main class="m-body">
            <NetCard m=m />
            <button class="m-scan" on:click=move |_| m.scan()>
                <Icon d=icons::SCAN />
                <span>
                    <strong>"Scan the PC's code"</strong>
                    <span>"It's on the PC's Share screen"</span>
                </span>
            </button>
            <Notice m=m />

            <div class="m-section">
                <h2>"Nearby PCs"</h2>
                <Show
                    when=move || m.searching.get()
                    fallback=move || view! {
                        <button class="m-icon" aria-label="Search again" on:click=move |_| m.search()>
                            <Icon d=icons::REFRESH />
                        </button>
                    }
                >
                    <span class="m-searching" role="status">"Searching…"</span>
                </Show>
            </div>
            <div class="m-list">{pcs}</div>

            <div class="m-grow"></div>
            <DownloadPill m=m />
            {move || if typing.get() {
                view! {
                    <form class="m-manual" on:submit=move |ev| {
                        ev.prevent_default();
                        let a = manual.get_untracked().trim().to_string();
                        if !a.is_empty() { m.open_pc(a, None); }
                    }>
                        <input node_ref=input placeholder="e.g. 192.168.0.181" inputmode="decimal" autocomplete="off"
                            spellcheck="false" enterkeyhint="go" aria-label="The PC's address"
                            prop:value=move || manual.get()
                            on:input=move |ev| manual.set(event_target_value(&ev)) />
                        <button class="btn primary">"Connect"</button>
                    </form>
                }.into_any()
            } else {
                view! {
                    <button class="btn m-type" on:click=move |_| typing.set(true)>"Type the PC's address"</button>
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
                let class = format!("folder pick {}", folder_class(&s.id));
                view! {
                    <button class=class on:click=move |_| m.ask_password(s.clone())>
                        <span class="folder-tab" aria-hidden="true"></span>
                        <span class="folder-body">
                            <span class="folder-name">{name}</span>
                            <span class="folder-meta">"Needs its password"</span>
                        </span>
                    </button>
                }
            })
            .collect_view()
            .into_any()
    };
    view! {
        <TopBar m=m title=Signal::derive(move || m.addr.get()) sub="Shared folders" addr=true />
        <main class="m-body">
            <Notice m=m />
            <div class="m-shelf">{list}</div>
            <p class="m-hint">"The PC's owner tells you each folder's password."</p>
            <div class="m-grow"></div>
            <DownloadPill m=m />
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
    // Where this folder is: "PC, Share" at the top, then the folders above.
    let sub = Signal::derive(move || {
        let path = m.path.get();
        match path.rsplit_once('/') {
            _ if path.is_empty() => m.addr.get(),
            Some((above, _)) => format!("{}, {}", m.share_name.get(), above.replace('/', " › ")),
            None => format!("{}, {}", m.addr.get(), m.share_name.get()),
        }
    });

    let tiles = move || {
        let path = m.path.get();
        let entries = m.visible();
        if entries.is_empty() {
            let text = if m.loading.get() {
                "Loading…"
            } else if m.entries.with(Vec::is_empty) {
                "This folder is empty."
            } else {
                "Nothing here matches."
            };
            return view! { <p class="m-empty">{text}</p> }.into_any();
        }
        entries.into_iter().map(|e| view! { <PhoneTile m=m folder=path.clone() e=e /> }).collect_view().into_any()
    };
    let with_bar = move || m.picked.with(Option::is_some) || m.lib.marking.get();

    view! {
        <TopBar m=m title=title sub=sub />
        <main class="m-body" class:m-dim=move || m.loading.get() class:m-with-bar=with_bar>
            <Notice m=m />
            <div class="m-tools">
                <label class="find">
                    <Icon d=icons::SEARCH />
                    <input type="search" placeholder="Find in this folder" aria-label="Find in this folder" spellcheck="false"
                        enterkeyhint="search" autocomplete="off"
                        prop:value=move || m.filter.get()
                        on:input=move |ev| m.filter.set(event_target_value(&ev)) />
                </label>
                <select aria-label="Sort by" on:change=move |ev| m.sort.set(Sort::from_value(&event_target_value(&ev)))>
                    <option value="name" selected=move || m.sort.get() == Sort::Name>"Name"</option>
                    <option value="size" selected=move || m.sort.get() == Sort::Size>"Size"</option>
                    <option value="newest" selected=move || m.sort.get() == Sort::Newest>"Newest"</option>
                </select>
            </div>
            <Show when=move || m.path.with(String::is_empty) && m.filter.with(String::is_empty)>
                <ContinueRow lib=m.lib />
                <Show when=move || m.inbox.get()>
                    <button class="btn m-wide" on:click=move |_| m.lib.send()>
                        <Icon d=icons::SHARE />"Send files to this PC"
                    </button>
                </Show>
            </Show>
            <div class="m-grid">{tiles}</div>
            <Show when=move || !m.entries.with(Vec::is_empty) && !m.lib.marking.get()>
                <p class="m-hint">"Hold a file or folder to choose several, or to save a whole folder."</p>
            </Show>
        </main>
    }
}

/// A file or folder. A tap opens a folder or picks a file; holding it, or a
/// tap while choosing several, adds it to them.
#[component]
fn PhoneTile(m: M, folder: String, e: Entry) -> impl IntoView {
    let full = join(&folder, &e.name);
    let kind = Kind::of(&e.name, e.is_dir);
    let meta = if e.is_dir { "Folder".to_string() } else { human(e.size) };
    let (dir, name) = (e.is_dir, e.name.clone());
    let sel = {
        let p = full.clone();
        Memo::new(move |_| {
            m.lib.is_marked(&p, dir) || (!m.lib.marking.get() && m.picked.with(|x| x.as_ref().is_some_and(|x| x.path == p)))
        })
    };
    let f = FileRef { path: full.clone(), name: e.name.clone(), size: e.size };
    let press = LongPress::new();
    let held = full.clone();
    let thumb_path = full.clone();
    view! {
        <button class="ftile" class:sel=move || sel.get() class:marked=move || m.lib.marking.get() && sel.get()
            aria-pressed=move || (!dir || m.lib.marking.get()).then(|| sel.get().to_string())
            on:pointerdown=move |ev| {
                let p = held.clone();
                press.down(ev.client_x(), ev.client_y(), move || {
                    m.picked.set(None);
                    m.lib.mark(p, dir);
                });
            }
            on:pointermove=move |ev| press.moved(ev.client_x(), ev.client_y())
            on:pointerup=move |_| press.cancel()
            on:pointercancel=move |_| press.cancel()
            on:contextmenu=|ev| ev.prevent_default()
            on:click=move |_| {
                if press.took_the_click() {
                } else if m.lib.marking.get_untracked() {
                    m.lib.mark(full.clone(), dir);
                } else if dir {
                    m.browse(full.clone());
                } else {
                    m.pick(f.clone());
                }
            }>
            <Thumb lib=m.lib path=thumb_path kind=kind modified=e.modified />
            <span class="fname">{name}</span>
            <span class="fmeta" class:mono=!dir>{meta}</span>
        </button>
    }
}

/// The selected file, raised from the bottom: Play or View, Save, Open in
/// another app. Or how many are chosen, and what to do with them.
#[component]
fn ActionBar(m: M) -> impl IntoView {
    let choosing = move || {
        view! {
            <div class="m-actbar" role="region" aria-label="Chosen files">
                <div class="m-act-head">
                    <span class="m-name">{move || match m.lib.marked.with(|c| c.len()) {
                        0 => "Tap what you want to save".to_string(),
                        1 => "1 chosen".to_string(),
                        n => format!("{n} chosen"),
                    }}</span>
                </div>
                <div class="m-act-keys">
                    <button class="btn save m-save" disabled=move || m.lib.marked.with(|c| c.is_empty())
                        on:click=move |_| m.save(m.lib.marked_items())>
                        <Icon d=icons::DOWNLOAD />"Save"
                    </button>
                    <button class="btn" on:click=move |_| {
                        let folder = m.path.get_untracked();
                        let all = untrack(|| m.visible()).into_iter().map(|e| (join(&folder, &e.name), e.is_dir)).collect();
                        m.lib.marked.set(all);
                    }>"All"</button>
                    <button class="btn" on:click=move |_| m.lib.clear_marks()>"Cancel"</button>
                </div>
            </div>
        }
    };
    move || {
        if m.screen.get() != Screen::Files {
            return None;
        }
        if m.lib.marking.get() {
            return Some(choosing().into_any());
        }
        m.picked.get().map(|f| {
            let media = Kind::of(&f.name, false).playable();
            let open = if media { Some((icons::PLAY, "Play")) } else { view_as(&f.name).map(|_| (icons::EYE, "View")) };
            let (f1, f2, f3) = (f.clone(), f.clone(), f.clone());
            view! {
                <div class="m-actbar" role="region" aria-label="Selected file">
                    <div class="m-act-head">
                        <span class="m-name">{f.name.clone()}</span>
                        <span class="mono m-sub">{human(f.size)}</span>
                    </div>
                    <div class="m-act-keys">
                        {open.map(|(icon, label)| view! {
                            <button class="btn primary m-play" on:click=move |_| m.open(&f1)>
                                <Icon d=icon />{label}
                            </button>
                        })}
                        <button class="btn save m-save"
                            on:click=move |_| m.save(vec![SaveItem { path: f2.path.clone(), is_dir: false }])>
                            <Icon d=icons::DOWNLOAD />"Save"
                        </button>
                        {media.then(|| view! {
                            <button class="m-icon m-open" aria-label="Open in another app, like VLC"
                                title="Open in another app" on:click=move |_| m.lib.open_elsewhere(f3.path.clone())>
                                <Icon d=icons::OPEN_APP />
                            </button>
                        })}
                    </div>
                </div>
            }
            .into_any()
        })
    }
}

// ---------- sheets ----------

/// First visit to a PC found nearby: check its fingerprint, or scan its QR
/// code (which checks it automatically).
#[component]
fn TrustSheet(m: M) -> impl IntoView {
    let fp = Signal::derive(move || m.trust.with(|t| t.as_ref().map(|p| p.fingerprint.clone()).unwrap_or_default()));
    let cancel = move || {
        m.want.set(None);
        m.trust.set(None);
    };
    view! {
        <Show when=move || m.trust.with(Option::is_some)>
            <div class="overlay m-overlay">
                <div class="m-scrim" on:click=move |_| cancel()></div>
                <div class="m-sheet" role="dialog" aria-modal="true" aria-labelledby="m-trust-title">
                    <h2 id="m-trust-title">"Is this the right PC?"</h2>
                    <Show when=move || m.trust.with(|t| t.as_ref().is_some_and(|p| p.changed))>
                        <p class="warn">"This PC looks different from last time. Only continue if its owner reinstalled or reset R3-Drive."</p>
                    </Show>
                    <p>"The quickest way to be sure: scan the QR code on the PC's Share screen."</p>
                    <button class="btn primary m-wide" on:click=move |_| { cancel(); m.scan(); }>
                        <Icon d=icons::SCAN />"Scan the PC's code"
                    </button>
                    <p class="m-or">"or check that every tile matches the PC's screen"</p>
                    <Fingerprint fp=fp />
                    <div class="dlg-actions">
                        <button class="btn" on:click=move |_| cancel()>"Cancel"</button>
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
        m.locked.track();
        if m.login_for.with(Option::is_some) {
            password.set(String::new());
            if let Some(el) = input.get() {
                let _ = el.focus();
            }
        }
    });
    let locked = move || m.locked_secs();
    let tile = move || {
        m.login_for.with(|s| {
            s.as_ref().map(|s| {
                let class = format!("tile share {}", folder_class(&s.id));
                view! { <span class=class aria-hidden="true"><Icon d=icons::FOLDER /></span> }
            })
        })
    };
    view! {
        <Show when=move || m.login_for.with(Option::is_some)>
            <div class="overlay m-overlay">
                <div class="m-scrim" on:click=move |_| m.close_login()></div>
                <form class="m-sheet" role="dialog" aria-modal="true" aria-labelledby="m-pw-title" on:submit=move |ev| {
                    ev.prevent_default();
                    if locked().is_some() || m.login_busy.get_untracked() || password.with_untracked(String::is_empty) {
                        return;
                    }
                    // Hand it over and forget it here.
                    let typed = password.get_untracked();
                    password.set(String::new());
                    m.submit_password(typed);
                }>
                    <div class="dlg-title">
                        {tile}
                        <h2 id="m-pw-title">"Open "{move || m.login_for.with(|s| s.as_ref().map(|s| s.name.clone()).unwrap_or_default())}</h2>
                    </div>
                    <p class="muted">"Type the password the PC's owner told you."</p>
                    <PasswordInput value=password placeholder="Password" label="Password" node_ref=input />
                    {move || match locked() {
                        Some(secs) => view! {
                            <p class="warn" role="alert">"Too many wrong passwords. Try again in "<span class="mono">{clock(secs)}</span></p>
                        }.into_any(),
                        None => view! { <p class="error" role="alert">{move || m.login_error.get()}</p> }.into_any(),
                    }}
                    <div class="dlg-actions">
                        <button type="button" class="btn" on:click=move |_| m.close_login()>"Cancel"</button>
                        <button class="btn primary" disabled=move || m.login_busy.get() || locked().is_some()>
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
        <Show when=move || m.lib.transfers.shown.get()>
            <div class="m-panel">
                <header class="m-bar">
                    <button class="m-icon" aria-label="Back" on:click=move |_| m.lib.transfers.shown.set(false)>
                        <Icon d=icons::BACK />
                    </button>
                    <div class="m-bar-text"><span class="m-bar-title">"Downloads"</span></div>
                </header>
                <main class="m-body">
                    <p class="m-hint">"Saved to "<strong>{move || m.saved_in.get()}</strong>". Open them from your Files app."</p>
                    <TransferList list=m.lib.transfers />
                </main>
            </div>
        </Show>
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
