//! Calls into the desktop shell (Tauri's `invoke`) and its events, with the drivesync-ipc types.

use drivesync_ipc::*;
use serde::Serialize;
use serde::de::DeserializeOwned;
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(catch, js_namespace = ["window", "__TAURI__", "core"], js_name = invoke)]
    async fn tauri_invoke(cmd: &str, args: JsValue) -> Result<JsValue, JsValue>;

    #[wasm_bindgen(catch, js_namespace = ["window", "__TAURI__", "event"], js_name = listen)]
    async fn tauri_listen(
        event: &str,
        handler: &Closure<dyn FnMut(JsValue)>,
    ) -> Result<JsValue, JsValue>;
}

/// True inside the desktop shell (false when the page is opened in a plain browser).
pub fn in_shell() -> bool {
    let Some(window) = web_sys::window() else {
        return false;
    };
    js_sys::Reflect::get(&window, &JsValue::from_str("__TAURI__"))
        .map(|v| !v.is_undefined())
        .unwrap_or(false)
}

fn to_js(value: &impl Serialize) -> JsValue {
    value
        .serialize(&serde_wasm_bindgen::Serializer::json_compatible())
        .unwrap_or(JsValue::NULL)
}

fn error_text(e: JsValue) -> String {
    e.as_string().unwrap_or_else(|| format!("{e:?}"))
}

#[derive(Serialize)]
struct Wrapped<'a, T: Serialize> {
    args: &'a T,
}

async fn call<R: DeserializeOwned>(cmd: &str, args: JsValue) -> Result<R, String> {
    if !in_shell() {
        return Err("Open Drive Sync from its app, not a web browser.".into());
    }
    let value = tauri_invoke(cmd, args).await.map_err(error_text)?;
    serde_wasm_bindgen::from_value(value).map_err(|e| e.to_string())
}

/// A command whose Rust side takes `args: T`.
pub async fn invoke<T: Serialize, R: DeserializeOwned>(cmd: &str, args: &T) -> Result<R, String> {
    call(cmd, to_js(&Wrapped { args })).await
}

/// A command without arguments.
pub async fn invoke0<R: DeserializeOwned>(cmd: &str) -> Result<R, String> {
    call(cmd, to_js(&serde_json::json!({}))).await
}

/// Calls `handler` with each event's payload. The listener lives as long as the page.
pub fn listen<P: DeserializeOwned + 'static>(
    event: &'static str,
    mut handler: impl FnMut(P) + 'static,
) {
    if !in_shell() {
        return;
    }
    let closure = Closure::<dyn FnMut(JsValue)>::new(move |e: JsValue| {
        let payload =
            js_sys::Reflect::get(&e, &JsValue::from_str("payload")).unwrap_or(JsValue::NULL);
        if let Ok(p) = serde_wasm_bindgen::from_value::<P>(payload) {
            handler(p);
        }
    });
    wasm_bindgen_futures::spawn_local(async move {
        let _ = tauri_listen(event, &closure).await;
        closure.forget();
    });
}

pub async fn state() -> Result<AppState, String> {
    invoke0(cmd::GET_STATE).await
}

pub fn now_ms() -> i64 {
    js_sys::Date::now() as i64
}

/// "just now", "5 min ago", "yesterday 14:30", or a date.
pub fn ago(ms: i64) -> String {
    let diff = (now_ms() - ms).max(0) / 1000;
    match diff {
        0..=59 => "just now".into(),
        60..=3599 => format!("{} min ago", diff / 60),
        3600..=86_399 => format!("{} h ago", diff / 3600),
        _ => when(ms),
    }
}

/// "15:30", or "Tue 01:30" when it isn't today.
pub fn clock(ms: i64) -> String {
    let d = js_sys::Date::new(&JsValue::from_f64(ms as f64));
    let today = js_sys::Date::new_0().to_date_string() == d.to_date_string();
    let opts = js_sys::Object::new();
    let mut fields = vec![("hour", "2-digit"), ("minute", "2-digit")];
    if !today {
        fields.push(("weekday", "short"));
    }
    for (k, v) in fields {
        let _ = js_sys::Reflect::set(&opts, &k.into(), &v.into());
    }
    d.to_locale_time_string_with_options("default", &opts)
        .as_string()
        .unwrap_or_default()
}

/// "Today", "Yesterday", or a date like "Monday 23 November 2026", for grouping by day.
pub fn day(ms: i64) -> String {
    let d = js_sys::Date::new(&JsValue::from_f64(ms as f64));
    let today = js_sys::Date::new_0();
    let yesterday = js_sys::Date::new(&JsValue::from_f64(today.get_time() - 86_400_000.0));
    if d.to_date_string() == today.to_date_string() {
        return "Today".into();
    }
    if d.to_date_string() == yesterday.to_date_string() {
        return "Yesterday".into();
    }
    let opts = js_sys::Object::new();
    let _ = js_sys::Reflect::set(&opts, &"dateStyle".into(), &"full".into());
    d.to_locale_date_string("default", &opts)
        .as_string()
        .unwrap_or_default()
}

/// "in under a minute", "in 12 min", or "at 15:30" for a time ahead.
pub fn until(ms: i64) -> String {
    let left = (ms - now_ms()).max(0) / 1000;
    match left {
        0..=59 => "in under a minute".into(),
        60..=3599 => format!("in {} min", left / 60),
        _ => format!("at {}", clock(ms)),
    }
}

pub fn when(ms: i64) -> String {
    let d = js_sys::Date::new(&JsValue::from_f64(ms as f64));
    let opts = js_sys::Object::new();
    for (k, v) in [("dateStyle", "medium"), ("timeStyle", "short")] {
        let _ = js_sys::Reflect::set(&opts, &k.into(), &v.into());
    }
    d.to_locale_string("default", &opts)
        .as_string()
        .unwrap_or_default()
}
