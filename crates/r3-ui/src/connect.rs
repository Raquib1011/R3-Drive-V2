//! "Connect": find PCs on the network, check their fingerprint, log in to a
//! share, browse, download and stream.

use leptos::{html, prelude::*, task::spawn_local};

use crate::{
    api::{
        self, call, AddrArgs, ConnArgs, ConnPathArgs, DownloadArgs, Entry, FoundServer, LoginArgs, NoArgs, PathArgs,
        Probe, Progress, ShareInfo, TitleArgs, TrustArgs,
    },
    util::{human, icons, when, with_hint, Empty, Fingerprint, Icon},
    Tab,
};

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Empty,
    Shares,
    Browse,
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
}

impl Download {
    pub fn new(id: String, name: String, dest: String) -> Self {
        Self { id, name, dest, done: RwSignal::new(0), total: RwSignal::new(None), state: RwSignal::new(DlState::Running) }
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
            d.done.set(p.done);
            d.total.set(p.total);
            if p.finished {
                d.state.set(DlState::Done);
            }
        }
    });
}

/// All of the page's state. Every field is a signal, so this is `Copy` and
/// the methods below can be called from any event handler.
#[derive(Clone, Copy)]
struct Ctx {
    found: RwSignal<Vec<FoundServer>>,
    searching: RwSignal<bool>,
    searched: RwSignal<bool>,
    error: RwSignal<String>,
    mode: RwSignal<Mode>,
    addr: RwSignal<String>,
    shares: RwSignal<Vec<ShareInfo>>,
    conn: RwSignal<Option<u64>>,
    share_name: RwSignal<String>,
    path: RwSignal<String>,
    entries: RwSignal<Vec<Entry>>,
    trust: RwSignal<Option<Probe>>,
    login_for: RwSignal<Option<ShareInfo>>,
    login_error: RwSignal<String>,
    login_busy: RwSignal<bool>,
    player: RwSignal<Option<(String, String)>>,
    downloads: RwSignal<Vec<Download>>,
}

impl Ctx {
    fn new() -> Self {
        Self {
            found: RwSignal::new(Vec::new()),
            searching: RwSignal::new(false),
            searched: RwSignal::new(false),
            error: RwSignal::new(String::new()),
            mode: RwSignal::new(Mode::Empty),
            addr: RwSignal::new(String::new()),
            shares: RwSignal::new(Vec::new()),
            conn: RwSignal::new(None),
            share_name: RwSignal::new(String::new()),
            path: RwSignal::new(String::new()),
            entries: RwSignal::new(Vec::new()),
            trust: RwSignal::new(None),
            login_for: RwSignal::new(None),
            login_error: RwSignal::new(String::new()),
            login_busy: RwSignal::new(false),
            player: RwSignal::new(None),
            downloads: RwSignal::new(Vec::new()),
        }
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

    fn submit_password(self, password: String) {
        let Some(share) = self.login_for.get_untracked() else { return };
        self.login_busy.set(true);
        spawn_local(async move {
            let args = LoginArgs { addr: self.addr.get_untracked(), share_id: share.id.clone(), password };
            match call::<u64>("login", args).await {
                Ok(conn) => {
                    self.conn.set(Some(conn));
                    self.share_name.set(share.name);
                    self.login_for.set(None);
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
        self.error.set(String::new());
        spawn_local(async move {
            match call::<Vec<Entry>>("list_dir", ConnPathArgs { conn_id: conn, path: path.clone() }).await {
                Ok(e) => {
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

    fn on_progress(self, p: Progress) {
        apply_progress(self.downloads, p);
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
}

pub(crate) fn is_media(name: &str) -> bool {
    let n = name.to_lowercase();
    [
        ".mp4", ".m4v", ".webm", ".mov", ".mkv", ".avi", ".wmv", ".flv", ".ts", ".m2ts", ".mpg", ".mpeg", ".3gp",
        ".mp3", ".m4a", ".aac", ".ogg", ".oga", ".opus", ".wav", ".flac",
    ]
    .iter()
    .any(|e| n.ends_with(e))
}

pub(crate) fn file_icon(name: &str) -> (&'static str, &'static str) {
    let n = name.to_lowercase();
    let audio = [".mp3", ".m4a", ".aac", ".ogg", ".oga", ".opus", ".wav", ".flac"];
    let image = [".jpg", ".jpeg", ".png", ".gif", ".webp", ".bmp", ".heic"];
    if audio.iter().any(|e| n.ends_with(e)) {
        (icons::AUDIO, "ico media")
    } else if is_media(&n) {
        (icons::VIDEO, "ico media")
    } else if image.iter().any(|e| n.ends_with(e)) {
        (icons::IMAGE, "ico")
    } else {
        (icons::FILE, "ico")
    }
}

#[component]
pub fn ConnectPage(tab: RwSignal<Tab>) -> impl IntoView {
    let ctx = Ctx::new();
    api::listen::<Progress>("download-progress", move |p| ctx.on_progress(p));

    // Search the network the first time this page is opened.
    Effect::new(move |_| {
        if tab.get() == Tab::Connect && !ctx.searched.get_untracked() {
            ctx.search();
        }
    });

    let manual = RwSignal::new(String::new());

    view! {
        <header class="page-head">
            <h1>"Connect"</h1>
            <p>"Open folders shared by other PCs on this Wi-Fi."</p>
        </header>

        // On a phone only one pane shows at a time: the PC list, or the
        // chosen PC's folders (style.css: .mobile .connect-grid).
        <div class="connect-grid" class:has-server=move || ctx.mode.get() != Mode::Empty>
            <aside class="pane side">
                <div class="side-head">
                    <h2>"Nearby"</h2>
                    <button class="icon-btn" title="Search again" aria-label="Search again"
                        disabled=move || ctx.searching.get()
                        on:click=move |_| ctx.search()>
                        <Icon d=icons::REFRESH />
                    </button>
                </div>
                <div class="list">
                    {move || {
                        if ctx.searching.get() && ctx.found.with(|f| f.is_empty()) {
                            view! { <p class="muted">"Looking for PCs on this network…"</p> }.into_any()
                        } else if ctx.found.with(|f| f.is_empty()) {
                            view! { <p class="muted">"No PCs found. Make sure the other PC is sharing, or type its address below."</p> }.into_any()
                        } else {
                            ctx.found.get().into_iter().map(|f| {
                                let addr = f.addr.clone();
                                let title = if f.shares.is_empty() { "No shares".to_string() } else { f.shares.join(", ") };
                                view! {
                                    <button class="item" on:click=move |_| ctx.open_server(addr.clone())>
                                        <span class="ic"><Icon d=icons::PC /></span>
                                        <span class="title">{title}</span>
                                        <span class="sub">
                                            <span class="mono">{f.addr.clone()}</span>
                                            {f.trusted.then(|| view! { <span class="trusted">"Trusted"</span> })}
                                        </span>
                                    </button>
                                }
                            }).collect_view().into_any()
                        }
                    }}
                </div>
                <form class="manual" on:submit=move |ev| {
                    ev.prevent_default();
                    let a = manual.get_untracked().trim().to_string();
                    if !a.is_empty() { ctx.open_server(a); }
                }>
                    <input placeholder="Or type an address, e.g. 192.168.0.181" autocomplete="off" spellcheck="false"
                        prop:value=move || manual.get()
                        on:input=move |ev| manual.set(event_target_value(&ev)) />
                    <button class="btn primary small">"Go"</button>
                </form>
                <p class="error" role="alert">{move || ctx.error.get()}</p>
            </aside>

            <div class="pane browser">
                // The PC list (with its error line) is hidden on a phone here.
                <p class="error mobile-only" role="alert">{move || ctx.error.get()}</p>
                {move || match ctx.mode.get() {
                    Mode::Empty => view! {
                        <Empty icon=icons::PC text="Choose a PC from the list to see what it shares." />
                    }.into_any(),
                    Mode::Shares => view! { <ShareList ctx=ctx /> }.into_any(),
                    Mode::Browse => view! { <Browser ctx=ctx /> }.into_any(),
                }}
            </div>
        </div>

        <Downloads ctx=ctx />
        <TrustDialog ctx=ctx />
        <PasswordDialog ctx=ctx />
        <Player ctx=ctx />
    }
}

#[component]
fn ShareList(ctx: Ctx) -> impl IntoView {
    view! {
        <button class="text-btn back mobile-only" on:click=move |_| spawn_local(async move {
            ctx.leave().await;
            ctx.mode.set(Mode::Empty);
        })>"‹ All PCs"</button>
        <h2 class="server-title">{move || format!("Shared by {}", ctx.addr.get())}</h2>
        <div class="list">
            {move || {
                let shares = ctx.shares.get();
                if shares.is_empty() {
                    return view! { <p class="muted">"This PC isn't sharing any folders right now."</p> }.into_any();
                }
                shares.into_iter().map(|s| {
                    let name = s.name.clone();
                    view! {
                        <button class="item" on:click=move |_| {
                            ctx.login_error.set(String::new());
                            ctx.login_for.set(Some(s.clone()));
                        }>
                            <span class="ic"><Icon d=icons::LOCK /></span>
                            <span class="title">{name}</span>
                            <span class="sub">"Password protected"</span>
                        </button>
                    }
                }).collect_view().into_any()
            }}
        </div>
    }
}

#[component]
fn Browser(ctx: Ctx) -> impl IntoView {
    let crumbs = move || {
        let path = ctx.path.get();
        let parts: Vec<String> = path.split('/').filter(|p| !p.is_empty()).map(String::from).collect();
        let root = view! {
            <button on:click=move |_| ctx.browse(String::new())>{ctx.share_name.get()}</button>
        };
        let rest = parts.iter().enumerate().map(|(i, p)| {
            let sub = parts[..=i].join("/");
            view! {
                <span class="sep">"/"</span>
                <button on:click=move |_| ctx.browse(sub.clone())>{p.clone()}</button>
            }
        }).collect_view();
        view! { {root} {rest} }
    };

    let rows = move || {
        let path = ctx.path.get();
        let entries = ctx.entries.get();
        let up = (!path.is_empty()).then(|| {
            let parent = path.rsplit_once('/').map(|(a, _)| a.to_string()).unwrap_or_default();
            view! {
                <div class="file dir" role="listitem" on:click=move |_| ctx.browse(parent.clone())>
                    <span class="ico"><Icon d=icons::UP /></span>
                    <span class="name muted">"Up one folder"</span>
                </div>
            }
        });
        let empty = entries.is_empty().then(|| view! { <p class="muted">"This folder is empty."</p> });
        let list = entries.into_iter().map(|e| {
            let full = if path.is_empty() { e.name.clone() } else { format!("{path}/{}", e.name) };
            if e.is_dir {
                view! {
                    <div class="file dir" role="listitem" on:click=move |_| ctx.browse(full.clone())>
                        <span class="ico"><Icon d=icons::FOLDER /></span>
                        <span class="name">{e.name.clone()}</span>
                        <span class="size"></span>
                        <span class="when">{when(e.modified)}</span>
                        <span></span>
                    </div>
                }.into_any()
            } else {
                let (icon, class) = file_icon(&e.name);
                let media = is_media(&e.name);
                let (p1, n1) = (full.clone(), e.name.clone());
                let (p2, n2) = (full.clone(), e.name.clone());
                let (p3, n3) = (full, e.name.clone());
                view! {
                    <div class="file" role="listitem">
                        <span class=class><Icon d=icon /></span>
                        <span class="name" title=e.name.clone()>{e.name.clone()}</span>
                        <span class="size">{human(e.size)}</span>
                        <span class="when">{when(e.modified)}</span>
                        <span class="acts">
                            {media.then(|| view! {
                                <button class="btn small" on:click=move |_| ctx.play(p1.clone(), n1.clone())>"Play"</button>
                            })}
                            <button class="btn small" on:click=move |_| ctx.download(p2.clone(), n2.clone(), None)>"Download"</button>
                            // No folder picker on the phone: downloads go to Download/R3-Drive.
                            {(!crate::is_mobile()).then(|| view! {
                                <button class="btn small" on:click=move |_| {
                                    let (p, n) = (p3.clone(), n3.clone());
                                    spawn_local(async move {
                                        if let Ok(Some(f)) = call::<Option<String>>("pick_folder", TitleArgs { title: "Save to folder".into() }).await {
                                            ctx.download(p, n, Some(f));
                                        }
                                    });
                                }>"Save to…"</button>
                            })}
                        </span>
                    </div>
                }.into_any()
            }
        }).collect_view();
        view! { {up} {empty} {list} }
    };

    view! {
        <div class="browse-head">
            <div class="crumbs">{crumbs}</div>
            <button class="text-btn" on:click=move |_| spawn_local(async move {
                ctx.leave().await;
                ctx.mode.set(Mode::Shares);
            })>"Leave folder"</button>
        </div>
        <div class="files" role="list">{rows}</div>
    }
}

#[component]
fn Downloads(ctx: Ctx) -> impl IntoView {
    let open = move |_| {
        spawn_local(async move {
            if let Ok(path) = call::<String>("downloads_folder", NoArgs {}).await {
                if let Err(e) = call::<()>("open_folder", PathArgs { path }).await {
                    ctx.error.set(e);
                }
            }
        });
    };
    // The phone can't open a folder window; say where the files are instead.
    let folder = RwSignal::new(String::new());
    if crate::is_mobile() {
        spawn_local(async move {
            if let Ok(path) = call::<String>("downloads_folder", NoArgs {}).await {
                folder.set(path);
            }
        });
    }
    view! {
        <div class="pane downloads">
            <div class="side-head">
                <h2>"Downloads"</h2>
                {(!crate::is_mobile()).then(|| view! { <button class="text-btn" on:click=open>"Open folder"</button> })}
            </div>
            <Show when=move || !folder.with(|f| f.is_empty())>
                <p class="hint">"Saved in "<span class="mono">{move || folder.get()}</span></p>
            </Show>
            <div class="dl-list">
                <Show when=move || ctx.downloads.with(|d| d.is_empty())>
                    <p class="muted">"Files you download appear here."</p>
                </Show>
                <For each=move || ctx.downloads.get() key=|d| d.id.clone() children=move |d| {
                    let (done, total, state) = (d.done, d.total, d.state);
                    let pct = move || match (state.get(), total.get()) {
                        (DlState::Done, _) => 100.0,
                        (_, Some(t)) if t > 0 => (done.get() as f64 / t as f64 * 100.0).min(100.0),
                        _ => 0.0,
                    };
                    view! {
                        <div class="dl"
                            class:done=move || state.get() == DlState::Done
                            class:failed=move || matches!(state.get(), DlState::Failed(_))>
                            <div class="name" title=d.dest.clone()>{d.name.clone()}</div>
                            <div class="bar"><div style:width=move || format!("{}%", pct())></div></div>
                            <div class="state" title=move || match state.get() { DlState::Failed(e) => e, _ => String::new() }>
                                {move || match state.get() {
                                    DlState::Done => format!("Done, {}", human(done.get())),
                                    DlState::Failed(_) => "Failed".to_string(),
                                    DlState::Running => match total.get() {
                                        Some(t) => format!("{:.0}% of {}", pct(), human(t)),
                                        None if done.get() > 0 => human(done.get()),
                                        None => "Starting…".to_string(),
                                    },
                                }}
                            </div>
                        </div>
                    }
                } />
            </div>
        </div>
    }
}

#[component]
fn TrustDialog(ctx: Ctx) -> impl IntoView {
    let fp = Signal::derive(move || ctx.trust.with(|t| t.as_ref().map(|p| p.fingerprint.clone()).unwrap_or_default()));
    view! {
        <Show when=move || ctx.trust.with(|t| t.is_some())>
            <div class="overlay">
                <div class="dialog" role="dialog" aria-modal="true">
                    <h2>"Is this the right PC?"</h2>
                    <Show when=move || ctx.trust.with(|t| t.as_ref().is_some_and(|p| p.changed))>
                        <p class="warn">"This address had a different fingerprint before. Only continue if the owner reinstalled R3-Drive or reset it."</p>
                    </Show>
                    <p class="muted">"Fingerprint of "<span class="mono">{move || ctx.trust.with(|t| t.as_ref().map(|p| p.addr.clone()).unwrap_or_default())}</span></p>
                    <Fingerprint fp=fp />
                    <p>"Compare it with the grid on the sharing PC. Trust it only if every tile matches."</p>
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
        if ctx.login_for.with(|s| s.is_some()) {
            password.set(String::new());
            if let Some(el) = input.get() {
                let _ = el.focus();
            }
        }
    });
    view! {
        <Show when=move || ctx.login_for.with(|s| s.is_some())>
            <div class="overlay">
                <form class="dialog" role="dialog" aria-modal="true" on:submit=move |ev| {
                    ev.prevent_default();
                    ctx.login_error.set(String::new());
                    ctx.submit_password(password.get_untracked());
                }>
                    <h2>"Open "{move || ctx.login_for.with(|s| s.as_ref().map(|s| s.name.clone()).unwrap_or_default())}</h2>
                    <p class="muted">"Enter the password the owner told you."</p>
                    <input type="password" autocomplete="off" aria-label="Password" node_ref=input
                        prop:value=move || password.get()
                        on:input=move |ev| password.set(event_target_value(&ev)) />
                    <p class="error" role="alert">{move || ctx.login_error.get()}</p>
                    <div class="dlg-actions">
                        <button type="button" class="btn" on:click=move |_| ctx.login_for.set(None)>"Cancel"</button>
                        <button class="btn primary" disabled=move || ctx.login_busy.get()>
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
    view! {
        <Show when=move || ctx.player.with(|p| p.is_some())>
            <div class="overlay">
                <div class="dialog wide" role="dialog" aria-modal="true">
                    <div class="player-head">
                        <h2>{move || ctx.player.with(|p| p.as_ref().map(|p| p.0.clone()).unwrap_or_default())}</h2>
                        <button class="icon-btn" title="Close" aria-label="Close player" on:click=move |_| {
                            copy_label.set("Copy stream link");
                            ctx.player.set(None);
                        }>
                            <Icon d=icons::CLOSE />
                        </button>
                    </div>
                    <video controls=true autoplay=true src=move || ctx.player.with(|p| p.as_ref().map(|p| p.1.clone()).unwrap_or_default())></video>
                    <p class="muted small">
                        "Won't play? Some formats like MKV need VLC. "
                        <button class="text-btn" on:click=copy>{move || copy_label.get()}</button>
                        {if crate::is_mobile() {
                            " and open it in VLC with More › New stream, or download the file and play it from the Files app."
                        } else {
                            " and open it in VLC with Media › Open Network Stream."
                        }}
                    </p>
                </div>
            </div>
        </Show>
    }
}
