//! "Share folders": pick folders, set passwords, start the server, and show
//! the address, fingerprint and QR code other devices need.

use leptos::{prelude::*, task::spawn_local};

use crate::{
    api::{
        call, Doing, NoArgs, PathArgs, Received, SavedShare, ServerStatus, Settings, SettingsArgs, ShareInput, StartArgs,
        TitleArgs, Visitor,
    },
    util::{clean_path, folder_class, human, icons, middle_ellipsis, when, Fingerprint, Hold, HoldButton, Icon, PasswordInput},
};

const MIN_PASSWORD: usize = 6;
const MAX_PASSWORD: usize = 128;

/// One folder. All fields are signals so the inputs stay in sync.
#[derive(Clone, Copy)]
struct Row {
    id: usize,
    /// The share's id, kept between runs: it picks the folder's colour.
    share_id: RwSignal<String>,
    name: RwSignal<String>,
    folder: RwSignal<String>,
    /// Only what is typed now. Cleared once sharing starts: the PC keeps just
    /// a hash of it.
    password: RwSignal<String>,
    /// Friends can send files to this PC. Off unless the owner turns it on.
    inbox: RwSignal<bool>,
    /// The user typed a name, so don't overwrite it from the folder.
    name_touched: RwSignal<bool>,
    /// While sharing, this folder's card is open as a form.
    editing: RwSignal<bool>,
}

impl Row {
    fn new(id: usize, share_id: String, name: String, folder: String, inbox: bool) -> Self {
        Self {
            id,
            share_id: RwSignal::new(share_id),
            name_touched: RwSignal::new(!name.is_empty()),
            name: RwSignal::new(name),
            folder: RwSignal::new(folder),
            password: RwSignal::new(String::new()),
            inbox: RwSignal::new(inbox),
            editing: RwSignal::new(false),
        }
    }

    /// Names the share after its folder unless the user picked a name.
    fn default_name(self) {
        if self.name_touched.get_untracked() {
            return;
        }
        let folder = self.folder.get_untracked();
        if let Some(last) = folder.split(['\\', '/']).filter(|s| !s.is_empty()).last() {
            self.name.set(last.to_string());
        }
    }

    /// What Apply compares against: id, name, folder and whether it takes files.
    fn shape(self) -> Shape {
        (self.share_id.get(), self.name.get().trim().to_string(), self.folder.get().trim().to_string(), self.inbox.get())
    }
}

/// The folders and port sharing was started with, to tell when there are
/// changes to apply.
type Snapshot = (Vec<Shape>, String);
type Shape = (String, String, String, bool);

/// Why sharing can't start yet, naming the folder, or None if it can.
/// `kept` are folders already shared, which keep their password if none is typed.
fn problem(rows: &[Row], kept: &[String], port: &str) -> Option<String> {
    if rows.is_empty() {
        return Some("Add a folder to share.".into());
    }
    let mut names: Vec<String> = Vec::new();
    for r in rows {
        let name = r.name.get().trim().to_string();
        if name.is_empty() {
            return Some("Give every folder a name others will see.".into());
        }
        let label = format!("\u{201c}{name}\u{201d}");
        if r.folder.get().trim().is_empty() {
            return Some(format!("{label} needs a folder. Use Browse to pick one."));
        }
        let typed = r.password.with(|p| p.chars().count());
        let keeps = typed == 0 && kept.contains(&r.share_id.get());
        if !keeps {
            if typed == 0 {
                return Some(format!("{label} needs a password."));
            }
            if typed < MIN_PASSWORD {
                return Some(format!("The password for {label} needs {MIN_PASSWORD} or more characters."));
            }
            if typed > MAX_PASSWORD {
                return Some(format!("The password for {label} is too long ({MAX_PASSWORD} characters at most)."));
            }
        }
        let lower = name.to_lowercase();
        if names.contains(&lower) {
            return Some(format!("Two folders are called {label}. Each needs its own name."));
        }
        names.push(lower);
    }
    match port.trim().parse::<u16>() {
        Ok(p) if p > 0 => None,
        _ => Some("The port must be a number from 1 to 65535 (open Advanced).".into()),
    }
}

#[component]
pub fn SharePage(status: RwSignal<ServerStatus>) -> impl IntoView {
    let rows = RwSignal::new(Vec::<Row>::new());
    let next_id = StoredValue::new(0usize);
    let add_row = move |share_id: String, name: String, folder: String, inbox: bool| {
        let id = next_id.get_value();
        next_id.set_value(id + 1);
        let row = Row::new(id, share_id, name, folder, inbox);
        rows.update(|r| r.push(row));
        row
    };
    // A new folder gets its id (and so its colour) from the backend.
    let add_new = move || {
        spawn_local(async move {
            let share_id = call::<String>("new_share_id", NoArgs {}).await.unwrap_or_default();
            add_row(share_id, String::new(), String::new(), false);
        });
    };
    let port = RwSignal::new("7878".to_string());
    let show_port = RwSignal::new(false);
    let error = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let snapshot = RwSignal::new(None::<Snapshot>);
    let take_snapshot = move || {
        let shapes = rows.get_untracked().into_iter().map(|r| r.shape()).collect();
        snapshot.set(Some((shapes, port.get_untracked().trim().to_string())));
    };

    // Folders and names from last time (passwords are never saved).
    spawn_local(async move {
        let saved: Vec<SavedShare> = call("saved_shares", NoArgs {}).await.unwrap_or_default();
        for s in saved {
            add_row(s.id, s.name, s.folder, s.inbox);
        }
        if let Ok(s) = call::<ServerStatus>("server_status", NoArgs {}).await {
            if s.running {
                port.set(s.port.to_string());
                take_snapshot();
            }
            status.set(s);
        }
    });

    let running = move || status.with(|s| s.running);
    // Folders being shared right now: they keep their password on Apply.
    let kept = move || -> Vec<String> {
        status.with(|s| if s.running { s.shares.iter().map(|f| f.id.clone()).collect() } else { Vec::new() })
    };
    let blocked = Memo::new(move |_| problem(&rows.get(), &kept(), &port.get()));
    let dirty = move || {
        if !running() {
            return false;
        }
        let list = rows.get();
        let now: Vec<_> = list.iter().map(|r| r.shape()).collect();
        let typed = list.iter().any(|r| r.password.with(|p| !p.is_empty()));
        typed || snapshot.with(|s| s.as_ref().map_or(true, |(shapes, p)| *shapes != now || *p != port.get().trim()))
    };

    let start = move || {
        if blocked.get_untracked().is_some() || busy.get_untracked() {
            return;
        }
        error.set(String::new());
        let list = rows.get_untracked();
        let shares: Vec<ShareInput> = list
            .iter()
            .map(|r| ShareInput {
                id: r.share_id.get_untracked(),
                name: r.name.get_untracked().trim().to_string(),
                folder: r.folder.get_untracked().trim().to_string(),
                password: r.password.get_untracked(),
                inbox: r.inbox.get_untracked(),
            })
            .collect();
        let port_no: u16 = port.get_untracked().trim().parse().unwrap_or(7878);
        busy.set(true);
        spawn_local(async move {
            match call::<ServerStatus>("start_server", StartArgs { shares, port: port_no }).await {
                Ok(s) => {
                    // The backend keeps only the Argon2 hash; forget the text.
                    for r in &list {
                        r.password.set(String::new());
                        r.editing.set(false);
                    }
                    // Same order as sent: keep the ids it used (it replaces a
                    // missing or repeated one), so colours match other devices.
                    for (r, f) in list.iter().zip(&s.shares) {
                        r.share_id.set(f.id.clone());
                    }
                    port.set(s.port.to_string());
                    status.set(s);
                    take_snapshot();
                }
                Err(e) => {
                    error.set(e);
                    if let Ok(s) = call::<ServerStatus>("server_status", NoArgs {}).await {
                        status.set(s);
                    }
                }
            }
            busy.set(false);
        });
    };

    let stop = move || {
        spawn_local(async move {
            if let Ok(s) = call::<ServerStatus>("stop_server", NoArgs {}).await {
                status.set(s);
                snapshot.set(None);
                rows.with_untracked(|list| list.iter().for_each(|r| r.editing.set(false)));
            }
        });
    };

    // Who's here: read from this PC's own backend every few seconds while
    // sharing (a local command; nothing is asked of other devices).
    let visitors = RwSignal::new(Vec::<Visitor>::new());
    let received = RwSignal::new(Vec::<Received>::new());
    let refresh = move || {
        if status.with_untracked(|s| s.running) {
            spawn_local(async move {
                if let Ok(v) = call::<Vec<Visitor>>("whos_here", NoArgs {}).await {
                    if visitors.with_untracked(|cur| *cur != v) {
                        visitors.set(v);
                    }
                }
                if let Ok(r) = call::<Vec<Received>>("received", NoArgs {}).await {
                    if received.with_untracked(|cur| *cur != r) {
                        received.set(r);
                    }
                }
            });
        } else if !visitors.with_untracked(Vec::is_empty) {
            visitors.set(Vec::new());
            received.set(Vec::new());
        }
    };
    set_interval(refresh, std::time::Duration::from_secs(3));
    // Straight away when sharing turns on (or off), not 3 seconds later.
    Effect::new(move |_| {
        status.with(|s| s.running);
        refresh();
    });

    let takes_files = move || status.with(|s| s.running && s.shares.iter().any(|f| f.inbox));
    let open_inbox = move |_| {
        spawn_local(async move {
            let path = call::<String>("inbox_folder", NoArgs {}).await.unwrap_or_default();
            if let Err(e) = call::<()>("open_folder", PathArgs { path }).await {
                error.set(e);
            }
        });
    };
    let settings = RwSignal::new(None::<Settings>);
    spawn_local(async move { settings.set(call("settings", NoArgs {}).await.ok()) });
    let set_awake = move |on: bool| {
        settings.set(Some(Settings { keep_awake: on }));
        spawn_local(async move {
            if let Err(e) = call::<()>("change_settings", SettingsArgs { settings: Settings { keep_awake: on } }).await {
                error.set(e);
            }
        });
    };

    // The switch's knob squashes as it moves, but only once the user has
    // used it (not when the page first draws).
    let animate = RwSignal::new(false);
    // Turning sharing off is press and hold, on the switch too.
    let off_hold = Hold::new(move || {
        animate.set(true);
        stop();
    });
    // The click that ends a press on the switch must not turn sharing on again.
    let skip_click = StoredValue::new(false);
    let held_by_key = StoredValue::new(false);

    let folder_count = move || {
        status.with(|s| match s.shares.len() {
            1 => "1 folder, ready for friends".to_string(),
            n => format!("{n} folders, ready for friends"),
        })
    };

    view! {
        <section class="hero" class:on=running>
            <div class="switch-col">
                <button class="switch" role="switch" aria-label="Sharing"
                    class:anim=move || animate.get()
                    class:hold=running
                    class:holding=move || off_hold.holding.get()
                    aria-checked=move || running().to_string()
                    disabled=move || busy.get() || (!running() && blocked.get().is_some())
                    title=move || if running() { String::from("Press and hold to stop sharing") } else { blocked.get().unwrap_or_else(|| "Start sharing".into()) }
                    on:pointerdown=move |ev| if running() && ev.button() == 0 {
                        skip_click.set_value(true);
                        off_hold.start();
                    }
                    on:pointerup=move |_| off_hold.stop()
                    on:pointerleave=move |_| off_hold.stop()
                    on:pointercancel=move |_| off_hold.stop()
                    on:blur=move |_| off_hold.stop()
                    on:contextmenu=|ev| ev.prevent_default()
                    on:keydown=move |ev| if running() && off_hold.key_down(&ev) { held_by_key.set_value(true) }
                    on:keyup=move |ev| if held_by_key.get_value() {
                        held_by_key.set_value(false);
                        off_hold.key_up(&ev);
                    }
                    on:click=move |_| {
                        if skip_click.get_value() {
                            skip_click.set_value(false);
                        } else if !running() {
                            animate.set(true);
                            start();
                        }
                    }>
                    <span class="hold-fill" aria-hidden="true"></span>
                    <span class="knob"></span>
                </button>
                <span class="switch-label" aria-live="polite">
                    {move || if busy.get() {
                        "Starting…"
                    } else if off_hold.holding.get() {
                        "Keep holding to stop…"
                    } else if running() {
                        "Sharing is on"
                    } else {
                        "Sharing is off"
                    }}
                </span>
            </div>

            <div class="hero-main">
                <Show
                    when=running
                    fallback=|| view! {
                        <h1>"Share folders"</h1>
                        <p class="lead">"Pick folders on this PC and give each one a password. Tell people the password in person; the app never sends it."</p>
                        <p class="hint">"Turn sharing on to show this PC's address, fingerprint and QR code."</p>
                    }
                >
                    <h1>{folder_count}</h1>
                    <div class="addr-row">
                        <div class="addr">
                            {move || {
                                let s = status.get();
                                if s.addresses.is_empty() {
                                    view! { <div class="muted">{format!("Port {}. Run ipconfig to find this PC's address.", s.port)}</div> }.into_any()
                                } else {
                                    s.addresses.into_iter().map(|a| view! { <div>{a}</div> }).collect_view().into_any()
                                }
                            }}
                        </div>
                        <p class="hint">"Tell friends this address, or let their phone scan the code."</p>
                    </div>
                    <div class="fp-block">
                        <Fingerprint fp=Signal::derive(move || status.with(|s| s.fingerprint.clone())) />
                        <p class="hint">"The fingerprint. Other devices show this same grid when they connect; it should match tile for tile."</p>
                    </div>
                </Show>
            </div>

            {move || status.with(|s| if s.running { s.qr.clone() } else { None }).map(|qr| view! {
                <img class="qr" src=qr alt="QR code with this PC's addresses and fingerprint, never a password. Phones scan it with R3-Drive." />
            })}
        </section>

        <div class="shelf-head">
            <h2>"Folders on the shelf"</h2>
            <button class="btn" on:click=move |_| add_new()>
                <Icon d=icons::PLUS />"Add a folder"
            </button>
        </div>

        <Show
            when=move || !rows.with(|r| r.is_empty())
            fallback=move || view! {
                <button class="folder empty-folder" on:click=move |_| add_new()>
                    <span class="folder-tab" aria-hidden="true"></span>
                    <span class="folder-body">
                        <Icon d=icons::PLUS />
                        <span class="folder-name">"Add a folder"</span>
                        <span class="folder-meta">"Pick a folder on this PC to share with friends."</span>
                    </span>
                </button>
            }
        >
            <div class="shelf">
                <For each=move || rows.get() key=|r| r.id children=move |r| view! {
                    <FolderCard r=r rows=rows status=status visitors=visitors error=error />
                } />
            </div>
        </Show>

        <Show when=running>
            <section class="here" aria-labelledby="here-title">
                <h2 id="here-title">"Who's here"</h2>
                {move || {
                    let list = visitors.get();
                    if list.is_empty() {
                        return view! { <p class="here-empty">"Nobody right now. Devices show up here while they use a folder."</p> }.into_any();
                    }
                    view! {
                        <ul class="here-list">
                            {list.into_iter().map(|v| view! {
                                <li class="here-row">
                                    <span class="live-dot" aria-hidden="true"></span>
                                    <span class="mono ip">{v.ip.clone()}</span>
                                    <span class="what">{doing_text(&v)}</span>
                                    <span class="when">{ago(v.idle_secs)}</span>
                                </li>
                            }).collect_view()}
                        </ul>
                    }.into_any()
                }}
            </section>
        </Show>

        <Show when=takes_files>
            <section class="here" aria-labelledby="got-title">
                <div class="shelf-head">
                    <h2 id="got-title">"Files friends sent"</h2>
                    <button class="btn small" on:click=open_inbox><Icon d=icons::FOLDER />"Open folder"</button>
                </div>
                {move || {
                    let list = received.get();
                    if list.is_empty() {
                        return view! { <p class="here-empty">"Nothing yet. Files show up here when they arrive."</p> }.into_any();
                    }
                    view! {
                        <ul class="here-list">
                            {list.into_iter().map(|f| view! {
                                <li class="here-row">
                                    <span class="mono ip">{f.from}</span>
                                    <span class="what" title=f.name.clone()>{f.name.clone()}</span>
                                    <span class="when">{human(f.size)}", "{when(Some(f.at))}</span>
                                </li>
                            }).collect_view()}
                        </ul>
                    }.into_any()
                }}
            </section>
        </Show>

        <div class="share-foot">
            <div class="adv">
                <button class="text-btn" aria-expanded=move || show_port.get().to_string()
                    on:click=move |_| show_port.update(|v| *v = !*v)>
                    {move || format!("Advanced: port {}", port.get().trim())}
                </button>
                <Show when=move || show_port.get()>
                    <label class="port">
                        "Port"
                        <input type="number" min="1" max="65535" class="mono"
                            prop:value=move || port.get()
                            on:input=move |ev| port.set(event_target_value(&ev)) />
                    </label>
                </Show>
            </div>
            {move || settings.get().map(|s| view! {
                <Check on=s.keep_awake label="Keep this PC awake while sharing" on_change=Callback::new(set_awake) />
            })}
            <p class="why" aria-live="polite">{move || if busy.get() { None } else { blocked.get() }}</p>
            <div class="foot-keys">
                <Show
                    when=running
                    fallback=move || view! {
                        <button class="btn primary big" disabled=move || busy.get() || blocked.get().is_some()
                            on:click=move |_| start()>
                            {move || if busy.get() { "Starting…" } else { "Start sharing" }}
                        </button>
                    }
                >
                    <Show when=dirty>
                        <button class="btn save big" disabled=move || busy.get() || blocked.get().is_some()
                            on:click=move |_| start()>
                            {move || if busy.get() { "Applying…" } else { "Apply changes" }}
                        </button>
                    </Show>
                    <HoldButton class="btn primary big" label="Hold to stop sharing"
                        on_done=Callback::new(move |_| { animate.set(true); stop(); }) />
                </Show>
            </div>
        </div>
        <p class="error" role="alert">{move || error.get()}</p>
    }
}

/// A box to tick, with its text.
#[component]
fn Check(#[prop(into)] on: Signal<bool>, label: &'static str, on_change: Callback<bool>) -> impl IntoView {
    view! {
        <button type="button" class="check" role="checkbox" aria-checked=move || on.get().to_string()
            on:click=move |_| on_change.run(!on.get_untracked())>
            <span class="box" aria-hidden="true"><Icon d=icons::CHECK /></span>
            <span>{label}</span>
        </button>
    }
}

/// One folder on the shelf. While shared it shows what friends get; to add or
/// change one it opens into a form on the folder itself.
#[component]
fn FolderCard(
    r: Row,
    rows: RwSignal<Vec<Row>>,
    status: RwSignal<ServerStatus>,
    visitors: RwSignal<Vec<Visitor>>,
    error: RwSignal<String>,
) -> impl IntoView {
    let shared = move || status.with(|s| s.running && s.shares.iter().any(|f| f.id == r.share_id.get()));
    let as_form = move || !shared() || r.editing.get();
    let class = move || {
        format!("folder {} {}", folder_class(&r.share_id.get()), if as_form() { "form" } else { "card" })
    };
    let label = move || {
        let n = r.name.get();
        if n.trim().is_empty() { "this folder".to_string() } else { n }
    };

    let browse = move |_| {
        spawn_local(async move {
            match call::<Option<String>>("pick_folder", TitleArgs { title: "Choose a folder to share".into() }).await {
                Ok(Some(f)) => {
                    r.folder.set(f);
                    r.default_name();
                }
                Ok(None) => {}
                Err(e) => error.set(e),
            }
        });
    };
    let remove = move || rows.update(|v| v.retain(|x| x.id != r.id));
    // Devices in this folder right now.
    let watching = move || {
        let id = r.share_id.get();
        visitors.with(|list| {
            let mut ips: Vec<&str> = list.iter().filter(|v| v.share_id == id).map(|v| v.ip.as_str()).collect();
            ips.sort_unstable();
            ips.dedup();
            ips.len()
        })
    };
    let placeholder = Signal::derive(move || {
        if shared() { "New password (optional)".to_string() } else { "Password, 6+ characters".to_string() }
    });

    view! {
        <article class=class>
            <span class="folder-tab" aria-hidden="true"></span>
            <div class="folder-body">
                <Show
                    when=as_form
                    fallback=move || view! {
                        <div class="folder-top">
                            <span class="folder-name">{move || r.name.get()}</span>
                            <button class="icon-btn small" title="Change this folder" aria-label=move || format!("Change {}", label())
                                on:click=move |_| r.editing.set(true)>
                                <Icon d=icons::EDIT />
                            </button>
                        </div>
                        <span class="folder-path mono" title=move || r.folder.get()>{move || middle_ellipsis(&r.folder.get(), 34)}</span>
                        <div class="folder-meta">
                            <span>{move || if r.password.with(|p| p.is_empty()) { "Password set" } else { "New password, not applied yet" }}</span>
                            <Show when=move || r.inbox.get()>
                                <span>"Takes files"</span>
                            </Show>
                            <Show when=move || { watching() > 0 }>
                                <span class="watching">{move || format!("{} watching", watching())}</span>
                            </Show>
                        </div>
                    }
                >
                    <div class="ff-row">
                        <input class="f-name" placeholder="Name others will see" maxlength="64" aria-label="Name others will see"
                            prop:value=move || r.name.get()
                            on:input=move |ev| {
                                let v = event_target_value(&ev);
                                r.name_touched.set(!v.trim().is_empty());
                                r.name.set(v);
                            } />
                        // Removing a folder others may be using needs a press and hold.
                        {move || if shared() {
                            view! {
                                <HoldButton class="icon-btn small" icon=icons::CLOSE label=format!("Remove {}", label())
                                    on_done=Callback::new(move |_| remove()) />
                            }.into_any()
                        } else {
                            view! {
                                <button class="icon-btn small" title="Remove this folder" aria-label=format!("Remove {}", label())
                                    on:click=move |_| remove()>
                                    <Icon d=icons::CLOSE />
                                </button>
                            }.into_any()
                        }}
                    </div>
                    <div class="ff-row">
                        <input class="f-folder mono" placeholder="Folder, e.g. D:\\Movies" spellcheck="false" aria-label="Folder on this PC"
                            title=move || r.folder.get()
                            prop:value=move || r.folder.get()
                            on:input=move |ev| r.folder.set(clean_path(&event_target_value(&ev)))
                            on:change=move |_| r.default_name() />
                        <button class="btn small" on:click=browse>"Browse…"</button>
                    </div>
                    <PasswordInput value=r.password placeholder=placeholder label="Password for this folder" autocomplete="new-password" />
                    <Check on=r.inbox label="Friends can send files to this PC" on_change=Callback::new(move |v| r.inbox.set(v)) />
                    <Show when=move || shared() && r.editing.get()>
                        <button class="text-btn small done" on:click=move |_| r.editing.set(false)>"Done"</button>
                    </Show>
                </Show>
            </div>
        </article>
    }
}

/// "Looking in Movies › Marvel", "Opened Thunderbolts.mkv in Movies".
fn doing_text(v: &Visitor) -> String {
    match &v.doing {
        Doing::Browsing { path } if path.is_empty() => format!("Looking in {}", v.share),
        Doing::Browsing { path } => format!("Looking in {} › {}", v.share, path.replace('/', " › ")),
        Doing::File { name } => format!("Opened {name} in {}", v.share),
        Doing::Sending { name } => format!("Sending you {name}"),
    }
}

/// How long ago a device last did something.
fn ago(secs: u64) -> String {
    match secs {
        0..=14 => "now".into(),
        15..=59 => format!("{secs} s ago"),
        _ => "1 min ago".into(),
    }
}
