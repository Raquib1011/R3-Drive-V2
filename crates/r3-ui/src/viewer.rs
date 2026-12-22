//! Looking at photos, text and PDFs without saving them. The PC and the
//! phone share it: keys, wheel and mouse, or swiping and pinching.

use leptos::{
    ev::{KeyboardEvent, MouseEvent, PointerEvent, WheelEvent},
    html,
    prelude::*,
    task::spawn_local,
};

use crate::{
    api::{call, ConnPathArgs, PdfInfo, SaveItem, TextFile},
    library::Library,
    util::{icons, join, Icon, ViewAs},
};

/// What is being looked at.
#[derive(Clone, PartialEq)]
pub struct Showing {
    pub conn: u64,
    pub how: ViewAs,
    pub folder: String,
    pub names: Vec<String>,
    pub at: usize,
}

const MAX_ZOOM: f64 = 8.0;

/// Turns the page or the zoom from the keyboard and the keys at the top.
#[derive(Clone, Copy, PartialEq)]
enum Turn {
    Previous,
    Next,
}

#[component]
pub fn Viewer(lib: Library) -> impl IntoView {
    move || lib.viewer.get().map(|s| view! { <ViewerBox lib=lib s=s /> })
}

#[component]
fn ViewerBox(lib: Library, s: Showing) -> impl IntoView {
    let how = s.how;
    let conn_id = s.conn;
    let count = s.names.len();
    let at = RwSignal::new(s.at);
    let zoom = RwSignal::new(1.0f64);
    let page = RwSignal::new(String::new());
    let saved = RwSignal::new(false);
    let (names, folder) = (StoredValue::new(s.names), StoredValue::new(s.folder));
    let name = move || names.with_value(|n| n.get(at.get()).cloned().unwrap_or_default());
    let path = Memo::new(move |_| folder.with_value(|f| join(f, &name())));

    let turn = move |t: Turn| {
        let next = match t {
            Turn::Previous => at.get_untracked().checked_sub(1),
            Turn::Next => Some(at.get_untracked() + 1).filter(|i| *i < count),
        };
        if let Some(i) = next {
            zoom.set(1.0);
            saved.set(false);
            at.set(i);
        }
    };
    let zoom_by = move |f: f64| zoom.update(|z| *z = (*z * f).clamp(if how == ViewAs::Pdf { 0.5 } else { 1.0 }, MAX_ZOOM));
    let close = move || lib.viewer.set(None);
    let save = move || {
        saved.set(true);
        lib.save(vec![SaveItem { path: path.get_untracked(), is_dir: false }], None);
    };

    let frame: NodeRef<html::Div> = NodeRef::new();
    Effect::new(move |_| {
        if let Some(el) = frame.get() {
            let _ = el.focus();
        }
    });
    let on_key = move |ev: KeyboardEvent| {
        match ev.key().as_str() {
            "Escape" => close(),
            "ArrowLeft" if how == ViewAs::Photo => turn(Turn::Previous),
            "ArrowRight" if how == ViewAs::Photo => turn(Turn::Next),
            "+" | "=" if how != ViewAs::Text => zoom_by(1.25),
            "-" if how != ViewAs::Text => zoom_by(0.8),
            "0" if how != ViewAs::Text => zoom.set(1.0),
            "s" | "S" if ev.ctrl_key() => save(),
            _ => return,
        }
        ev.prevent_default();
    };

    view! {
        <div class="viewer" node_ref=frame tabindex="-1" role="dialog" aria-modal="true" aria-label=name on:keydown=on_key>
            <header class="v-bar">
                <div class="v-title">
                    <span class="v-name">{name}</span>
                    <span class="v-where">
                        {move || if how == ViewAs::Photo && count > 1 { format!("{} of {count}", at.get() + 1) } else { page.get() }}
                    </span>
                </div>
                <Show when=move || how != ViewAs::Text>
                    <button class="icon-btn v-zoom" title="Smaller (-)" aria-label="Smaller" on:click=move |_| zoom_by(0.8)><Icon d=icons::MINUS /></button>
                    <button class="icon-btn v-zoom" title="Bigger (+)" aria-label="Bigger" on:click=move |_| zoom_by(1.25)><Icon d=icons::PLUS /></button>
                </Show>
                <button class="btn save v-save" title="Save (Ctrl+S)" disabled=move || saved.get() on:click=move |_| save()>
                    {move || if saved.get() { "Saving" } else { "Save" }}
                </button>
                <button class="icon-btn" title="Close (Esc)" aria-label="Close" on:click=move |_| close()><Icon d=icons::CLOSE /></button>
            </header>
            {match how {
                ViewAs::Photo => view! { <Photo conn_id=conn_id path=path zoom=zoom on_turn=Callback::new(turn) /> }.into_any(),
                ViewAs::Text => view! { <Text conn_id=conn_id path=path /> }.into_any(),
                ViewAs::Pdf => view! { <Pdf conn_id=conn_id path=path zoom=zoom page=page /> }.into_any(),
            }}
            <Show when=move || how == ViewAs::Photo && { count > 1 }>
                <button class="icon-btn v-turn left" aria-label="Previous photo" disabled=move || at.get() == 0
                    on:click=move |_| turn(Turn::Previous)><Icon d=icons::BACK /></button>
                <button class="icon-btn v-turn right" aria-label="Next photo" disabled=move || { at.get() + 1 >= count }
                    on:click=move |_| turn(Turn::Next)><Icon d=icons::FORWARD /></button>
            </Show>
        </div>
    }
}

#[component]
fn Waiting(what: &'static str) -> impl IntoView {
    view! { <p class="v-msg" role="status"><span class="m-spinner" aria-hidden="true"></span>{what}</p> }
}

// ---------- photos ----------

#[component]
fn Photo(conn_id: u64, path: Memo<String>, zoom: RwSignal<f64>, on_turn: Callback<Turn>) -> impl IntoView {
    let src = RwSignal::new(String::new());
    let ready = RwSignal::new(false);
    let problem = RwSignal::new(String::new());
    // How far the photo is moved from the middle.
    let pan = RwSignal::new((0.0f64, 0.0f64));
    let stage: NodeRef<html::Div> = NodeRef::new();
    // Fingers (or the mouse button) down, and how far a swipe has gone.
    let fingers = StoredValue::new(Vec::<(i32, f64, f64)>::new());
    let swipe = StoredValue::new((0.0f64, 0.0f64));

    Effect::new(move |_| {
        let wanted = path.get();
        src.set(String::new());
        ready.set(false);
        problem.set(String::new());
        pan.set((0.0, 0.0));
        spawn_local(async move {
            let got = call::<String>("picture", ConnPathArgs { conn_id, path: wanted.clone() }).await;
            if path.try_get_untracked().as_ref() != Some(&wanted) {
                return;
            }
            match got {
                Ok(url) => src.set(url),
                Err(e) => problem.set(e),
            }
        });
    });

    // Half the size of the stage, and a point measured from its middle.
    let half = move || stage.get_untracked().map_or((1.0, 1.0), |s| (s.client_width() as f64 / 2.0, s.client_height() as f64 / 2.0));
    let from_middle = move |x: f64, y: f64| {
        let r = stage.get_untracked().map(|s| s.get_bounding_client_rect());
        r.map_or((0.0, 0.0), |r| (x - r.left() - r.width() / 2.0, y - r.top() - r.height() / 2.0))
    };
    let keep_inside = move |z: f64, (x, y): (f64, f64)| {
        let (w, h) = half();
        ((x).clamp(-w * (z - 1.0), w * (z - 1.0)), (y).clamp(-h * (z - 1.0), h * (z - 1.0)))
    };
    // Zooms so that what is under the point stays there.
    let zoom_at = move |z: f64, (px, py): (f64, f64)| {
        let (old, z) = (zoom.get_untracked(), z.clamp(1.0, MAX_ZOOM));
        let (x, y) = pan.get_untracked();
        pan.set(keep_inside(z, (px - (px - x) * z / old, py - (py - y) * z / old)));
        zoom.set(z);
    };
    // The keys at the top change only the zoom.
    Effect::new(move |_| {
        let z = zoom.get();
        let now = pan.get_untracked();
        let kept = keep_inside(z, now);
        if kept != now {
            pan.set(kept);
        }
    });

    let down = move |ev: PointerEvent| {
        if ev.button() != 0 {
            return;
        }
        if let Some(s) = stage.get_untracked() {
            let _ = s.set_pointer_capture(ev.pointer_id());
        }
        swipe.set_value((0.0, 0.0));
        fingers.update_value(|f| {
            f.retain(|p| p.0 != ev.pointer_id());
            f.push((ev.pointer_id(), ev.client_x() as f64, ev.client_y() as f64));
        });
    };
    let moved = move |ev: PointerEvent| {
        let before = fingers.get_value();
        let Some(i) = before.iter().position(|p| p.0 == ev.pointer_id()) else { return };
        let mut now = before.clone();
        now[i] = (ev.pointer_id(), ev.client_x() as f64, ev.client_y() as f64);
        let (dx, dy) = (now[i].1 - before[i].1, now[i].2 - before[i].2);
        if let ([a, b], [c, d]) = (before.as_slice(), now.as_slice()) {
            let apart = |p: &(i32, f64, f64), q: &(i32, f64, f64)| (p.1 - q.1).hypot(p.2 - q.2).max(1.0);
            zoom_at(zoom.get_untracked() * apart(c, d) / apart(a, b), from_middle((c.1 + d.1) / 2.0, (c.2 + d.2) / 2.0));
        } else if zoom.get_untracked() > 1.0 {
            let (x, y) = pan.get_untracked();
            pan.set(keep_inside(zoom.get_untracked(), (x + dx, y + dy)));
        } else {
            swipe.update_value(|s| *s = (s.0 + dx, s.1 + dy));
            pan.set((swipe.get_value().0, 0.0)); // follows the finger
        }
        fingers.set_value(now);
    };
    let up = move |ev: PointerEvent| {
        let last = fingers.with_value(|f| f.len()) == 1;
        fingers.update_value(|f| f.retain(|p| p.0 != ev.pointer_id()));
        if zoom.get_untracked() > 1.0 {
            return;
        }
        pan.set((0.0, 0.0));
        let (x, y) = swipe.get_value();
        swipe.set_value((0.0, 0.0));
        if last && x.abs() > 60.0 && x.abs() > 2.0 * y.abs() {
            on_turn.run(if x < 0.0 { Turn::Next } else { Turn::Previous });
        }
    };
    let wheel = move |ev: WheelEvent| {
        ev.prevent_default();
        let f = if ev.delta_y() < 0.0 { 1.2 } else { 1.0 / 1.2 };
        zoom_at(zoom.get_untracked() * f, from_middle(ev.client_x() as f64, ev.client_y() as f64));
    };
    let twice = move |ev: MouseEvent| {
        let z = if zoom.get_untracked() > 1.0 { 1.0 } else { 2.5 };
        zoom_at(z, from_middle(ev.client_x() as f64, ev.client_y() as f64));
    };

    view! {
        <div class="v-stage" node_ref=stage class:zoomed=move || { zoom.get() > 1.0 }
            on:pointerdown=down on:pointermove=moved on:pointerup=up on:pointercancel=up on:wheel=wheel on:dblclick=twice>
            {move || Some(src.get()).filter(|s| !s.is_empty()).map(|s| view! {
                <img src=s alt="" draggable="false" class:ready=move || ready.get()
                    style:transform=move || { let (x, y) = pan.get(); format!("translate({x}px, {y}px) scale({})", zoom.get()) }
                    on:load=move |_| ready.set(true)
                    on:error=move |_| problem.set("This photo can't be shown here. You can still save it.".into()) />
            })}
            {move || if !problem.with(String::is_empty) {
                Some(view! { <p class="v-msg" role="alert">{problem.get()}</p> }.into_any())
            } else if !ready.get() {
                Some(view! { <Waiting what="Opening the photo…" /> }.into_any())
            } else { None }}
        </div>
    }
}

// ---------- text ----------

#[component]
fn Text(conn_id: u64, path: Memo<String>) -> impl IntoView {
    let file = RwSignal::new(None::<Result<TextFile, String>>);
    spawn_local(async move {
        let got = call::<TextFile>("read_text", ConnPathArgs { conn_id, path: path.get_untracked() }).await;
        let _ = file.try_set(Some(got));
    });
    view! {
        <div class="v-scroll" tabindex="0">
            {move || match file.get() {
                None => view! { <Waiting what="Opening the text…" /> }.into_any(),
                Some(Err(e)) => view! { <p class="v-msg" role="alert">{e}</p> }.into_any(),
                Some(Ok(t)) if t.text.is_empty() => view! { <p class="v-msg">"This file is empty."</p> }.into_any(),
                // As plain text, never as a page.
                Some(Ok(t)) => view! {
                    <pre class="v-text">{t.text}</pre>
                    {t.cut.then(|| view! { <p class="v-msg">"This is the start of a long file. Save it to read the rest."</p> })}
                }.into_any(),
            }}
        </div>
    }
}

// ---------- PDF ----------

/// Space between pages (style.css `.v-pages`).
const PAGE_GAP: f64 = 14.0;

#[component]
fn Pdf(conn_id: u64, path: Memo<String>, zoom: RwSignal<f64>, page: RwSignal<String>) -> impl IntoView {
    let doc = RwSignal::new(None::<Result<PdfInfo, String>>);
    let area: NodeRef<html::Div> = NodeRef::new();
    spawn_local(async move {
        let got = call::<PdfInfo>("open_pdf", ConnPathArgs { conn_id, path: path.get_untracked() }).await;
        let _ = doc.try_set(Some(got));
    });
    let width = move || {
        let room = area.get().map_or(800.0, |a| a.client_width() as f64) - 24.0;
        (room.min(980.0) * zoom.get()).max(120.0)
    };
    // Which page is in the middle of the screen.
    let where_now = move || {
        let Some(a) = area.get_untracked() else { return };
        doc.with_untracked(|d| {
            let Some(Ok(d)) = d else { return };
            let middle = a.scroll_top() as f64 + a.client_height() as f64 / 2.0;
            let w = untrack(width);
            let mut bottom = 0.0;
            let at = d.pages.iter().position(|(pw, ph)| {
                bottom += w * (*ph as f64) / (*pw as f64) + PAGE_GAP;
                middle < bottom
            });
            page.set(format!("Page {} of {}", at.unwrap_or(d.pages.len().saturating_sub(1)) + 1, d.pages.len()));
        });
    };
    // Zooming keeps the place in the document.
    let last = StoredValue::new(1.0f64);
    Effect::new(move |_| {
        let z = zoom.get();
        let old = last.get_value();
        last.set_value(z);
        if let Some(a) = area.get_untracked().filter(|_| old != z) {
            let top = a.scroll_top() as f64 * z / old;
            request_animation_frame(move || a.set_scroll_top(top as i32));
        }
    });
    Effect::new(move |_| {
        doc.track();
        where_now();
    });
    view! {
        <div class="v-scroll" tabindex="0" node_ref=area on:scroll=move |_| where_now()>
            {move || match doc.get() {
                None => view! { <Waiting what="Opening the PDF…" /> }.into_any(),
                Some(Err(e)) => view! { <p class="v-msg" role="alert">{e}</p> }.into_any(),
                Some(Ok(d)) => {
                    let base = d.url;
                    let pages = d.pages.into_iter().enumerate().map(move |(i, (w, h))| {
                        let base = base.clone();
                        // Sharp on this screen, in steps so a small change doesn't draw it again.
                        let link = move || {
                            let dots = width() * window().device_pixel_ratio();
                            format!("{base}/{i}/{}", ((dots / 200.0).ceil() * 200.0).min(2600.0))
                        };
                        view! {
                            <img class="v-page" loading="lazy" decoding="async" alt=format!("Page {}", i + 1) draggable="false"
                                src=link style:width=move || format!("{}px", width()) style:aspect-ratio=format!("{w} / {h}") />
                        }
                    }).collect_view();
                    view! { <div class="v-pages">{pages}</div> }.into_any()
                }
            }}
        </div>
    }
}
