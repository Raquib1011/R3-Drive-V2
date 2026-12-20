//! "Share folders": pick folders, set passwords, start the server, and show
//! the address, fingerprint and QR code other PCs need.

use leptos::{prelude::*, task::spawn_local};

use crate::{
    api::{call, NoArgs, SavedShare, ServerStatus, ShareInput, StartArgs, TitleArgs},
    util::{clean_path, folder_class, icons, Empty, Fingerprint, Icon},
};

/// One folder row. All fields are signals so the inputs stay in sync.
#[derive(Clone, Copy)]
struct Row {
    id: usize,
    /// The share's id, kept between runs: it picks the folder's colour.
    share_id: RwSignal<String>,
    name: RwSignal<String>,
    folder: RwSignal<String>,
    password: RwSignal<String>,
    /// The user typed a name, so don't overwrite it from the folder.
    name_touched: RwSignal<bool>,
}

impl Row {
    fn new(id: usize, share_id: String, name: String, folder: String) -> Self {
        Self {
            id,
            share_id: RwSignal::new(share_id),
            name_touched: RwSignal::new(!name.is_empty()),
            name: RwSignal::new(name),
            folder: RwSignal::new(folder),
            password: RwSignal::new(String::new()),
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
}

#[component]
pub fn SharePage(status: RwSignal<ServerStatus>) -> impl IntoView {
    let rows = RwSignal::new(Vec::<Row>::new());
    let next_id = StoredValue::new(0usize);
    let add_row = move |share_id: String, name: String, folder: String| {
        let id = next_id.get_value();
        next_id.set_value(id + 1);
        rows.update(|r| r.push(Row::new(id, share_id, name, folder)));
    };
    // A new folder gets its id (and so its colour) from the backend.
    let add_new = move || {
        spawn_local(async move {
            let share_id = call::<String>("new_share_id", NoArgs {}).await.unwrap_or_default();
            add_row(share_id, String::new(), String::new());
        });
    };
    let port = RwSignal::new("7878".to_string());
    let error = RwSignal::new(String::new());
    let busy = RwSignal::new(false);

    // Folders and names from last time (passwords are never saved).
    spawn_local(async move {
        let saved: Vec<SavedShare> = call("saved_shares", NoArgs {}).await.unwrap_or_default();
        if saved.is_empty() {
            add_new();
        } else {
            for s in saved {
                add_row(s.id, s.name, s.folder);
            }
        }
        if let Ok(s) = call::<ServerStatus>("server_status", NoArgs {}).await {
            status.set(s);
        }
    });

    let start = move |_| {
        error.set(String::new());
        let list = rows.get_untracked();
        let shares: Vec<ShareInput> = list
            .iter()
            .map(|r| ShareInput {
                id: r.share_id.get_untracked(),
                name: r.name.get_untracked().trim().to_string(),
                folder: r.folder.get_untracked(),
                password: r.password.get_untracked(),
            })
            .collect();
        if shares.is_empty() || shares.iter().any(|s| s.name.is_empty() || s.folder.is_empty() || s.password.is_empty()) {
            error.set("Each folder needs a name, a folder path and a password.".into());
            return;
        }
        let port: u16 = port.get_untracked().trim().parse().unwrap_or(7878);
        busy.set(true);
        spawn_local(async move {
            match call::<ServerStatus>("start_server", StartArgs { shares, port }).await {
                Ok(s) => {
                    // The backend keeps only the Argon2 hash; forget the text.
                    for r in &list {
                        r.password.set(String::new());
                    }
                    // Same order as sent: keep the ids it used (it replaces a
                    // missing or repeated one), so colours match other devices.
                    for (r, f) in list.iter().zip(&s.shares) {
                        r.share_id.set(f.id.clone());
                    }
                    status.set(s);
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

    let stop = move |_| {
        spawn_local(async move {
            if let Ok(s) = call::<ServerStatus>("stop_server", NoArgs {}).await {
                status.set(s);
            }
        });
    };

    let running = move || status.with(|s| s.running);

    view! {
        <header class="page-head">
            <h1>"Share folders"</h1>
            <p>"Pick folders on this PC and give each one a password. Tell people the password in person; the app never sends it."</p>
        </header>

        <div class="share-grid">
            <div class="pane">
                <For each=move || rows.get() key=|r| r.id children=move |r| view! { <ShareRow r=r rows=rows error=error /> } />
                <button class="text-btn" on:click=move |_| add_new()>
                    <Icon d=icons::PLUS />
                    "Add another folder"
                </button>
                <div class="actions">
                    <label class="port">
                        "Port"
                        <input type="number" min="1" max="65535"
                            prop:value=move || port.get()
                            on:input=move |ev| port.set(event_target_value(&ev)) />
                    </label>
                    <Show when=running>
                        <button class="btn danger" on:click=stop>"Stop sharing"</button>
                    </Show>
                    <button class="btn primary" disabled=move || busy.get() on:click=start>
                        {move || if busy.get() { "Starting…" } else if running() { "Apply changes" } else { "Start sharing" }}
                    </button>
                </div>
                <p class="error" role="alert">{move || error.get()}</p>
            </div>

            <div class="pane live">
                <Show
                    when=running
                    fallback=|| view! {
                        <Empty icon=icons::SIGNAL text="When you start sharing, the address and fingerprint other PCs need will show up here." />
                    }
                >
                    <LiveStatus status=status />
                </Show>
            </div>
        </div>
    }
}

#[component]
fn ShareRow(r: Row, rows: RwSignal<Vec<Row>>, error: RwSignal<String>) -> impl IntoView {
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

    view! {
        <div class=move || format!("share-row {}", folder_class(&r.share_id.get()))>
            <span class="share-swatch" aria-hidden="true"></span>
            <input class="f-name" placeholder="Name others will see" maxlength="64" aria-label="Share name"
                prop:value=move || r.name.get()
                on:input=move |ev| {
                    let v = event_target_value(&ev);
                    r.name_touched.set(!v.trim().is_empty());
                    r.name.set(v);
                } />
            <input class="f-pw" type="password" placeholder="Password, 6+ characters" autocomplete="new-password" aria-label="Share password"
                prop:value=move || r.password.get()
                on:input=move |ev| r.password.set(event_target_value(&ev)) />
            <button class="icon-btn f-rm" title="Remove this folder" aria-label="Remove this folder"
                on:click=move |_| rows.update(|v| v.retain(|x| x.id != r.id))>
                <Icon d=icons::CLOSE />
            </button>
            <input class="f-folder" placeholder="Folder, e.g. D:\\Movies" spellcheck="false" aria-label="Folder path"
                prop:value=move || r.folder.get()
                on:input=move |ev| r.folder.set(clean_path(&event_target_value(&ev)))
                on:change=move |_| r.default_name() />
            <button class="btn small f-pick" on:click=browse>"Browse…"</button>
        </div>
    }
}

#[component]
fn LiveStatus(status: RwSignal<ServerStatus>) -> impl IntoView {
    let fp = Signal::derive(move || status.with(|s| s.fingerprint.clone()));
    view! {
        <div class="live-head">
            <span class="live-pill"><span class="dot"></span>"Sharing"</span>
            <span class="live-shares">
                {move || status.with(|s| s.shares.iter().map(|f| view! {
                    <span class=format!("chip {}", folder_class(&f.id))>{f.name.clone()}</span>
                }).collect_view())}
            </span>
        </div>

        <h2>"Address"</h2>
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

        <h2>"Fingerprint"</h2>
        <p class="hint">"The other PC shows the same grid when it connects. Check they match before trusting."</p>
        <Fingerprint fp=fp />

        {move || status.with(|s| s.qr.clone()).map(|qr| view! {
            <div class="qr-row">
                <img src=qr alt="QR code with this PC's address and fingerprint" />
                <p class="hint">"Phones: tap Scan QR code in the R3-Drive app. It opens this PC and lists every folder shared here; each still needs its own password. The code holds only this PC's addresses and fingerprint, never a password."</p>
            </div>
        })}
    }
}
