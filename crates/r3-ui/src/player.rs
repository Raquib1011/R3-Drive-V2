//! The PC's player: plays in the window, goes on to the next episode or
//! song, shows subtitle files, and continues where a film was left. The
//! phone has its own (PlayerActivity.kt).

use leptos::{ev::KeyboardEvent, html, prelude::*, task::spawn_local};
use wasm_bindgen::JsCast;

use crate::{
    api::{call, ConnPathArgs, PlayItem, TextFile, WatchedArgs},
    library::Library,
    subs,
    util::{clock_long, icons, Icon, Kind},
};

/// What is in the player: a list, and which of it.
#[derive(Clone, PartialEq)]
pub struct Playing {
    pub conn: u64,
    pub items: Vec<PlayItem>,
    pub at: usize,
}

#[component]
pub fn Player(lib: Library) -> impl IntoView {
    move || lib.player.get().map(|p| view! { <PlayerBox lib=lib p=p /> })
}

/// Seconds of playing between two notes of how far it got.
const NOTE_EVERY: f64 = 10.0;

#[component]
fn PlayerBox(lib: Library, p: Playing) -> impl IntoView {
    let conn_id = p.conn;
    let count = p.items.len();
    let items = StoredValue::new(p.items);
    let at = RwSignal::new(p.at);
    let src = RwSignal::new(String::new());
    let video: NodeRef<html::Video> = NodeRef::new();
    let problem = RwSignal::new(String::new());
    let copied = RwSignal::new("Copy stream link");
    // Continue there once the film's length is known.
    let start = StoredValue::new(0.0f64);
    let continued = RwSignal::new(None::<f64>);
    let noted = StoredValue::new(0.0f64);

    let item = move |i: usize| items.with_value(|v| v.get(i).cloned());
    let name_of = move |i: usize| item(i).map(|x| x.path.rsplit('/').next().unwrap_or_default().to_string()).unwrap_or_default();

    let note = move || {
        let (Some(v), Some(x)) = (video.get_untracked(), item(at.get_untracked())) else { return };
        let (pos, dur) = (v.current_time(), v.duration());
        if !dur.is_finite() || src.with_untracked(String::is_empty) || start.get_value() > 0.0 {
            return;
        }
        noted.set_value(pos);
        spawn_local(async move {
            let _ = call::<()>("watched", WatchedArgs { conn_id, path: x.path, pos, dur }).await;
        });
    };
    let go = move |i: usize| {
        if i < count {
            note();
            at.set(i);
        }
    };
    let close = move || {
        note();
        lib.player.set(None);
        // Once the last note has arrived.
        set_timeout(move || lib.refresh_watch(), std::time::Duration::from_millis(200));
    };

    // A new film or song: its link, where it was left, and its subtitles.
    Effect::new(move |_| {
        let i = at.get();
        let Some(x) = item(i) else { return };
        src.set(String::new());
        problem.set(String::new());
        copied.set("Copy stream link");
        continued.set(None);
        noted.set_value(0.0);
        start.set_value(lib.watch.with_untracked(|w| w.get(&x.path).filter(|w| !w.finished()).map_or(0.0, |w| w.pos)));
        if let Some(v) = video.get_untracked() {
            hide_subtitles(&v);
        }
        spawn_local(async move {
            match call::<String>("stream_url", ConnPathArgs { conn_id, path: x.path }).await {
                Ok(url) if at.try_get_untracked() == Some(i) => src.set(url),
                Ok(_) => return,
                Err(e) => return problem.set(e),
            }
            for (n, s) in x.subs.into_iter().enumerate() {
                let Ok(file) = call::<TextFile>("read_text", ConnPathArgs { conn_id, path: s.path }).await else { continue };
                if at.try_get_untracked() != Some(i) {
                    return;
                }
                if let Some(v) = video.get_untracked() {
                    add_subtitles(&v, &s.label, &s.lang, &subs::parse(&file.text), n == 0);
                }
            }
        });
    });
    // The keyboard goes to the player: space pauses, arrows seek.
    Effect::new(move |_| {
        if let Some(v) = video.get() {
            let _ = v.focus();
        }
    });

    let loaded = move |_| {
        let from = start.get_value();
        start.set_value(0.0);
        if let Some(v) = video.get_untracked().filter(|v| from > 0.0 && from < v.duration()) {
            v.set_current_time(from);
            continued.set(Some(from));
        }
    };
    let start_over = move |_| {
        continued.set(None);
        if let Some(v) = video.get_untracked() {
            v.set_current_time(0.0);
            let _ = v.focus();
        }
    };
    let copy = move |_| {
        let url = src.get_untracked();
        spawn_local(async move {
            let ok = match web_sys::window() {
                Some(w) => wasm_bindgen_futures::JsFuture::from(w.navigator().clipboard().write_text(&url)).await.is_ok(),
                None => false,
            };
            copied.set(if ok { "Copied" } else { "Couldn't copy" });
        });
    };
    let elsewhere = move |_| {
        if let Some(v) = video.get_untracked() {
            let _ = v.pause();
        }
        if let Some(x) = item(at.get_untracked()) {
            lib.open_elsewhere(x.path);
        }
    };

    let next_title = move || {
        let i = at.get() + 1;
        if i < count { format!("Next (N): {}", name_of(i)) } else { "Next".to_string() }
    };

    view! {
        <div class="overlay" on:keydown=move |ev: KeyboardEvent| match ev.key().as_str() {
            "Escape" => close(),
            "n" | "N" => go(at.get_untracked() + 1),
            "p" | "P" => if let Some(i) = at.get_untracked().checked_sub(1) { go(i) },
            _ => {}
        }>
            <div class="dialog wide" role="dialog" aria-modal="true" aria-labelledby="player-title">
                <div class="dlg-head">
                    <h2 id="player-title" title=move || name_of(at.get())>{move || name_of(at.get())}</h2>
                    <div class="dlg-head-acts">
                        <Show when=move || { count > 1 }>
                            <button class="icon-btn" title="Previous (P)" aria-label="Previous" disabled=move || at.get() == 0
                                on:click=move |_| if let Some(i) = at.get_untracked().checked_sub(1) { go(i) }>
                                <Icon d=icons::PREVIOUS />
                            </button>
                            <button class="icon-btn" aria-label="Next" disabled=move || { at.get() + 1 >= count }
                                title=next_title
                                on:click=move |_| go(at.get_untracked() + 1)>
                                <Icon d=icons::NEXT />
                            </button>
                        </Show>
                        <button class="icon-btn" title="Close" aria-label="Close player" on:click=move |_| close()>
                            <Icon d=icons::CLOSE />
                        </button>
                    </div>
                </div>
                <video node_ref=video controls=true autoplay=true tabindex="0"
                    class:music=move || Kind::of(&name_of(at.get()), false) == Kind::Audio
                    src=move || Some(src.get()).filter(|s| !s.is_empty())
                    on:loadedmetadata=loaded
                    on:timeupdate=move |_| if let Some(v) = video.get_untracked() {
                        if (v.current_time() - noted.get_value()).abs() >= NOTE_EVERY && !v.paused() { note() }
                    }
                    on:pause=move |_| note()
                    on:ended=move |_| {
                        note();
                        let i = at.get_untracked();
                        if item(i).is_some_and(|x| x.then_next) { at.set(i + 1) }
                    }
                    on:error=move |_| if !src.with_untracked(String::is_empty) {
                        problem.set("This can't be played here. Try another player, or save it.".into())
                    }></video>
                {move || continued.get().map(|from| view! {
                    <p class="player-note" role="status">
                        "Continuing at "<span class="mono">{clock_long(from)}</span>
                        <button class="text-btn" on:click=start_over>"Start over"</button>
                    </p>
                })}
                <p class="error" role="alert">{move || problem.get()}{move || lib.problem.get()}</p>
                <p class="player-hint">
                    {move || if lib.other_player.get() {
                        view! {
                            "No picture or no sound? "
                            <button class="text-btn" on:click=elsewhere>"Open in VLC"</button>
                        }.into_any()
                    } else {
                        view! {
                            "No picture or no sound? Some formats need VLC, a free player. "
                            <button class="text-btn" on:click=copy>{move || copied.get()}</button>
                            " and open it in VLC with Media › Open Network Stream."
                        }.into_any()
                    }}
                </p>
            </div>
        </div>
    }
}

/// The last film's subtitles: emptied and off. (A video element's tracks
/// can't be removed, only used again.)
fn hide_subtitles(v: &web_sys::HtmlVideoElement) {
    let Some(tracks) = v.text_tracks() else { return };
    for i in 0..tracks.length() {
        let Some(t) = tracks.get(i) else { continue };
        t.set_mode(web_sys::TextTrackMode::Hidden);
        while let Some(c) = t.cues().and_then(|c| c.get(0)) {
            if t.remove_cue(&c).is_err() {
                break;
            }
        }
        t.set_mode(web_sys::TextTrackMode::Disabled);
    }
}

fn add_subtitles(v: &web_sys::HtmlVideoElement, label: &str, lang: &str, cues: &[subs::Cue], show: bool) {
    if cues.is_empty() {
        return;
    }
    let old = v.text_tracks().and_then(|l| (0..l.length()).filter_map(|i| l.get(i)).find(|t| t.label() == label));
    let track =
        old.unwrap_or_else(|| v.add_text_track_with_label_and_language(web_sys::TextTrackKind::Subtitles, label, lang));
    track.set_mode(web_sys::TextTrackMode::Hidden);
    for c in cues {
        if let Ok(cue) = web_sys::VttCue::new(c.start, c.end, &c.text) {
            track.add_cue(cue.unchecked_ref());
        }
    }
    track.set_mode(if show { web_sys::TextTrackMode::Showing } else { web_sys::TextTrackMode::Disabled });
}
