//! Talking to the Rust backend (crates/r3-desktop) through Tauri's IPC, plus
//! the data shapes it sends back. Every call goes to a `#[tauri::command]`.

use leptos::task::spawn_local;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = ["window", "__TAURI__", "core"], js_name = invoke, catch)]
    async fn tauri_invoke(cmd: &str, args: JsValue) -> Result<JsValue, JsValue>;

    #[wasm_bindgen(js_namespace = ["window", "__TAURI__", "event"], js_name = listen, catch)]
    async fn tauri_listen(event: &str, handler: &Closure<dyn FnMut(JsValue)>) -> Result<JsValue, JsValue>;
}

fn js_error(e: JsValue) -> String {
    e.as_string()
        .or_else(|| js_sys::JSON::stringify(&e).ok().and_then(|s| s.as_string()))
        .unwrap_or_else(|| "unknown error".into())
}

/// Calls a backend command. Errors come back as the backend's message.
pub async fn call<R: DeserializeOwned>(cmd: &str, args: impl Serialize) -> Result<R, String> {
    let args = serde_wasm_bindgen::to_value(&args).map_err(|e| e.to_string())?;
    let value = tauri_invoke(cmd, args).await.map_err(js_error)?;
    serde_wasm_bindgen::from_value(value).map_err(|e| e.to_string())
}

#[derive(Deserialize)]
struct Event<T> {
    payload: T,
}

/// Subscribes to a backend event for the lifetime of the app.
pub fn listen<T: DeserializeOwned + 'static>(event: &'static str, mut on_event: impl FnMut(T) + 'static) {
    let handler = Closure::<dyn FnMut(JsValue)>::new(move |raw: JsValue| {
        if let Ok(ev) = serde_wasm_bindgen::from_value::<Event<T>>(raw) {
            on_event(ev.payload);
        }
    });
    spawn_local(async move {
        let _ = tauri_listen(event, &handler).await;
        handler.forget(); // keep it alive: the subscription never ends
    });
}

#[wasm_bindgen]
extern "C" {
    // Android's back button (Tauri's app plugin). While this is registered
    // the app handles back itself instead of closing.
    #[wasm_bindgen(js_namespace = ["window", "__TAURI__", "app"], js_name = onBackButtonPress, catch)]
    async fn tauri_on_back(handler: &Closure<dyn FnMut(JsValue)>) -> Result<JsValue, JsValue>;
}

/// Phone: calls `on_back` for every press of Android's back button.
pub fn on_back_button(mut on_back: impl FnMut() + 'static) {
    let handler = Closure::<dyn FnMut(JsValue)>::new(move |_| on_back());
    spawn_local(async move {
        let _ = tauri_on_back(&handler).await;
        handler.forget(); // for the lifetime of the app
    });
}

/// Adds or removes a class on <html> (used to see through to the camera
/// while scanning a QR code).
pub fn set_root_class(name: &str, on: bool) {
    if let Some(el) = web_sys::window().and_then(|w| w.document()).and_then(|d| d.document_element()) {
        let list = el.class_list();
        let _ = if on { list.add_1(name) } else { list.remove_1(name) };
    }
}

/// Minimize / toggle_maximize / close for the frameless window.
pub fn window_action(action: &'static str) {
    #[derive(Serialize)]
    struct Label {
        label: &'static str,
    }
    spawn_local(async move {
        let _ = call::<()>(&format!("plugin:window|{action}"), Label { label: "main" }).await;
    });
}

// ---------- arguments (Tauri expects camelCase keys) ----------

#[derive(Serialize)]
pub struct NoArgs {}

#[derive(Serialize, Clone)]
pub struct ShareInput {
    pub name: String,
    pub folder: String,
    pub password: String,
}

#[derive(Serialize)]
pub struct StartArgs {
    pub shares: Vec<ShareInput>,
    pub port: u16,
}

#[derive(Serialize)]
pub struct TitleArgs {
    pub title: String,
}

#[derive(Serialize)]
pub struct AddrArgs {
    pub addr: String,
}

#[derive(Serialize)]
pub struct TrustArgs {
    pub addr: String,
    pub fingerprint: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoginArgs {
    pub addr: String,
    pub share_id: String,
    pub password: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnPathArgs {
    pub conn_id: u64,
    pub path: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnArgs {
    pub conn_id: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadArgs {
    pub conn_id: u64,
    pub path: String,
    pub folder: Option<String>,
}

#[derive(Serialize)]
pub struct PathArgs {
    pub path: String,
}

#[derive(Serialize)]
pub struct AskArgs {
    pub ask: bool,
}

#[derive(Serialize)]
pub struct QrArgs {
    pub text: String,
}

#[derive(Serialize)]
pub struct ScanArgs {
    pub windowed: bool,
    pub formats: Vec<&'static str>,
}

// ---------- results ----------

#[derive(Deserialize, Clone, Default)]
pub struct AppInfo {
    /// Where downloads go, as the phone's Files app shows it.
    pub downloads_label: String,
}

#[derive(Deserialize)]
pub struct CameraPermission {
    pub camera: String,
}

#[derive(Deserialize)]
pub struct Scanned {
    pub content: String,
}

#[derive(Deserialize, Clone, Default, PartialEq)]
pub struct ServerStatus {
    pub running: bool,
    pub port: u16,
    pub addresses: Vec<String>,
    pub fingerprint: String,
    pub qr: Option<String>,
    pub shares: Vec<String>,
}

#[derive(Deserialize, Clone)]
pub struct SavedShare {
    pub name: String,
    pub folder: String,
}

#[derive(Deserialize, Clone, PartialEq)]
pub struct FoundServer {
    pub addr: String,
    pub fingerprint: String,
    pub shares: Vec<String>,
    pub trusted: bool,
}

#[derive(Deserialize, Clone, PartialEq)]
pub struct Probe {
    pub addr: String,
    pub fingerprint: String,
    pub trusted: bool,
    pub changed: bool,
}

#[derive(Deserialize, Clone, PartialEq)]
pub struct ShareInfo {
    pub id: String,
    pub name: String,
}

#[derive(Deserialize, Clone, PartialEq)]
pub struct Entry {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<u64>,
}

#[derive(Deserialize, Clone)]
pub struct Progress {
    pub id: String,
    pub done: u64,
    pub total: Option<u64>,
    pub finished: bool,
    pub error: Option<String>,
}
