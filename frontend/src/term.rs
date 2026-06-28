//! xterm.js binding + the `TerminalView` Leptos component.
//!
//! All JS-object handling lives in `public/vendor/glue.js` behind `window.SupaTerm`;
//! Rust only passes ids and strings across the boundary. A surface = one PTY
//! session on the backend, identified by `surface_id`.

use crate::tauri::{invoke, listen_event};
use leptos::prelude::*;
use serde::{Deserialize, Serialize};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::spawn_local;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = SupaTerm, js_name = create)]
    fn st_create(id: &str, el: &web_sys::HtmlElement) -> JsValue;
    #[wasm_bindgen(js_namespace = SupaTerm, js_name = writeBytes)]
    fn st_write_bytes(id: &str, b64: &str);
    #[wasm_bindgen(js_namespace = SupaTerm, js_name = fit)]
    fn st_fit(id: &str) -> JsValue;
    #[wasm_bindgen(js_namespace = SupaTerm, js_name = focus)]
    fn st_focus(id: &str);
    #[wasm_bindgen(js_namespace = SupaTerm, js_name = dispose)]
    fn st_dispose(id: &str);
    #[wasm_bindgen(js_namespace = SupaTerm, js_name = exists)]
    fn st_exists(id: &str) -> bool;
    #[wasm_bindgen(js_namespace = SupaTerm, js_name = onData)]
    fn st_on_data(id: &str, cb: &Closure<dyn FnMut(JsValue)>);
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PtyWriteArgs {
    surface_id: String,
    data: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PtyResizeArgs {
    surface_id: String,
    cols: u16,
    rows: u16,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SurfaceArg {
    surface_id: String,
}

/// Backend → frontend PTY output. `data` is base64 of the raw bytes.
#[derive(Clone, Deserialize)]
struct TerminalOutput {
    surface_id: String,
    data: String,
}

#[derive(Clone, Deserialize)]
struct Dims {
    cols: u16,
    rows: u16,
}

fn dims_of(value: JsValue) -> Option<Dims> {
    serde_wasm_bindgen::from_value::<Dims>(value).ok()
}

/// Renders a live terminal bound to `surface_id`. Spawns the xterm instance on
/// mount, forwards keystrokes to the PTY, streams PTY output back, and disposes
/// on unmount.
#[component]
pub fn TerminalView(#[prop(into)] surface_id: String) -> impl IntoView {
    let host_ref = NodeRef::<leptos::html::Div>::new();
    let id_for_effect = surface_id.clone();

    // Initialize exactly once, but only after the host element is actually
    // mounted. The closure returns `true` only when it created the terminal, so
    // it keeps retrying (re-running when `host_ref` resolves) instead of being
    // skipped by a "have I run before?" guard.
    Effect::new(move |created: Option<bool>| {
        if created == Some(true) {
            return true;
        }
        let Some(el) = host_ref.get() else {
            return false; // not mounted yet — re-runs when the ref resolves
        };
        let id = id_for_effect.clone();
        let html: web_sys::HtmlElement = el.unchecked_into();
        st_create(&id, &html);

        // Forward typed/pasted input to the PTY.
        let write_id = id.clone();
        let on_data = Closure::wrap(Box::new(move |data: JsValue| {
            if let Some(s) = data.as_string() {
                let surface_id = write_id.clone();
                spawn_local(async move {
                    let _ = invoke::<_, ()>("pty_write", &PtyWriteArgs { surface_id, data: s }).await;
                });
            }
        }) as Box<dyn FnMut(JsValue)>);
        st_on_data(&id, &on_data);
        on_data.forget();

        // Replay the backlog (the shell's first prompt is emitted before we
        // attach), THEN subscribe to live output so the snapshot paints first
        // and live bytes never land out of order.
        let async_id = id.clone();
        spawn_local(async move {
            if let Ok(snapshot) =
                invoke::<_, String>("pty_snapshot", &SurfaceArg { surface_id: async_id.clone() })
                    .await
            {
                if !snapshot.is_empty() {
                    st_write_bytes(&async_id, &snapshot);
                }
            }

            let out_id = async_id.clone();
            listen_event::<TerminalOutput, _>("terminal-output", move |o| {
                if o.surface_id == out_id && st_exists(&out_id) {
                    st_write_bytes(&out_id, &o.data);
                }
            });

            // A sync fit right after open() can measure a 0×0 box; refit once the
            // pane has laid out, tell the PTY the real size, then focus.
            gloo_timers::future::TimeoutFuture::new(40).await;
            if let Some(d) = dims_of(st_fit(&async_id)) {
                let _ = invoke::<_, ()>(
                    "pty_resize",
                    &PtyResizeArgs { surface_id: async_id.clone(), cols: d.cols, rows: d.rows },
                )
                .await;
            }
            st_focus(&async_id);
        });

        true
    });

    // Refit (and inform the PTY) whenever the window resizes.
    fn refit(id: &str) {
        if let Some(d) = dims_of(st_fit(id)) {
            let surface_id = id.to_string();
            spawn_local(async move {
                let _ = invoke::<_, ()>(
                    "pty_resize",
                    &PtyResizeArgs { surface_id, cols: d.cols, rows: d.rows },
                )
                .await;
            });
        }
    }

    let resize_id = surface_id.clone();
    let resize_handle =
        window_event_listener(leptos::ev::resize, move |_| refit(&resize_id));

    // Dispose the xterm instance + the resize listener when the component unmounts.
    let cleanup_id = surface_id.clone();
    let focus_id = surface_id.clone();
    on_cleanup(move || {
        resize_handle.remove();
        st_dispose(&cleanup_id);
    });

    view! {
        <div
            class="terminal-surface"
            node_ref=host_ref
            on:click=move |_| st_focus(&focus_id)
        ></div>
    }
}
