//! The app-side control socket: a `tokio` `UnixListener` (via `supacode-ipc`)
//! that the `supacode` CLI connects to. Mutating commands arrive as
//! `supacode://` deeplinks; reads arrive as queries. This is the inverse of the
//! CLI's `SocketClient`.

use std::collections::BTreeMap;

use tauri::{Emitter, Manager};

use supacode_core::deeplink::{parse_deeplink, Deeplink, WorktreeAction};
use supacode_core::WorktreeId;
use supacode_ipc::{Listener, SocketHandler, SocketRequest, SocketResponse};

use crate::repositories;
use crate::state::AppState;

/// Routes CLI socket requests into the orchestration layer.
pub struct ControlHandler {
    app: tauri::AppHandle,
}

impl ControlHandler {
    pub fn new(app: tauri::AppHandle) -> Self {
        Self { app }
    }
}

impl SocketHandler for ControlHandler {
    async fn handle(&self, request: SocketRequest) -> SocketResponse {
        match request {
            SocketRequest::Command { deeplink, .. } => self.handle_command(&deeplink).await,
            SocketRequest::Query { resource, .. } => self.handle_query(&resource).await,
        }
    }
}

impl ControlHandler {
    async fn handle_command(&self, deeplink: &str) -> SocketResponse {
        let Some(link) = parse_deeplink(deeplink) else {
            return SocketResponse::err("Unrecognized deeplink");
        };
        let state = self.app.state::<AppState>();
        match link {
            Deeplink::Open => {
                if let Some(window) = self.app.get_webview_window("main") {
                    let _ = window.set_focus();
                }
                SocketResponse::ok()
            }
            Deeplink::Help => {
                let _ = self.app.emit("open-settings", "developer");
                SocketResponse::ok()
            }
            Deeplink::Settings { section } => {
                let _ = self
                    .app
                    .emit("open-settings", section.map(|s| format!("{s:?}")));
                SocketResponse::ok()
            }
            Deeplink::RepoOpen { path } => {
                {
                    let mut inner = state.inner.lock().await;
                    if !inner.roots.contains(&path) {
                        inner.roots.push(path);
                    }
                }
                let roots = state.inner.lock().await.roots.clone();
                let _ = state.settings.update(|s| s.repository_roots = roots);
                repositories::reload_repositories(&state).await;
                let _ = self.app.emit("repositories-changed", ());
                SocketResponse::ok()
            }
            Deeplink::Worktree { id, action } => self.handle_worktree(&state, id, action).await,
            _ => SocketResponse::ok(),
        }
    }

    async fn handle_worktree(
        &self,
        state: &AppState,
        id: WorktreeId,
        action: WorktreeAction,
    ) -> SocketResponse {
        match action {
            WorktreeAction::Select => {
                let worktree = {
                    let mut inner = state.inner.lock().await;
                    inner.selection = Some(id.clone());
                    inner.find_worktree(&id)
                };
                if let Some(wt) = worktree {
                    let mut term = state.terminal.lock().await;
                    term.set_selected_worktree(id.clone());
                    let _ = term.ensure_initial_tab(&wt);
                }
                let _ = self.app.emit("selected-worktree-changed", ());
                SocketResponse::ok()
            }
            WorktreeAction::Pin | WorktreeAction::Unpin | WorktreeAction::Archive
            | WorktreeAction::Unarchive => {
                let mut inner = state.inner.lock().await;
                if let Some(repo_id) = inner.repository_of(&id) {
                    match action {
                        WorktreeAction::Pin => inner.sidebar.pin(&repo_id, &id),
                        WorktreeAction::Unpin => inner.sidebar.unpin(&repo_id, &id),
                        WorktreeAction::Unarchive => inner.sidebar.unarchive(&repo_id, &id),
                        WorktreeAction::Archive => {
                            let from = inner
                                .sidebar
                                .current_bucket(&repo_id, &id)
                                .unwrap_or(supacode_core::SidebarBucket::Unpinned);
                            inner.sidebar.archive(&repo_id, &id, from, chrono::Utc::now());
                        }
                        _ => {}
                    }
                    let _ = supacode_sidebar::save(&inner.sidebar);
                    drop(inner);
                    let _ = self.app.emit("repositories-changed", ());
                }
                SocketResponse::ok()
            }
            _ => SocketResponse::ok(),
        }
    }

    async fn handle_query(&self, resource: &str) -> SocketResponse {
        let state = self.app.state::<AppState>();
        let inner = state.inner.lock().await;
        let mut rows: Vec<BTreeMap<String, String>> = Vec::new();
        match resource {
            "repos" => {
                for repo in &inner.repositories {
                    let mut row = BTreeMap::new();
                    row.insert("id".into(), repo.id.to_string());
                    row.insert("name".into(), repo.name.clone());
                    row.insert(
                        "kind".into(),
                        if repo.is_git_repository() { "git" } else { "folder" }.into(),
                    );
                    rows.push(row);
                }
            }
            "worktrees" => {
                for repo in &inner.repositories {
                    for wt in &repo.worktrees {
                        let mut row = BTreeMap::new();
                        row.insert("id".into(), wt.id.to_string());
                        row.insert("name".into(), wt.name.clone());
                        row.insert("repository".into(), repo.name.clone());
                        rows.push(row);
                    }
                }
            }
            _ => return SocketResponse::err("Unknown query resource"),
        }
        SocketResponse::query(rows)
    }
}

/// Bind the control socket and serve it on a background task. Best-effort: a
/// bind failure is logged but doesn't stop the app. The bind itself must run
/// inside the tokio runtime (it registers with the reactor), so it happens
/// inside the spawned task, not synchronously in `setup`.
pub fn spawn(app: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        match Listener::bind_current(ControlHandler::new(app)) {
            Ok(listener) => {
                tracing::info!("control socket listening at {}", listener.path().display());
                if let Err(e) = listener.run().await {
                    tracing::warn!("control socket stopped: {e}");
                }
            }
            Err(e) => tracing::warn!("could not bind control socket: {e}"),
        }
    });
}
