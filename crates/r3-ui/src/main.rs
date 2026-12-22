//! R3-Drive's interface, written in Rust with Leptos and compiled to
//! WebAssembly. It runs inside the Tauri window (crates/r3-desktop) and asks
//! that Rust backend to do all networking, encryption and file access.

mod api;
mod connect;
mod library;
mod mobile;
mod player;
mod share;
mod subs;
mod transfers;
mod util;
mod viewer;

use api::ServerStatus;
use connect::{ConnectPage, ConnectRail, Ctx};
use leptos::prelude::*;
use share::SharePage;
use util::{icons, Icon};

#[derive(Clone, Copy, PartialEq)]
pub enum Tab {
    Share,
    Connect,
}

fn main() {
    console_error_panic_hook::set_once();
    leptos::mount::mount_to_body(App);
}

/// Running as the Android app: connect only, with its own touch screens
/// (mobile.rs; style.css: `.m-*`).
pub fn is_mobile() -> bool {
    web_sys::window()
        .and_then(|w| w.navigator().user_agent().ok())
        .is_some_and(|ua| ua.contains("Android"))
}

#[component]
fn App() -> impl IntoView {
    if is_mobile() {
        return view! { <mobile::MobileApp /> }.into_any();
    }
    view! { <DesktopApp /> }.into_any()
}

#[component]
fn DesktopApp() -> impl IntoView {
    let tab = RwSignal::new(Tab::Share);
    let status = RwSignal::new(ServerStatus::default());
    // Connect's state: its PCs and folders show in the rail, its files in the page.
    let ctx = Ctx::new();

    let beacon_text = move || {
        status.with(|s| match (s.running, s.shares.len()) {
            (false, _) => "Not sharing".to_string(),
            (true, 1) => "Sharing 1 folder".to_string(),
            (true, n) => format!("Sharing {n} folders"),
        })
    };

    view! {
        <div class="app">
            <TitleBar />
            <div class="body">
                <nav class="rail" aria-label="Sections">
                    // The labels name the keys when a narrow window shows only icons.
                    <button class="nav" aria-label="Share" title="Share" class:active=move || tab.get() == Tab::Share on:click=move |_| tab.set(Tab::Share)>
                        <Icon d=icons::SHARE />
                        <span>"Share"</span>
                    </button>
                    <button class="nav" aria-label="Connect" title="Connect" class:active=move || tab.get() == Tab::Connect on:click=move |_| tab.set(Tab::Connect)>
                        <Icon d=icons::PC />
                        <span>"Connect"</span>
                    </button>
                    <Show when=move || tab.get() == Tab::Connect fallback=|| view! { <div class="rail-spacer"></div> }>
                        <ConnectRail ctx=ctx />
                    </Show>
                    <button class="beacon" class:on=move || status.with(|s| s.running) title=beacon_text aria-label=beacon_text
                        on:click=move |_| tab.set(Tab::Share)>
                        <span class="dot"></span>
                        <span>{beacon_text}</span>
                    </button>
                </nav>
                <main>
                    <section class="page" class:active=move || tab.get() == Tab::Share>
                        <SharePage status=status />
                    </section>
                    <section class="page" class:active=move || tab.get() == Tab::Connect>
                        <ConnectPage tab=tab ctx=ctx />
                    </section>
                </main>
            </div>
        </div>
    }
}

/// The window has no native frame, so this draws the title bar.
#[component]
fn TitleBar() -> impl IntoView {
    view! {
        <header class="titlebar" data-tauri-drag-region="">
            <div class="brand" data-tauri-drag-region="">
                <span class="logo" data-tauri-drag-region="">"R3"</span>
                <span data-tauri-drag-region="">"R3-Drive"</span>
            </div>
            <div class="winctl">
                <button title="Minimize" aria-label="Minimize" on:click=move |_| api::window_action("minimize")>
                    <svg viewBox="0 0 10 10"><path d="M1 5h8" /></svg>
                </button>
                <button title="Maximize" aria-label="Maximize" on:click=move |_| api::window_action("toggle_maximize")>
                    <svg viewBox="0 0 10 10"><rect x="1.5" y="1.5" width="7" height="7" rx="1" /></svg>
                </button>
                <button class="close" title="Close" aria-label="Close" on:click=move |_| api::window_action("close")>
                    <svg viewBox="0 0 10 10"><path d="M2 2l6 6M8 2l-6 6" /></svg>
                </button>
            </div>
        </header>
    }
}
