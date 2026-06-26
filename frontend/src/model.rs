//! View-model structs (deserialized from backend command results / events) and
//! command-argument structs (serialized into Tauri command calls).
//!
//! VM structs use the backend's snake_case field names. Argument structs use
//! `camelCase` keys to match the `#[command]` parameter convention. Every field
//! is defensively `#[serde(default)]` so a backend that isn't fully wired up yet
//! (missing/extra fields) deserializes without panicking.

use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// View models (backend -> frontend)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct AppInfo {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub tagline: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct AppSnapshot {
    #[serde(default)]
    pub repositories: Vec<RepoVm>,
    #[serde(default)]
    pub selection: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct RepoVm {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub initials: String,
    #[serde(default)]
    pub color: Option<String>,
    /// "git" | "folder"
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub worktrees: Vec<WorktreeVm>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct WorktreeVm {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub subtitle: Option<String>,
    #[serde(default)]
    pub is_pinned: bool,
    #[serde(default)]
    pub is_archived: bool,
    #[serde(default)]
    pub is_main: bool,
    /// "idle" | "working" | "awaiting_input"
    #[serde(default)]
    pub presence: String,
    /// Raw SkillAgent identifier, if an agent is attached.
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub added_lines: Option<i64>,
    #[serde(default)]
    pub removed_lines: Option<i64>,
    #[serde(default)]
    pub has_pull_request: bool,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct TerminalVm {
    #[serde(default)]
    pub tabs: Vec<TabVm>,
    #[serde(default)]
    pub active_tab: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct TabVm {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub surface_ids: Vec<String>,
    #[serde(default)]
    pub active_surface: Option<String>,
    #[serde(default)]
    pub tint: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct PaletteItemVm {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub subtitle: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub shortcut: Option<String>,
}

/// Payload of the `toast` backend event.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct ToastPayload {
    #[serde(default)]
    pub message: String,
    /// "info" | "error"
    #[serde(default)]
    pub kind: String,
}

/// An in-flight toast notification rendered in the toast stack.
#[derive(Clone, Debug, PartialEq)]
pub struct Toast {
    pub id: u64,
    pub message: String,
    pub kind: String,
}

// ---------------------------------------------------------------------------
// Command arguments (frontend -> backend), camelCase keys
// ---------------------------------------------------------------------------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReposOpenArgs {
    pub paths: Vec<String>,
}

/// Shared shape for any command whose only argument is a worktree id.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeIdArgs {
    pub worktree_id: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SelectWorktreeArgs {
    pub worktree_id: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeCreateArgs {
    pub repository_id: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalTabArgs {
    pub worktree_id: String,
    pub tab_id: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandRunArgs {
    pub command_id: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsSetArgs {
    pub key: String,
    pub value: serde_json::Value,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AiSuggestArgs {
    pub repository_id: String,
    pub task_description: Option<String>,
}
