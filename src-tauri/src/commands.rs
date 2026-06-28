//! Tauri command handlers — the IPC boundary the Leptos frontend calls into.
//! Argument names are snake_case here; the frontend sends camelCase, which Tauri
//! maps automatically.

use std::collections::HashSet;
use std::path::PathBuf;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde::Serialize;
use tauri::{AppHandle, Emitter, State};
use tauri_plugin_dialog::DialogExt;
use uuid::Uuid;

use supacode_ai::NameContext;
use supacode_core::{RepositoryId, SidebarBucket, WorktreeId};
use supacode_git::CreateWorktreeOptions;
use supacode_settings::SupacodePaths;
use supacode_terminal::WorktreeTerminalState;

use crate::repositories::{self, AppSnapshot};
use crate::state::AppState;

// ---------------------------------------------------------------------------
// Connectivity
// ---------------------------------------------------------------------------

#[derive(Serialize)]
pub struct AppInfo {
    pub name: String,
    pub version: String,
    pub tagline: String,
}

#[tauri::command]
pub fn ping(name: String) -> String {
    format!("pong: {name}")
}

#[tauri::command]
pub fn app_info() -> AppInfo {
    AppInfo {
        name: "Supacode".to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        tagline: "Native command center for terminal coding agents".to_string(),
    }
}

// ---------------------------------------------------------------------------
// Repositories / sidebar
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn repos_snapshot(state: State<'_, AppState>) -> Result<AppSnapshot, String> {
    Ok(repositories::snapshot(&state).await)
}

#[tauri::command]
pub async fn repos_refresh(state: State<'_, AppState>, app: AppHandle) -> Result<(), String> {
    repositories::reload_repositories(&state).await;
    let _ = app.emit("repositories-changed", ());
    Ok(())
}

#[tauri::command]
pub async fn repos_open(
    state: State<'_, AppState>,
    app: AppHandle,
    paths: Vec<String>,
) -> Result<(), String> {
    {
        let mut inner = state.inner.lock().await;
        for p in paths {
            let p = p.trim().to_string();
            if !p.is_empty() && !inner.roots.contains(&p) {
                inner.roots.push(p);
            }
        }
    }
    let roots = state.inner.lock().await.roots.clone();
    let _ = state.settings.update(|s| s.repository_roots = roots);
    repositories::reload_repositories(&state).await;
    let _ = app.emit("repositories-changed", ());
    Ok(())
}

/// Open a native folder picker and return the chosen absolute path, or `None`
/// if the user cancelled. The frontend feeds the result to `repos_open`.
#[tauri::command]
pub async fn pick_repository_folder(app: AppHandle) -> Result<Option<String>, String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title("Add a repository or folder")
        .pick_folder(move |picked| {
            let _ = tx.send(picked);
        });
    match rx.await {
        Ok(Some(file_path)) => Ok(file_path
            .into_path()
            .ok()
            .map(|p| p.to_string_lossy().into_owned())),
        _ => Ok(None),
    }
}

#[tauri::command]
pub async fn select_worktree(
    state: State<'_, AppState>,
    app: AppHandle,
    worktree_id: String,
) -> Result<(), String> {
    let id = WorktreeId::new(worktree_id);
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
    let _ = app.emit("selected-worktree-changed", ());
    Ok(())
}

#[tauri::command]
pub async fn worktree_create(
    state: State<'_, AppState>,
    app: AppHandle,
    repository_id: String,
) -> Result<(), String> {
    let repo_id = RepositoryId::new(repository_id);
    let root: PathBuf = {
        let inner = state.inner.lock().await;
        let Some(repo) = inner.repositories.iter().find(|r| r.id == repo_id) else {
            return Err("Repository not found".into());
        };
        if !repo.is_git_repository() {
            return Err("Worktrees are only supported for git repositories".into());
        }
        PathBuf::from(repo.root_path())
    };

    let mut existing: HashSet<String> = {
        let inner = state.inner.lock().await;
        inner
            .repositories
            .iter()
            .find(|r| r.id == repo_id)
            .map(|r| r.worktrees.iter().map(|w| w.name.clone()).collect())
            .unwrap_or_default()
    };
    if let Ok(branches) = state.git.local_branch_names(&root).await {
        existing.extend(branches);
    }

    let ctx = NameContext::new(None, None);
    let name = state
        .ai
        .suggest_worktree_name(&ctx, &existing)
        .await
        .map_err(|e| e.to_string())?;

    let options = CreateWorktreeOptions {
        name,
        repository_root: root.clone(),
        base_directory: SupacodePaths::repository_directory(&root),
        copy_ignored: false,
        copy_untracked: false,
        base_ref: None,
        dir_override: None,
    };
    state
        .git
        .create_worktree(options)
        .await
        .map_err(|e| e.to_string())?;

    repositories::reload_repositories(&state).await;
    let _ = app.emit("repositories-changed", ());
    Ok(())
}

#[tauri::command]
pub async fn worktree_pin(
    state: State<'_, AppState>,
    app: AppHandle,
    worktree_id: String,
) -> Result<(), String> {
    mutate_bucket(&state, &worktree_id, |sidebar, repo, id| sidebar.pin(repo, id)).await;
    let _ = app.emit("repositories-changed", ());
    Ok(())
}

#[tauri::command]
pub async fn worktree_unpin(
    state: State<'_, AppState>,
    app: AppHandle,
    worktree_id: String,
) -> Result<(), String> {
    mutate_bucket(&state, &worktree_id, |sidebar, repo, id| sidebar.unpin(repo, id)).await;
    let _ = app.emit("repositories-changed", ());
    Ok(())
}

#[tauri::command]
pub async fn worktree_archive(
    state: State<'_, AppState>,
    app: AppHandle,
    worktree_id: String,
) -> Result<(), String> {
    let now = chrono::Utc::now();
    mutate_bucket(&state, &worktree_id, move |sidebar, repo, id| {
        let from = sidebar
            .current_bucket(repo, id)
            .unwrap_or(SidebarBucket::Unpinned);
        sidebar.archive(repo, id, from, now);
    })
    .await;
    let _ = app.emit("repositories-changed", ());
    Ok(())
}

#[tauri::command]
pub async fn worktree_unarchive(
    state: State<'_, AppState>,
    app: AppHandle,
    worktree_id: String,
) -> Result<(), String> {
    mutate_bucket(&state, &worktree_id, |sidebar, repo, id| {
        sidebar.unarchive(repo, id)
    })
    .await;
    let _ = app.emit("repositories-changed", ());
    Ok(())
}

#[tauri::command]
pub async fn worktree_delete(
    state: State<'_, AppState>,
    app: AppHandle,
    worktree_id: String,
) -> Result<(), String> {
    let id = WorktreeId::new(worktree_id);
    let (worktree, repo_id) = {
        let inner = state.inner.lock().await;
        (inner.find_worktree(&id), inner.repository_of(&id))
    };

    if let Some(wt) = &worktree {
        // The main worktree (working dir == repo root) is not deletable here.
        if wt.working_directory() == wt.repository_root() {
            return Err("Deleting the main worktree is not allowed".into());
        }
        if wt.kind.is_git() {
            // Default to keeping branches; the setting can refine this later.
            state
                .git
                .remove_worktree(wt, true)
                .await
                .map_err(|e| e.to_string())?;
        }
    }
    if let Some(repo_id) = repo_id {
        let mut inner = state.inner.lock().await;
        inner
            .sidebar
            .remove_anywhere(&repo_id, &id, &SidebarBucket::ALL);
        let _ = supacode_sidebar::save(&inner.sidebar);
    }
    repositories::reload_repositories(&state).await;
    let _ = app.emit("repositories-changed", ());
    Ok(())
}

/// Helper: look up the repo owning `worktree_id`, run a sidebar mutation, persist.
async fn mutate_bucket<F>(state: &AppState, worktree_id: &str, f: F)
where
    F: FnOnce(&mut supacode_sidebar::SidebarState, &RepositoryId, &WorktreeId),
{
    let id = WorktreeId::new(worktree_id.to_string());
    let mut inner = state.inner.lock().await;
    if let Some(repo_id) = inner.repository_of(&id) {
        f(&mut inner.sidebar, &repo_id, &id);
        let _ = supacode_sidebar::save(&inner.sidebar);
    }
}

// ---------------------------------------------------------------------------
// Terminal
// ---------------------------------------------------------------------------

#[derive(Serialize, Default)]
pub struct TerminalVm {
    pub tabs: Vec<TabVm>,
    pub active_tab: Option<String>,
}

#[derive(Serialize)]
pub struct TabVm {
    pub id: String,
    pub title: String,
    pub surface_ids: Vec<String>,
    pub active_surface: Option<String>,
    pub tint: Option<String>,
}

fn build_terminal_vm(state: Option<&WorktreeTerminalState>) -> TerminalVm {
    let Some(s) = state else {
        return TerminalVm::default();
    };
    let mut tabs = Vec::new();
    for tab in &s.tabs.tabs {
        let surface_ids: Vec<String> = s
            .tab_surface_ids(tab.id)
            .iter()
            .map(|u| u.to_string())
            .collect();
        let active_surface = s
            .focused_surface(tab.id)
            .map(|u| u.to_string())
            .or_else(|| surface_ids.first().cloned());
        tabs.push(TabVm {
            id: tab.id.uuid().to_string(),
            title: tab.display_title().to_string(),
            surface_ids,
            active_surface,
            tint: tab.tint_color.as_ref().map(|c| c.css()),
        });
    }
    TerminalVm {
        active_tab: s.tabs.selected_tab_id().map(|t| t.uuid().to_string()),
        tabs,
    }
}

#[tauri::command]
pub async fn worktree_terminal(
    state: State<'_, AppState>,
    worktree_id: String,
) -> Result<TerminalVm, String> {
    let id = WorktreeId::new(worktree_id);
    let worktree = { state.inner.lock().await.find_worktree(&id) };
    let Some(wt) = worktree else {
        return Ok(TerminalVm::default());
    };
    let mut term = state.terminal.lock().await;
    let _ = term.ensure_initial_tab(&wt);
    Ok(build_terminal_vm(term.state(&id)))
}

#[tauri::command]
pub async fn terminal_open_tab(
    state: State<'_, AppState>,
    worktree_id: String,
) -> Result<(), String> {
    let id = WorktreeId::new(worktree_id);
    let worktree = { state.inner.lock().await.find_worktree(&id) };
    if let Some(wt) = worktree {
        let mut term = state.terminal.lock().await;
        let _ = term.create_tab(&wt);
    }
    Ok(())
}

#[tauri::command]
pub async fn terminal_close_tab(
    state: State<'_, AppState>,
    worktree_id: String,
    tab_id: String,
) -> Result<(), String> {
    let id = WorktreeId::new(worktree_id);
    let worktree = { state.inner.lock().await.find_worktree(&id) };
    if let (Some(wt), Ok(uuid)) = (worktree, Uuid::parse_str(&tab_id)) {
        let mut term = state.terminal.lock().await;
        let _ = term.close_tab(&wt, supacode_terminal::TerminalTabId::from_uuid(uuid));
    }
    Ok(())
}

#[tauri::command]
pub async fn terminal_select_tab(
    _state: State<'_, AppState>,
    _worktree_id: String,
    _tab_id: String,
) -> Result<(), String> {
    // Active-tab selection is tracked client-side; nothing to persist yet.
    Ok(())
}

#[tauri::command]
pub async fn pty_write(
    state: State<'_, AppState>,
    surface_id: String,
    data: String,
) -> Result<(), String> {
    if let Ok(uuid) = Uuid::parse_str(&surface_id) {
        let term = state.terminal.lock().await;
        let _ = term.write(uuid, data.as_bytes());
    }
    Ok(())
}

#[tauri::command]
pub async fn pty_resize(
    state: State<'_, AppState>,
    surface_id: String,
    cols: u16,
    rows: u16,
) -> Result<(), String> {
    if let Ok(uuid) = Uuid::parse_str(&surface_id) {
        let term = state.terminal.lock().await;
        let _ = term.resize(uuid, cols, rows);
    }
    Ok(())
}

/// The retained output for a surface (base64), so a freshly-mounted terminal can
/// repaint everything the shell printed before the webview attached — chiefly
/// the first prompt, which is emitted before any listener exists.
#[tauri::command]
pub async fn pty_snapshot(
    state: State<'_, AppState>,
    surface_id: String,
) -> Result<String, String> {
    let Ok(uuid) = Uuid::parse_str(&surface_id) else {
        return Ok(String::new());
    };
    Ok(STANDARD.encode(state.pty.snapshot(uuid)))
}

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn settings_get(state: State<'_, AppState>) -> Result<serde_json::Value, String> {
    let global = state.settings.with(|s| s.global.clone());
    serde_json::to_value(&global).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn settings_set(
    state: State<'_, AppState>,
    key: String,
    value: serde_json::Value,
) -> Result<(), String> {
    state
        .settings
        .update(|s| {
            if let Ok(serde_json::Value::Object(mut obj)) = serde_json::to_value(&s.global) {
                obj.insert(key.clone(), value.clone());
                if let Ok(global) = serde_json::from_value(serde_json::Value::Object(obj)) {
                    s.global = global;
                }
            }
        })
        .map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// AI (rig)
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn ai_suggest_worktree_name(
    state: State<'_, AppState>,
    repository_id: String,
    task_description: Option<String>,
) -> Result<String, String> {
    let repo_id = RepositoryId::new(repository_id);
    let existing: HashSet<String> = {
        let inner = state.inner.lock().await;
        inner
            .repositories
            .iter()
            .find(|r| r.id == repo_id)
            .map(|r| r.worktrees.iter().map(|w| w.name.clone()).collect())
            .unwrap_or_default()
    };
    let ctx = NameContext::new(task_description, None);
    state
        .ai
        .suggest_worktree_name(&ctx, &existing)
        .await
        .map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// Command palette
// ---------------------------------------------------------------------------

#[derive(Serialize)]
pub struct PaletteItemVm {
    pub id: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub icon: Option<String>,
    pub shortcut: Option<String>,
}

#[tauri::command]
pub async fn command_palette_items() -> Result<Vec<PaletteItemVm>, String> {
    Ok(vec![
        PaletteItemVm {
            id: "new-worktree".into(),
            title: "New Worktree".into(),
            subtitle: Some("Create a worktree in the selected repo".into()),
            icon: Some("plus".into()),
            shortcut: None,
        },
        PaletteItemVm {
            id: "refresh".into(),
            title: "Refresh Repositories".into(),
            subtitle: None,
            icon: Some("refresh".into()),
            shortcut: None,
        },
        PaletteItemVm {
            id: "settings".into(),
            title: "Open Settings".into(),
            subtitle: None,
            icon: Some("gear".into()),
            shortcut: None,
        },
    ])
}

#[tauri::command]
pub async fn command_run(
    state: State<'_, AppState>,
    app: AppHandle,
    command_id: String,
) -> Result<(), String> {
    if command_id == "refresh" {
        repositories::reload_repositories(&state).await;
        let _ = app.emit("repositories-changed", ());
    }
    Ok(())
}
