//! Repository/worktree orchestration: load the roster from tracked roots,
//! reconcile the curated sidebar, and project the serializable snapshot the
//! Leptos sidebar renders. A pragmatic port of `RepositoriesFeature` (spec 07);
//! the agent-presence / PR / diff-stat overlays are layered on separately.

use std::path::Path;

use serde::Serialize;
use supacode_core::{
    Repository, RepositoryKind, RepositoryLocation, Worktree, WorktreeLocation,
};

use crate::state::AppState;

#[derive(Serialize)]
pub struct AppSnapshot {
    pub repositories: Vec<RepoVm>,
    pub selection: Option<String>,
}

#[derive(Serialize)]
pub struct RepoVm {
    pub id: String,
    pub name: String,
    pub initials: String,
    pub color: Option<String>,
    pub kind: String,
    pub worktrees: Vec<WorktreeVm>,
}

#[derive(Serialize)]
pub struct WorktreeVm {
    pub id: String,
    pub name: String,
    pub branch: Option<String>,
    pub subtitle: Option<String>,
    pub is_pinned: bool,
    pub is_archived: bool,
    pub is_main: bool,
    pub presence: String,
    pub agent: Option<String>,
    pub added_lines: Option<i64>,
    pub removed_lines: Option<i64>,
    pub has_pull_request: bool,
}

/// Rebuild the in-memory roster from the tracked roots, reconcile + persist the
/// sidebar, and drop a now-invalid selection.
pub async fn reload_repositories(state: &AppState) {
    let roots = { state.inner.lock().await.roots.clone() };
    let mut repos = Vec::new();
    for root in &roots {
        let path = Path::new(root);
        if !state.git.root_directory_exists(path) {
            continue;
        }
        if state.git.is_git_repository(path) {
            if let Ok(worktrees) = state.git.worktrees(path).await {
                let name = Repository::name_for(root);
                repos.push(Repository::new(
                    RepositoryLocation::local(root.clone()),
                    RepositoryKind::Git,
                    name,
                    worktrees,
                ));
            }
        } else {
            // A plain directory becomes a folder repo with one synthetic worktree.
            let name = Repository::name_for(root);
            let mut wt = Worktree::new(
                WorktreeLocation::local(root.clone(), root.clone()),
                RepositoryKind::Folder,
                name.clone(),
            );
            wt.is_attached = false;
            repos.push(Repository::new(
                RepositoryLocation::local(root.clone()),
                RepositoryKind::Folder,
                name,
                vec![wt],
            ));
        }
    }

    let mut inner = state.inner.lock().await;
    supacode_sidebar::reconcile(&mut inner.sidebar, &repos);
    if let Err(e) = supacode_sidebar::save(&inner.sidebar) {
        tracing::warn!("failed to persist sidebar.json: {e}");
    }
    if let Some(sel) = inner.selection.clone() {
        let still_live = repos
            .iter()
            .any(|r| r.worktrees.iter().any(|w| w.id == sel));
        if !still_live {
            inner.selection = None;
        }
    }
    inner.repositories = repos;
}

/// Project the current roster + curated order into the sidebar snapshot.
pub async fn snapshot(state: &AppState) -> AppSnapshot {
    let inner = state.inner.lock().await;
    let mut repo_vms = Vec::new();
    for repo in &inner.repositories {
        let rows = supacode_sidebar::ordered_rows(&inner.sidebar, repo);
        let mut worktrees = Vec::new();
        for row in rows {
            let Some(wt) = repo.worktrees.iter().find(|w| w.id == row.worktree_id) else {
                continue;
            };
            let display = row
                .item
                .title
                .clone()
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| wt.name.clone());
            worktrees.push(WorktreeVm {
                id: wt.id.to_string(),
                name: display,
                branch: Some(wt.name.clone()),
                subtitle: (!wt.detail.is_empty()).then(|| wt.detail.clone()),
                is_pinned: row.is_pinned(),
                is_archived: row.is_archived(),
                is_main: row.is_main(),
                presence: "idle".to_string(),
                agent: None,
                added_lines: None,
                removed_lines: None,
                has_pull_request: false,
            });
        }
        repo_vms.push(RepoVm {
            id: repo.id.to_string(),
            name: repo.name.clone(),
            initials: repo.initials(),
            color: row_color(&inner.sidebar, &repo.id),
            kind: if repo.is_git_repository() {
                "git".to_string()
            } else {
                "folder".to_string()
            },
            worktrees,
        });
    }
    AppSnapshot {
        repositories: repo_vms,
        selection: inner.selection.as_ref().map(|w| w.to_string()),
    }
}

/// The per-repository accent color the user customized, as CSS.
fn row_color(
    sidebar: &supacode_sidebar::SidebarState,
    repo_id: &supacode_core::RepositoryId,
) -> Option<String> {
    sidebar
        .sections
        .get(repo_id)
        .and_then(|s| s.color.as_ref())
        .map(|c| c.css())
}
