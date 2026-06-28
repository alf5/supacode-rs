//! ⌘K command palette. Items come from the backend (`command_palette_items`)
//! with a small built-in fallback when that command is unavailable. Filtering is
//! a client-side fuzzy subsequence match; arrows move the active row, Enter runs
//! it, Escape closes. The overlay is rebuilt on each open (via a dynamic block)
//! so it re-fetches items and re-focuses the input every time.

use crate::app::{create_worktree, suggest_worktree_name, AppState};
use crate::icons::Icon;
use crate::model::{CommandRunArgs, PaletteItemVm};
use crate::tauri::{invoke, invoke_no_args};
use leptos::prelude::*;
use wasm_bindgen_futures::spawn_local;

#[component]
pub fn CommandPalette() -> impl IntoView {
    let state = expect_context::<AppState>();
    view! {
        {move || {
            if state.palette_open.get() {
                view! { <PaletteInner /> }.into_any()
            } else {
                ().into_any()
            }
        }}
    }
}

#[component]
fn PaletteInner() -> impl IntoView {
    let state = expect_context::<AppState>();
    let items = RwSignal::new(builtin_items());
    let query = RwSignal::new(String::new());
    let active = RwSignal::new(0usize);
    let input_ref = NodeRef::<leptos::html::Input>::new();

    // Fetch backend items; keep the built-in fallback on error/empty.
    spawn_local(async move {
        if let Ok(list) = invoke_no_args::<Vec<PaletteItemVm>>("command_palette_items").await {
            if !list.is_empty() {
                items.set(list);
            }
        }
    });

    // Autofocus the input once it mounts.
    Effect::new(move |_| {
        if let Some(el) = input_ref.get() {
            let _ = el.focus();
        }
    });

    let filtered = Memo::new(move |_| {
        let q = query.get();
        let mut scored: Vec<(i32, PaletteItemVm)> = items
            .get()
            .into_iter()
            .filter_map(|it| {
                let hay = format!("{} {}", it.title, it.subtitle.clone().unwrap_or_default());
                fuzzy_score(&q, &hay).map(|s| (s, it))
            })
            .collect();
        scored.sort_by_key(|(s, _)| *s);
        scored.into_iter().map(|(_, it)| it).collect::<Vec<_>>()
    });

    let on_key = move |ev: web_sys::KeyboardEvent| match ev.key().as_str() {
        "ArrowDown" => {
            ev.prevent_default();
            let n = filtered.get().len();
            if n > 0 {
                active.update(|a| *a = (*a + 1).min(n - 1));
            }
        }
        "ArrowUp" => {
            ev.prevent_default();
            active.update(|a| *a = a.saturating_sub(1));
        }
        "Enter" => {
            ev.prevent_default();
            let list = filtered.get();
            if let Some(it) = list.get(active.get()) {
                run_item(state, it.clone());
            }
        }
        "Escape" => state.palette_open.set(false),
        _ => {}
    };

    view! {
        <div class="palette-backdrop" on:click=move |_| state.palette_open.set(false)>
            <div
                class="palette"
                on:click=move |ev: web_sys::MouseEvent| ev.stop_propagation()
            >
                <input
                    node_ref=input_ref
                    placeholder="Type a command…"
                    autocomplete="off"
                    spellcheck="false"
                    on:input=move |ev| {
                        query.set(event_target_value(&ev));
                        active.set(0);
                    }
                    on:keydown=on_key
                />
                <div class="palette-list">
                    {move || {
                        let list = filtered.get();
                        if list.is_empty() {
                            view! { <div class="palette-empty">"No matching commands"</div> }
                                .into_any()
                        } else {
                            let act = active.get();
                            list.into_iter()
                                .enumerate()
                                .map(|(i, it)| {
                                    let cls = if i == act {
                                        "palette-item active"
                                    } else {
                                        "palette-item"
                                    };
                                    let icon = it.icon.clone().unwrap_or_else(|| "chevron".into());
                                    let title = it.title.clone();
                                    let sub = it.subtitle.clone();
                                    let kbd = it.shortcut.clone();
                                    let it_run = it.clone();
                                    view! {
                                        <div
                                            class=cls
                                            on:mouseenter=move |_| active.set(i)
                                            on:click=move |_| run_item(state, it_run.clone())
                                        >
                                            <span class="pi-icon">
                                                <Icon name=icon />
                                            </span>
                                            <span class="pi-title">{title}</span>
                                            {sub.map(|s| view! { <span class="pi-sub">{s}</span> })}
                                            {kbd
                                                .map(|k| {
                                                    view! {
                                                        <span class="pi-kbd">
                                                            <kbd>{k}</kbd>
                                                        </span>
                                                    }
                                                })}
                                        </div>
                                    }
                                        .into_any()
                                })
                                .collect::<Vec<_>>()
                                .into_any()
                        }
                    }}
                </div>
            </div>
        </div>
    }
}

/// Run a palette entry: built-ins act client-side, everything else dispatches to
/// the backend `command_run`.
fn run_item(state: AppState, item: PaletteItemVm) {
    state.palette_open.set(false);
    match item.id.as_str() {
        "builtin:new_worktree" => create_worktree(state),
        "builtin:suggest_name" => suggest_worktree_name(state),
        "builtin:refresh" => state.refresh(),
        "builtin:open_settings" => state.settings_open.set(true),
        "builtin:toggle_sidebar" => state.sidebar_collapsed.update(|c| *c = !*c),
        _ => {
            let command_id = item.id.clone();
            spawn_local(async move {
                match invoke::<_, ()>("command_run", &CommandRunArgs { command_id }).await {
                    Ok(_) => state.refresh(),
                    Err(e) => state.toast(format!("Command failed: {e}"), "error"),
                }
            });
        }
    }
}

fn builtin_items() -> Vec<PaletteItemVm> {
    vec![
        PaletteItemVm {
            id: "builtin:new_worktree".into(),
            title: "New Worktree".into(),
            subtitle: Some("Create a worktree in the selected repo".into()),
            icon: Some("plus".into()),
            shortcut: None,
        },
        PaletteItemVm {
            id: "builtin:suggest_name".into(),
            title: "Suggest Worktree Name".into(),
            subtitle: Some("Ask AI for a branch name".into()),
            icon: Some("sparkles".into()),
            shortcut: None,
        },
        PaletteItemVm {
            id: "builtin:refresh".into(),
            title: "Refresh".into(),
            subtitle: Some("Reload repositories".into()),
            icon: Some("refresh".into()),
            shortcut: None,
        },
        PaletteItemVm {
            id: "builtin:open_settings".into(),
            title: "Open Settings".into(),
            subtitle: None,
            icon: Some("gear".into()),
            shortcut: None,
        },
        PaletteItemVm {
            id: "builtin:toggle_sidebar".into(),
            title: "Toggle Sidebar".into(),
            subtitle: None,
            icon: Some("layout".into()),
            shortcut: None,
        },
    ]
}

/// Simple fuzzy subsequence match. Returns `None` if `needle` is not a
/// subsequence of `hay`; lower scores rank better (earlier first match + tighter
/// gaps between matched characters).
fn fuzzy_score(needle: &str, hay: &str) -> Option<i32> {
    if needle.trim().is_empty() {
        return Some(0);
    }
    let needle = needle.to_lowercase();
    let hay = hay.to_lowercase();
    let mut chars = hay.chars().enumerate();
    let mut first: Option<i32> = None;
    let mut last: i32 = -1;
    let mut gaps: i32 = 0;

    for nc in needle.chars() {
        if nc.is_whitespace() {
            continue;
        }
        loop {
            match chars.next() {
                Some((idx, hc)) => {
                    if hc == nc {
                        let idx = idx as i32;
                        if first.is_none() {
                            first = Some(idx);
                        }
                        if last >= 0 {
                            gaps += idx - last - 1;
                        }
                        last = idx;
                        break;
                    }
                }
                None => return None,
            }
        }
    }
    Some(first.unwrap_or(0) * 4 + gaps)
}
