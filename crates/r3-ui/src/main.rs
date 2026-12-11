//! R3-Drive's interface, written in Rust with Leptos and compiled to
//! WebAssembly. It runs inside the Tauri window (crates/r3-desktop) and asks
//! that Rust backend to do all networking, encryption and file access.

mod api;
mod connect;
mod share;
mod util;

use api::ServerStatus;
use connect::ConnectPage;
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

/// Running as the Android app. The phone is connect-only for now: no
/// sharing, no title bar, and a touch layout (style.css: `.mobile`).
pub fn is_mobile() -> bool {
    web_sys::window()
        .and_then(|w| w.navigator().user_agent().ok())
        .is_some_and(|ua| ua.contains("Android"))
}

#[component]
fn App() -> impl IntoView {
    if is_mobile() {
        return view! { <MobileApp /> }.into_any();
    }
    view! { <DesktopApp /> }.into_any()
}

/// Phone: one screen, Connect.
#[component]
fn MobileApp() -> impl IntoView {
    let tab = RwSignal::new(Tab::Connect);
    view! {
        <div class="app mobile">
            <header class="mobile-bar">
                <span class="logo">"R3"</span>
                <span>"R3-Drive"</span>
            </header>
            <main>
                <section class="page active">
                    <ConnectPage tab=tab />
                </section>
            </main>
        </div>
    }
}

#[component]
fn DesktopApp() -> impl IntoView {
    let tab = RwSignal::new(Tab::Share);
    let status = RwSignal::new(ServerStatus::default());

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
                    <button class="nav" class:active=move || tab.get() == Tab::Share on:click=move |_| tab.set(Tab::Share)>
                        <Icon d=icons::SHARE />
                        <span>"Share"</span>
                    </button>
                    <button class="nav" class:active=move || tab.get() == Tab::Connect on:click=move |_| tab.set(Tab::Connect)>
                        <Icon d=icons::PC />
                        <span>"Connect"</span>
                    </button>
                    <div class="rail-spacer"></div>
                    <button class="beacon" class:on=move || status.with(|s| s.running) title="Sharing status"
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
                        <ConnectPage tab=tab />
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
