//! Shared application state held by Tauri (`tauri::Manager::manage`).
//!
//! Owns the ported "clients" (git, github, ai, settings) and the mutable
//! orchestration state (roots, repository roster, curated sidebar, selection)
//! plus the terminal manager. Mutable state lives behind async `Mutex`es so
//! command handlers can hold them across `await`s on the git client.

use std::sync::Arc;
use tokio::sync::Mutex;

use supacode_ai::AiClient;
use supacode_core::{Repository, Worktree, WorktreeId};
use supacode_git::{GitClient, LiveGitClient};
use supacode_github::{GhCliGithubClient, GithubClient};
use supacode_settings::{LiveSettingsFileStorage, SettingsStore};
use supacode_sidebar::SidebarState;
use supacode_terminal::WorktreeTerminalManager;

use crate::pty_backend::TauriPtyBackend;

/// The mutable orchestration state (everything that changes as the user works).
pub struct Inner {
    /// Tracked repository roots (local absolute paths / remote ids).
    pub roots: Vec<String>,
    /// The in-memory roster, rebuilt on each load from disk/git.
    pub repositories: Vec<Repository>,
    /// The curated sidebar (pinned/unpinned/archived buckets), persisted.
    pub sidebar: SidebarState,
    /// The single selected worktree, if any.
    pub selection: Option<WorktreeId>,
}

/// Root application state.
pub struct AppState {
    pub git: Arc<dyn GitClient>,
    pub github: Arc<dyn GithubClient>,
    pub ai: AiClient,
    pub settings: SettingsStore<LiveSettingsFileStorage>,
    pub inner: Mutex<Inner>,
    pub terminal: Mutex<WorktreeTerminalManager>,
    /// The PTY backend, kept alongside the manager so commands can read a
    /// surface's retained output for replay.
    pub pty: Arc<TauriPtyBackend>,
}

impl AppState {
    /// Build the state, hydrating roots + the curated sidebar synchronously from
    /// disk. The repository roster is loaded asynchronously after launch.
    pub fn new(terminal: WorktreeTerminalManager, pty: Arc<TauriPtyBackend>) -> Self {
        let settings = SettingsStore::load_default_path(LiveSettingsFileStorage);
        let roots = settings.with(|s| s.repository_roots.clone());
        let sidebar = supacode_sidebar::load();
        Self {
            git: Arc::new(LiveGitClient::new()),
            github: Arc::new(GhCliGithubClient::new()),
            ai: AiClient::new(),
            settings,
            inner: Mutex::new(Inner {
                roots,
                repositories: Vec::new(),
                sidebar,
                selection: None,
            }),
            terminal: Mutex::new(terminal),
            pty,
        }
    }
}

impl Inner {
    /// Find a worktree by id across the roster (cloned for use outside the lock).
    pub fn find_worktree(&self, id: &WorktreeId) -> Option<Worktree> {
        self.repositories
            .iter()
            .find_map(|r| r.worktrees.iter().find(|w| &w.id == id).cloned())
    }

    /// The repository id that owns a worktree id.
    pub fn repository_of(&self, id: &WorktreeId) -> Option<supacode_core::RepositoryId> {
        self.repositories
            .iter()
            .find(|r| r.worktrees.iter().any(|w| &w.id == id))
            .map(|r| r.id.clone())
    }
}
