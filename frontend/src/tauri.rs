//! Thin typed wrapper over the global Tauri JS API (`window.__TAURI__`).
//!
//! Relies on `withGlobalTauri: true` in `tauri.conf.json`. Provides `invoke`
//! for command calls and `listen` for backend → frontend events.

use serde::de::DeserializeOwned;
use serde::Serialize;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsValue;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = ["window", "__TAURI__", "core"], js_name = invoke, catch)]
    async fn invoke_raw(cmd: &str, args: JsValue) -> Result<JsValue, JsValue>;

    #[wasm_bindgen(js_namespace = ["window", "__TAURI__", "event"], js_name = listen, catch)]
    async fn listen_raw(event: &str, handler: &Closure<dyn FnMut(JsValue)>) -> Result<JsValue, JsValue>;
}

/// Invoke a Tauri command with serializable args, deserializing the result.
pub async fn invoke<A: Serialize, R: DeserializeOwned>(cmd: &str, args: &A) -> Result<R, String> {
    let args = serde_wasm_bindgen::to_value(args).map_err(|e| e.to_string())?;
    let value = invoke_raw(cmd, args)
        .await
        .map_err(|e| describe_js_error(&e))?;
    serde_wasm_bindgen::from_value(value).map_err(|e| e.to_string())
}

/// Invoke a command that takes no arguments.
pub async fn invoke_no_args<R: DeserializeOwned>(cmd: &str) -> Result<R, String> {
    invoke(cmd, &EmptyArgs {}).await
}

#[derive(Serialize)]
struct EmptyArgs {}

fn describe_js_error(value: &JsValue) -> String {
    value
        .as_string()
        .or_else(|| js_sys::JSON::stringify(value).ok().and_then(|s| s.as_string()))
        .unwrap_or_else(|| format!("{value:?}"))
}

/// Subscribe to a backend event, deserializing the event `payload` into `T`.
/// Malformed payloads are dropped silently.
pub fn listen_event<T, F>(event: &str, mut handler: F)
where
    T: DeserializeOwned + 'static,
    F: FnMut(T) + 'static,
{
    listen(event, move |obj: JsValue| {
        if let Ok(payload) = js_sys::Reflect::get(&obj, &JsValue::from_str("payload")) {
            if let Ok(value) = serde_wasm_bindgen::from_value::<T>(payload) {
                handler(value);
            }
        }
    });
}

/// Subscribe to a backend event. The returned closure must be kept alive for
/// the subscription to remain active; drop it (and call the returned unlisten)
/// to stop receiving events. For simplicity callers usually `.forget()` it.
pub fn listen<F>(event: &str, mut handler: F)
where
    F: FnMut(JsValue) + 'static,
{
    let event = event.to_string();
    let closure = Closure::new(move |payload: JsValue| handler(payload));
    wasm_bindgen_futures::spawn_local(async move {
        if let Err(err) = listen_raw(&event, &closure).await {
            web_sys::console::error_1(&err);
        }
        // Keep the closure alive for the lifetime of the app.
        closure.forget();
    });
}
