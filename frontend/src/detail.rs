//! Right-hand detail pane: header + terminal tab bar + the live terminal for the
//! selected worktree (or a hero empty-state when nothing is selected).
//!
//! The pane is split into independent reactive regions so that routine snapshot
//! refreshes (which update header text and diff stats) never tear down the live
//! xterm instance. Only a change to the *active surface id* recreates the
//! `TerminalView`.

use crate::app::AppState;
use crate::icons::Icon;
use crate::model::{TerminalTabArgs, WorktreeIdArgs, WorktreeVm};
use crate::tauri::invoke;
use crate::term::TerminalView;
use leptos::prelude::*;
use wasm_bindgen_futures::spawn_local;

#[component]
pub fn Detail() -> impl IntoView {
    let state = expect_context::<AppState>();
    // Only flips when going between "nothing selected" and "something selected",
    // so switching between two worktrees keeps the content subtree alive.
    let has_selection = Memo::new(move |_| state.selection.get().is_some());

    view! {
        <section class="detail">
            {move || {
                if has_selection.get() {
                    detail_content(state)
                } else {
                    empty_hero(state)
                }
            }}
        </section>
    }
}

fn empty_hero(state: AppState) -> AnyView {
    let tagline = move || {
        state
            .info
            .get()
            .map(|i| i.tagline)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                "Run terminal coding agents in parallel, each in its own worktree.".into()
            })
    };
    view! {
        <div class="empty-pane">
            <div class="hero">
                <h1>"Supacode"</h1>
                <p class="tagline">{tagline}</p>
                <p class="hint">
                    <kbd>"Ctrl"</kbd>
                    " "
                    <kbd>"K"</kbd>
                    " command palette · select a worktree to open its terminal"
                </p>
            </div>
        </div>
    }
    .into_any()
}

fn detail_content(state: AppState) -> AnyView {
    // The currently-selected worktree, derived reactively from the snapshot.
    let selected_wt = Memo::new(move |_| -> Option<WorktreeVm> {
        let sel = state.selection.get()?;
        state
            .repos
            .get()
            .into_iter()
            .flat_map(|r| r.worktrees)
            .find(|w| w.id == sel)
    });

    // The active surface id of the active tab. Only this drives terminal teardown.
    let active_surface = Memo::new(move |_| -> Option<String> {
        let term = state.terminal.get()?;
        let active = term.active_tab.clone();
        let tab = term
            .tabs
            .iter()
            .find(|tb| active.as_deref() == Some(tb.id.as_str()))
            .or_else(|| term.tabs.first())?;
        tab.active_surface
            .clone()
            .or_else(|| tab.surface_ids.first().cloned())
    });

    view! {
        <div class="detail-header">
            <span class="title">
                {move || {
                    selected_wt
                        .get()
                        .map(|w| w.branch.unwrap_or(w.name))
                        .unwrap_or_default()
                }}
            </span>
            <span class="sub">
                {move || selected_wt.get().and_then(|w| w.subtitle).unwrap_or_default()}
            </span>
            <div class="actions">
                {move || {
                    let wt = selected_wt.get();
                    let pinned = wt.as_ref().map(|w| w.is_pinned).unwrap_or(false);
                    let archived = wt.as_ref().map(|w| w.is_archived).unwrap_or(false);
                    let (pin_cmd, pin_label) = if pinned {
                        ("worktree_unpin", "Unpin")
                    } else {
                        ("worktree_pin", "Pin")
                    };
                    let (arch_cmd, arch_label) = if archived {
                        ("worktree_unarchive", "Unarchive")
                    } else {
                        ("worktree_archive", "Archive")
                    };
                    view! {
                        <button on:click=move |_| run_wt_cmd(state, pin_cmd)>{pin_label}</button>
                        <button on:click=move |_| run_wt_cmd(state, arch_cmd)>{arch_label}</button>
                        <button on:click=move |_| run_wt_cmd(state, "worktree_delete")>"Delete"</button>
                    }
                }}
            </div>
        </div>

        <div class="tab-bar">
            {move || {
                let term = state.terminal.get();
                let active_id = term
                    .as_ref()
                    .and_then(|t| {
                        t.active_tab
                            .clone()
                            .or_else(|| t.tabs.first().map(|tb| tb.id.clone()))
                    });
                let tabs = term.map(|t| t.tabs).unwrap_or_default();
                tabs.into_iter()
                    .map(|tab| {
                        let is_active = active_id.as_deref() == Some(tab.id.as_str());
                        let cls = if is_active { "tab active" } else { "tab" };
                        let title = if tab.title.is_empty() {
                            "terminal".to_string()
                        } else {
                            tab.title.clone()
                        };
                        let id_sel = tab.id.clone();
                        let id_close = tab.id.clone();
                        view! {
                            <div class=cls on:click=move |_| select_tab(state, id_sel.clone())>
                                <span>{title}</span>
                                <button
                                    class="tab-close"
                                    on:click=move |ev: web_sys::MouseEvent| {
                                        ev.stop_propagation();
                                        close_tab(state, id_close.clone());
                                    }
                                >
                                    <Icon name="close" size=12 />
                                </button>
                            </div>
                        }
                            .into_any()
                    })
                    .collect::<Vec<_>>()
            }}
            <button class="tab-add" title="New terminal tab" on:click=move |_| open_tab(state)>
                <Icon name="plus" />
            </button>
        </div>

        <div class="terminal-area">
            {move || match active_surface.get() {
                Some(sid) => view! { <TerminalView surface_id=sid /> }.into_any(),
                None => {
                    view! {
                        <div class="empty-pane">
                            <div class="hero">
                                <h1>"No terminal yet"</h1>
                                <p class="tagline">"This worktree doesn't have a running terminal."</p>
                                <p class="hint">
                                    <button class="start-btn" on:click=move |_| open_tab(state)>
                                        "Start a terminal"
                                    </button>
                                </p>
                            </div>
                        </div>
                    }
                        .into_any()
                }
            }}
        </div>
    }
    .into_any()
}

/// Run a worktree command whose only arg is the selected worktree id, then
/// refresh the snapshot.
fn run_wt_cmd(state: AppState, cmd: &'static str) {
    let Some(worktree_id) = state.selection.get_untracked() else {
        return;
    };
    spawn_local(async move {
        match invoke::<_, ()>(cmd, &WorktreeIdArgs { worktree_id }).await {
            Ok(_) => state.refresh(),
            Err(e) => state.toast(format!("{cmd} failed: {e}"), "error"),
        }
    });
}

fn open_tab(state: AppState) {
    let Some(worktree_id) = state.selection.get_untracked() else {
        return;
    };
    spawn_local(async move {
        match invoke::<_, ()>("terminal_open_tab", &WorktreeIdArgs { worktree_id }).await {
            Ok(_) => state.reload_terminal(),
            Err(e) => state.toast(format!("Couldn't open terminal: {e}"), "error"),
        }
    });
}

fn select_tab(state: AppState, tab_id: String) {
    let Some(worktree_id) = state.selection.get_untracked() else {
        return;
    };
    spawn_local(async move {
        let _ = invoke::<_, ()>(
            "terminal_select_tab",
            &TerminalTabArgs { worktree_id, tab_id },
        )
        .await;
        state.reload_terminal();
    });
}

fn close_tab(state: AppState, tab_id: String) {
    let Some(worktree_id) = state.selection.get_untracked() else {
        return;
    };
    spawn_local(async move {
        let _ = invoke::<_, ()>(
            "terminal_close_tab",
            &TerminalTabArgs { worktree_id, tab_id },
        )
        .await;
        state.reload_terminal();
    });
}
