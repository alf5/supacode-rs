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

    Effect::new(move |prev: Option<()>| {
        // Only initialize once, when the host element first mounts.
        if prev.is_some() {
            return;
        }
        let Some(el) = host_ref.get() else {
            // Element not ready yet; re-run when the ref resolves.
            return;
        };
        let id = id_for_effect.clone();
        let html: web_sys::HtmlElement = el.unchecked_into();
        let dims = dims_of(st_create(&id, &html));

        // Tell the PTY its initial size.
        if let Some(d) = dims {
            let id2 = id.clone();
            spawn_local(async move {
                let _ = invoke::<_, ()>(
                    "pty_resize",
                    &PtyResizeArgs { surface_id: id2, cols: d.cols, rows: d.rows },
                )
                .await;
            });
        }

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

        // Stream PTY output into this surface (filter the shared event by id).
        let out_id = id.clone();
        listen_event::<TerminalOutput, _>("terminal-output", move |o| {
            if o.surface_id == out_id && st_exists(&out_id) {
                st_write_bytes(&out_id, &o.data);
            }
        });

        st_focus(&id);
    });

    // Refit on container resize and tell the PTY.
    let fit_id = surface_id.clone();
    let do_fit = move || {
        if let Some(d) = dims_of(st_fit(&fit_id)) {
            let surface_id = fit_id.clone();
            spawn_local(async move {
                let _ = invoke::<_, ()>(
                    "pty_resize",
                    &PtyResizeArgs { surface_id, cols: d.cols, rows: d.rows },
                )
                .await;
            });
        }
    };

    // Dispose the xterm instance when the component unmounts.
    let cleanup_id = surface_id.clone();
    on_cleanup(move || st_dispose(&cleanup_id));

    view! {
        <div
            class="terminal-surface"
            node_ref=host_ref
            on:click=move |_| { /* refocus */ }
            on:mouseup=move |_| do_fit()
        ></div>
    }
}
