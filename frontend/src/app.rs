//! Root Leptos component and shared application state.
//!
//! `AppState` is a `Copy` bundle of signals shared via context. The shell wires
//! together the titlebar, sidebar, worktree detail pane, command palette,
//! settings modal and toast stack, and keeps the snapshot in sync with backend
//! events. Every backend call degrades gracefully: if a command is missing the
//! UI stays usable (empty states, toasts) rather than panicking.

use crate::detail::Detail;
use crate::icons::Icon;
use crate::model::*;
use crate::palette::CommandPalette;
use crate::settings::SettingsModal;
use crate::sidebar::Sidebar;
use crate::tauri::{invoke, invoke_no_args, listen_event};
use leptos::prelude::*;
use std::sync::atomic::{AtomicU64, Ordering};
use wasm_bindgen_futures::spawn_local;

/// Shared, cheaply-copyable handle to all top-level app signals.
#[derive(Clone, Copy)]
pub struct AppState {
    pub repos: RwSignal<Vec<RepoVm>>,
    pub selection: RwSignal<Option<String>>,
    pub terminal: RwSignal<Option<TerminalVm>>,
    pub info: RwSignal<Option<AppInfo>>,
    pub status: RwSignal<String>,
    pub palette_open: RwSignal<bool>,
    pub settings_open: RwSignal<bool>,
    pub sidebar_collapsed: RwSignal<bool>,
    pub toasts: RwSignal<Vec<Toast>>,
}

static NEXT_TOAST_ID: AtomicU64 = AtomicU64::new(1);

impl AppState {
    fn new() -> Self {
        Self {
            repos: RwSignal::new(Vec::new()),
            selection: RwSignal::new(None),
            terminal: RwSignal::new(None),
            info: RwSignal::new(None),
            status: RwSignal::new("connecting…".into()),
            palette_open: RwSignal::new(false),
            settings_open: RwSignal::new(false),
            sidebar_collapsed: RwSignal::new(false),
            toasts: RwSignal::new(Vec::new()),
        }
    }

    /// Push a transient toast that auto-dismisses after ~4s.
    pub fn toast(self, message: impl Into<String>, kind: impl Into<String>) {
        let id = NEXT_TOAST_ID.fetch_add(1, Ordering::Relaxed);
        let toast = Toast {
            id,
            message: message.into(),
            kind: kind.into(),
        };
        self.toasts.update(|v| v.push(toast));
        let toasts = self.toasts;
        spawn_local(async move {
            gloo_timers::future::TimeoutFuture::new(4000).await;
            toasts.update(|v| v.retain(|t| t.id != id));
        });
    }

    /// Re-fetch the repository snapshot. Keeps the existing state on error so a
    /// not-yet-wired backend simply shows the empty sidebar.
    pub fn refresh(self) {
        spawn_local(async move {
            match invoke_no_args::<AppSnapshot>("repos_snapshot").await {
                Ok(snap) => {
                    self.repos.set(snap.repositories);
                    // Only push a selection change when it actually differs, so
                    // routine refreshes don't tear down a live terminal.
                    if self.selection.get_untracked() != snap.selection {
                        self.selection.set(snap.selection);
                    }
                }
                Err(_) => self.status.set("offline".into()),
            }
        });
    }

    /// Load the terminal view-model for a worktree. Clears first so a stale
    /// terminal never flashes for the newly-selected worktree.
    pub fn load_terminal(self, worktree_id: String) {
        self.terminal.set(None);
        spawn_local(async move {
            match invoke::<_, TerminalVm>(
                "worktree_terminal",
                &WorktreeIdArgs { worktree_id },
            )
            .await
            {
                Ok(t) => self.terminal.set(Some(t)),
                Err(_) => self.terminal.set(Some(TerminalVm::default())),
            }
        });
    }

    /// Reload the terminal for the currently-selected worktree (after a tab op).
    pub fn reload_terminal(self) {
        if let Some(id) = self.selection.get_untracked() {
            self.load_terminal(id);
        }
    }
}

/// Find the repository id that owns the given worktree id.
pub fn repo_of_worktree(repos: &[RepoVm], worktree_id: &str) -> Option<String> {
    repos
        .iter()
        .find(|r| r.worktrees.iter().any(|w| w.id == worktree_id))
        .map(|r| r.id.clone())
}

/// Create a worktree on the repo that owns the current selection, else the first
/// repo. Refreshes the snapshot afterwards.
pub fn create_worktree(state: AppState) {
    let repos = state.repos.get_untracked();
    let repo_id = state
        .selection
        .get_untracked()
        .and_then(|sel| repo_of_worktree(&repos, &sel))
        .or_else(|| repos.first().map(|r| r.id.clone()));
    let Some(repository_id) = repo_id else {
        state.toast("Add a repository first", "error");
        return;
    };
    spawn_local(async move {
        match invoke::<_, ()>("worktree_create", &WorktreeCreateArgs { repository_id }).await {
            Ok(_) => state.refresh(),
            Err(e) => state.toast(format!("Couldn't create worktree: {e}"), "error"),
        }
    });
}

/// Ask the backend to suggest a worktree name for the active repo and surface
/// it as a toast. Used by the command palette.
pub fn suggest_worktree_name(state: AppState) {
    let repos = state.repos.get_untracked();
    let repo_id = state
        .selection
        .get_untracked()
        .and_then(|sel| repo_of_worktree(&repos, &sel))
        .or_else(|| repos.first().map(|r| r.id.clone()));
    let Some(repository_id) = repo_id else {
        state.toast("Add a repository first", "error");
        return;
    };
    spawn_local(async move {
        let args = AiSuggestArgs {
            repository_id,
            task_description: None,
        };
        match invoke::<_, String>("ai_suggest_worktree_name", &args).await {
            Ok(name) => state.toast(format!("Suggested name: {name}"), "info"),
            Err(e) => state.toast(format!("Couldn't suggest a name: {e}"), "error"),
        }
    });
}

/// Select a worktree (no-op if already selected). Drives terminal loading via
/// the selection effect in [`App`].
pub fn select_worktree(state: AppState, id: String) {
    if state.selection.get_untracked().as_deref() == Some(id.as_str()) {
        return;
    }
    state.selection.set(Some(id.clone()));
    spawn_local(async move {
        let _ = invoke::<_, ()>("select_worktree", &SelectWorktreeArgs { worktree_id: id }).await;
    });
}

#[component]
pub fn App() -> impl IntoView {
    let state = AppState::new();
    provide_context(state);

    // Initial connection probe + first snapshot.
    spawn_local(async move {
        match invoke_no_args::<AppInfo>("app_info").await {
            Ok(i) => {
                state.info.set(Some(i));
                state.status.set("connected".into());
            }
            Err(_) => state.status.set("offline".into()),
        }
    });
    state.refresh();

    // Backend -> frontend events.
    listen_event::<serde_json::Value, _>("repositories-changed", move |_| state.refresh());
    listen_event::<serde_json::Value, _>("selected-worktree-changed", move |_| state.refresh());
    listen_event::<ToastPayload, _>("toast", move |p| {
        let kind = if p.kind.is_empty() { "info".into() } else { p.kind };
        state.toast(p.message, kind);
    });

    // Whenever the selection changes, (re)load its terminal.
    Effect::new(move |_| match state.selection.get() {
        Some(id) => state.load_terminal(id),
        None => state.terminal.set(None),
    });

    // Global keyboard shortcuts: ⌘/Ctrl+K toggles the palette, Esc closes
    // whatever overlay is open.
    let handle = window_event_listener(leptos::ev::keydown, move |ev: web_sys::KeyboardEvent| {
        let key = ev.key();
        if (ev.meta_key() || ev.ctrl_key()) && key.eq_ignore_ascii_case("k") {
            ev.prevent_default();
            state.palette_open.update(|o| *o = !*o);
        } else if key == "Escape" {
            if state.palette_open.get_untracked() {
                state.palette_open.set(false);
            } else if state.settings_open.get_untracked() {
                state.settings_open.set(false);
            }
        }
    });
    on_cleanup(move || handle.remove());

    let add_repo = move |_| {
        spawn_local(async move {
            // Native folder picker via the Tauri dialog plugin.
            let picked = invoke_no_args::<Option<String>>("pick_repository_folder").await;
            let path = match picked {
                Ok(Some(path)) => path,
                Ok(None) => return, // user cancelled
                Err(e) => {
                    state.toast(format!("Couldn't open the folder picker: {e}"), "error");
                    return;
                }
            };
            match invoke::<_, ()>("repos_open", &ReposOpenArgs { paths: vec![path] }).await {
                Ok(_) => state.refresh(),
                Err(e) => state.toast(format!("Couldn't open: {e}"), "error"),
            }
        });
    };

    let workbench_style = move || {
        if state.sidebar_collapsed.get() {
            "grid-template-columns:1fr"
        } else {
            ""
        }
    };

    view! {
        <div class="app-shell">
            <header class="titlebar">
                <span class="brand">
                    <span class="logo">"S"</span>
                    "Supacode"
                </span>
                <span class="spacer"></span>
                <span class="status">{move || state.status.get()}</span>
                <button class="tbtn tbtn-labeled" on:click=add_repo>
                    <Icon name="plus" />
                    " Add repo"
                </button>
                <button
                    class="tbtn"
                    title="Settings"
                    on:click=move |_| state.settings_open.set(true)
                >
                    <Icon name="gear" />
                </button>
            </header>

            <div class="workbench" style=workbench_style>
                <Show when=move || !state.sidebar_collapsed.get()>
                    <Sidebar />
                </Show>
                <Detail />
            </div>

            <CommandPalette />
            <SettingsModal />
            <ToastStack />
        </div>
    }
}

#[component]
fn ToastStack() -> impl IntoView {
    let state = expect_context::<AppState>();
    view! {
        <div class="toast-stack">
            <For
                each=move || state.toasts.get()
                key=|t| t.id
                children=move |t| {
                    let cls = if t.kind == "error" { "toast error" } else { "toast" };
                    view! { <div class=cls>{t.message}</div> }
                }
            />
        </div>
    }
}
