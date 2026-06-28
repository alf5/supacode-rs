//! Settings modal. Loads the opaque settings JSON via `settings_get`, renders a
//! handful of known boolean flags as toggles plus an appearance segmented
//! control, and persists each change with `settings_set`. Reads every key
//! defensively so a partial/empty settings object still renders sensible
//! defaults.

use crate::app::AppState;
use crate::icons::Icon;
use crate::model::SettingsSetArgs;
use crate::tauri::{invoke, invoke_no_args};
use leptos::prelude::*;
use wasm_bindgen_futures::spawn_local;

#[component]
pub fn SettingsModal() -> impl IntoView {
    let state = expect_context::<AppState>();
    view! {
        {move || {
            if state.settings_open.get() {
                view! { <SettingsInner /> }.into_any()
            } else {
                ().into_any()
            }
        }}
    }
}

#[component]
fn SettingsInner() -> impl IntoView {
    let state = expect_context::<AppState>();
    let settings = RwSignal::new(serde_json::Value::Object(serde_json::Map::new()));

    spawn_local(async move {
        if let Ok(v) = invoke_no_args::<serde_json::Value>("settings_get").await {
            settings.set(v);
        }
    });

    let close = move |_| state.settings_open.set(false);

    view! {
        <div class="modal-backdrop" on:click=close>
            <div class="modal" on:click=move |ev: web_sys::MouseEvent| ev.stop_propagation()>
                <div class="modal-header">
                    "Settings"
                    <button class="close" on:click=close>
                        <Icon name="close" />
                    </button>
                </div>
                <div class="modal-body">
                    <div class="settings-section">
                        <h3>"General"</h3>
                        {toggle_row(
                            state,
                            settings,
                            "inAppNotificationsEnabled",
                            "In-app notifications",
                            "Show toasts inside the app",
                            true,
                        )}
                        {toggle_row(
                            state,
                            settings,
                            "systemNotificationsEnabled",
                            "System notifications",
                            "Notify through the operating system",
                            false,
                        )}
                        {toggle_row(
                            state,
                            settings,
                            "agentPresenceBadgesEnabled",
                            "Agent presence badges",
                            "Show agent activity in the sidebar",
                            true,
                        )}
                        {toggle_row(
                            state,
                            settings,
                            "githubIntegrationEnabled",
                            "GitHub integration",
                            "Link pull requests and statuses",
                            false,
                        )}
                        {toggle_row(
                            state,
                            settings,
                            "analyticsEnabled",
                            "Analytics",
                            "Share anonymous usage data",
                            false,
                        )}
                    </div>
                    <div class="settings-section">
                        <h3>"Appearance"</h3>
                        {appearance_row(state, settings)}
                    </div>
                </div>
            </div>
        </div>
    }
}

type Settings = RwSignal<serde_json::Value>;

fn toggle_row(
    state: AppState,
    settings: Settings,
    key: &'static str,
    label: &'static str,
    sub: &'static str,
    default: bool,
) -> AnyView {
    // Copyable reader closure (all captures are Copy).
    let read = move || {
        settings
            .get()
            .get(key)
            .and_then(|v| v.as_bool())
            .unwrap_or(default)
    };
    let cls = move || if read() { "toggle on" } else { "toggle" };
    let on_click = move |_| {
        let next = !read();
        let value = serde_json::Value::Bool(next);
        update_local(settings, key, value.clone());
        persist(state, key.to_string(), value);
    };

    view! {
        <div class="settings-row">
            <div>
                <div class="label">{label}</div>
                <div class="sub">{sub}</div>
            </div>
            <button class=cls on:click=on_click>
                <span class="knob"></span>
            </button>
        </div>
    }
    .into_any()
}

fn appearance_row(state: AppState, settings: Settings) -> AnyView {
    let current = move || {
        settings
            .get()
            .get("appearanceMode")
            .and_then(|v| v.as_str().map(|s| s.to_string()))
            .unwrap_or_else(|| "system".into())
    };

    let option = move |mode: &'static str, label: &'static str| {
        let cls = move || {
            if current() == mode {
                "seg-btn active"
            } else {
                "seg-btn"
            }
        };
        let on_click = move |_| {
            let value = serde_json::Value::String(mode.to_string());
            update_local(settings, "appearanceMode", value.clone());
            persist(state, "appearanceMode".to_string(), value);
        };
        view! {
            <button class=cls on:click=on_click>
                {label}
            </button>
        }
    };

    view! {
        <div class="settings-row">
            <div class="label">"Theme"</div>
            <div class="seg">
                {option("system", "System")} {option("light", "Light")} {option("dark", "Dark")}
            </div>
        </div>
    }
    .into_any()
}

fn update_local(settings: Settings, key: &str, value: serde_json::Value) {
    settings.update(|v| {
        if !v.is_object() {
            *v = serde_json::Value::Object(serde_json::Map::new());
        }
        if let Some(obj) = v.as_object_mut() {
            obj.insert(key.to_string(), value);
        }
    });
}

fn persist(state: AppState, key: String, value: serde_json::Value) {
    spawn_local(async move {
        if let Err(e) = invoke::<_, ()>("settings_set", &SettingsSetArgs { key, value }).await {
            state.toast(format!("Couldn't save setting: {e}"), "error");
        }
    });
}
