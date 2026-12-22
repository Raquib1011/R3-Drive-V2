//! Files and folders being saved here, and files being sent, as the backend
//! reports them (crates/r3-desktop/src/transfers.rs). The PC and the phone
//! show the same list.

use leptos::{prelude::*, task::spawn_local};
use serde::Deserialize;

use crate::{
    api::{self, call, IdArgs, NoArgs},
    util::{human, icons, time_left, HoldButton, Icon},
};

#[derive(Deserialize, Clone, Copy, PartialEq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Queued,
    Running,
    Waiting,
    Stopped,
    Failed,
    Done,
    Removed,
}

impl State {
    pub fn is_active(self) -> bool {
        matches!(self, State::Queued | State::Running | State::Waiting)
    }
}

#[derive(Deserialize, Clone, PartialEq, Debug)]
pub struct Transfer {
    pub id: u64,
    pub name: String,
    /// "file", "folder" or "send".
    pub kind: String,
    pub dest: String,
    pub state: State,
    pub done: u64,
    pub total: Option<u64>,
    pub files_done: usize,
    pub files: usize,
    pub message: Option<String>,
}

impl Transfer {
    /// 0 to 100, or None while the size is unknown.
    pub fn percent(&self) -> Option<f64> {
        match (self.state, self.total) {
            (State::Done, _) => Some(100.0),
            (_, Some(t)) if t > 0 => Some((self.done as f64 / t as f64 * 100.0).min(100.0)),
            _ => None,
        }
    }

    /// What is going on, in words. `rate` is in bytes a second.
    fn text(&self, rate: f64) -> String {
        let part = match (self.percent(), self.total) {
            (Some(p), Some(t)) => format!("{p:.0}% of {}", human(t)),
            _ => human(self.done),
        };
        let note = |s: String| match &self.message {
            Some(m) => format!("{s}. {m}"),
            None => s,
        };
        match self.state {
            State::Queued => "Waiting for its turn".into(),
            State::Running if self.done == 0 => "Starting…".into(),
            State::Running => {
                let mut s = part;
                if self.kind == "folder" {
                    s = format!("{s}, file {} of {}", (self.files_done + 1).min(self.files), self.files);
                }
                if rate >= 1.0 {
                    s = format!("{s}, {}/s", human(rate as u64));
                    if let Some(t) = self.total.filter(|t| *t > self.done) {
                        s = format!("{s}, {} left", time_left((t - self.done) as f64 / rate));
                    }
                }
                s
            }
            State::Waiting => "The PC doesn't answer. Trying again…".into(),
            State::Stopped => format!("Stopped at {part}"),
            State::Failed => self.message.clone().unwrap_or_else(|| "That didn't work.".into()),
            State::Done if self.kind == "send" => note(format!("Sent, {}", human(self.done))),
            State::Done if self.kind == "folder" => {
                let files = if self.files == 1 { "1 file".into() } else { format!("{} files", self.files) };
                note(format!("Done, {files}, {}", human(self.done)))
            }
            State::Done => note(format!("Done, {}", human(self.done))),
            State::Removed => String::new(),
        }
    }
}

/// One row, kept up to date.
#[derive(Clone, Copy)]
pub struct Row {
    pub id: u64,
    pub now: RwSignal<Transfer>,
    /// Bytes per second, smoothed (0 until there is a measurement).
    rate: RwSignal<f64>,
    /// When and at how many bytes the speed was last measured.
    sample: StoredValue<(f64, u64)>,
}

impl Row {
    fn new(t: Transfer) -> Self {
        Self {
            id: t.id,
            sample: StoredValue::new((js_sys::Date::now(), t.done)),
            now: RwSignal::new(t),
            rate: RwSignal::new(0.0),
        }
    }

    fn update(self, t: Transfer) {
        // Measured at most twice a second, smoothed so it doesn't jump.
        let at = js_sys::Date::now();
        let (then, before) = self.sample.get_value();
        let secs = (at - then) / 1000.0;
        if t.state != State::Running || t.done < before {
            self.sample.set_value((at, t.done));
            self.rate.set(0.0);
        } else if secs >= 0.5 {
            let instant = (t.done - before) as f64 / secs;
            let old = self.rate.get_untracked();
            self.rate.set(if old == 0.0 { instant } else { old * 0.7 + instant * 0.3 });
            self.sample.set_value((at, t.done));
        }
        self.now.set(t);
    }

    pub fn is_active(self) -> bool {
        self.now.with(|t| t.state.is_active())
    }

    pub fn width(self) -> String {
        format!("{}%", self.now.with(Transfer::percent).unwrap_or(0.0))
    }

    /// "43%", for the small pill.
    pub fn short(self) -> String {
        self.now.with(|t| t.percent().map(|p| format!("{p:.0}%")).unwrap_or_else(|| human(t.done)))
    }
}

/// The whole list, newest first. All signals, so it is `Copy`.
#[derive(Clone, Copy)]
pub struct Transfers {
    pub rows: RwSignal<Vec<Row>>,
    /// The Downloads screen is open.
    pub shown: RwSignal<bool>,
}

impl Transfers {
    pub fn new() -> Self {
        let this = Self { rows: RwSignal::new(Vec::new()), shown: RwSignal::new(false) };
        api::listen::<Transfer>("transfer", move |t| this.apply(t));
        // Whatever was going on before this window opened.
        spawn_local(async move {
            for t in call::<Vec<Transfer>>("transfers", NoArgs {}).await.unwrap_or_default() {
                this.apply(t);
            }
        });
        this
    }

    fn apply(self, t: Transfer) {
        if t.state == State::Removed {
            self.rows.update(|v| v.retain(|r| r.id != t.id));
            return;
        }
        match self.rows.with_untracked(|v| v.iter().find(|r| r.id == t.id).copied()) {
            Some(r) => r.update(t),
            None => self.rows.update(|v| {
                let at = v.iter().position(|r| r.id < t.id).unwrap_or(v.len());
                v.insert(at, Row::new(t));
            }),
        }
    }

    pub fn active(self) -> usize {
        self.rows.with(|v| v.iter().filter(|r| r.is_active()).count())
    }

    /// The one the small pill shows.
    pub fn current(self) -> Option<Row> {
        self.rows.with(|v| {
            let running = v.iter().rev().find(|r| r.now.with(|t| t.state == State::Running));
            running.or_else(|| v.iter().rev().find(|r| r.is_active())).copied()
        })
    }
}

fn tell(cmd: &'static str, id: u64, problem: RwSignal<String>) {
    spawn_local(async move {
        problem.set(call::<()>(cmd, IdArgs { id }).await.err().unwrap_or_default());
    });
}

#[component]
pub fn TransferList(list: Transfers) -> impl IntoView {
    let problem = RwSignal::new(String::new());
    view! {
        <p class="error" role="alert">{move || problem.get()}</p>
        <div class="xf-list">
            <Show when=move || list.rows.with(Vec::is_empty)>
                <p class="muted">"Files you save or send appear here."</p>
            </Show>
            <For each=move || list.rows.get() key=|r| r.id children=move |r| view! { <TransferRow r=r problem=problem /> } />
        </div>
    }
}

#[component]
fn TransferRow(r: Row, problem: RwSignal<String>) -> impl IntoView {
    let state = Memo::new(move |_| r.now.with(|t| t.state));
    let (name, dest, sending) = r.now.with_untracked(|t| (t.name.clone(), t.dest.clone(), t.kind == "send"));
    let keys = move || {
        let s = state.get();
        if s.is_active() {
            return view! {
                <button class="btn small" on:click=move |_| tell("stop_transfer", r.id, problem)>"Stop"</button>
            }
            .into_any();
        }
        let unfinished = !sending && s != State::Done;
        view! {
            {unfinished.then(|| view! {
                <button class="btn small save" on:click=move |_| tell("continue_transfer", r.id, problem)>"Continue"</button>
            })}
            // What was saved so far is deleted with it: hold, so a stray tap doesn't.
            {if unfinished && r.now.with_untracked(|t| t.done > 0) {
                view! {
                    <HoldButton class="icon-btn small" icon=icons::CLOSE label="Delete the unfinished download"
                        on_done=Callback::new(move |_| tell("remove_transfer", r.id, problem)) />
                }.into_any()
            } else {
                view! {
                    <button class="icon-btn small" title="Take off this list" aria-label="Take off this list"
                        on:click=move |_| tell("remove_transfer", r.id, problem)>
                        <Icon d=icons::CLOSE />
                    </button>
                }.into_any()
            }}
        }
        .into_any()
    };
    view! {
        <div class="xf" class:done=move || state.get() == State::Done class:failed=move || state.get() == State::Failed
            class:still=move || state.get() != State::Running>
            <div class="xf-top">
                <Icon d=if sending { icons::SHARE } else { icons::DOWNLOAD } />
                <span class="name" title=dest>{name}</span>
                <span class="xf-keys">{keys}</span>
            </div>
            <div class="bar"><div style:width=move || r.width()></div></div>
            <span class="state" role="status">{move || r.now.with(|t| t.text(r.rate.get()))}</span>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn transfer(state: State, kind: &str) -> Transfer {
        Transfer {
            id: 1,
            name: "x".into(),
            kind: kind.into(),
            dest: String::new(),
            state,
            done: 512,
            total: Some(1024),
            files_done: 1,
            files: 3,
            message: None,
        }
    }

    #[test]
    fn says_what_is_going_on() {
        assert_eq!(transfer(State::Running, "file").text(256.0), "50% of 1.0 KB, 256 B/s, under a minute left");
        assert_eq!(transfer(State::Running, "folder").text(0.0), "50% of 1.0 KB, file 2 of 3");
        assert_eq!(transfer(State::Stopped, "file").text(9.0), "Stopped at 50% of 1.0 KB");
        let mut t = transfer(State::Done, "send");
        t.message = Some("Saved there as x (1)".into());
        assert_eq!(t.text(0.0), "Sent, 512 B. Saved there as x (1)");
        assert_eq!(t.percent(), Some(100.0));
        t.total = None;
        t.state = State::Running;
        assert_eq!((t.percent(), t.text(0.0)), (None, "512 B".to_string()));
    }
}
