//! `Repository` and `Worktree` value types, ported from `Domain/Repository.swift`
//! and `Domain/Worktree.swift`.

use crate::ids::{RepositoryId, WorktreeId};
use crate::location::{RepositoryKind, RepositoryLocation, WorktreeLocation};
use crate::remote::RemoteHost;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// A single git worktree (or a folder-synthetic worktree).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Worktree {
    pub id: WorktreeId,
    pub location: WorktreeLocation,
    pub kind: RepositoryKind,
    pub name: String,
    #[serde(default)]
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<DateTime<Utc>>,
    /// The admin entry exists but the working dir is gone on disk.
    #[serde(default)]
    pub is_missing: bool,
    /// `false` for detached-HEAD git worktrees and folder synthetics.
    #[serde(default = "default_true")]
    pub is_attached: bool,
}

fn default_true() -> bool {
    true
}

impl Worktree {
    pub fn new(location: WorktreeLocation, kind: RepositoryKind, name: impl Into<String>) -> Self {
        let id = location.id();
        Self {
            id,
            location,
            kind,
            name: name.into(),
            detail: String::new(),
            created_at: None,
            is_missing: false,
            is_attached: true,
        }
    }

    pub fn host(&self) -> Option<&RemoteHost> {
        self.location.host()
    }

    pub fn working_directory(&self) -> &str {
        self.location.working_directory()
    }

    pub fn repository_root(&self) -> &str {
        self.location.repository_root()
    }

    pub fn local_working_directory(&self) -> Option<&str> {
        self.location.local_working_directory()
    }

    pub fn is_folder(&self) -> bool {
        self.kind.is_folder()
    }

    /// Copy with a new display name, preserving `location` (and thus host/id).
    pub fn renamed(&self, new_name: impl Into<String>) -> Worktree {
        let mut copy = self.clone();
        copy.name = new_name.into();
        copy
    }

    /// Base environment variables for Supacode scripts (supplemented per-surface).
    pub fn script_environment(&self) -> HashMap<String, String> {
        let mut env = HashMap::new();
        env.insert(
            "SUPACODE_WORKTREE_PATH".to_string(),
            self.working_directory().to_string(),
        );
        env.insert(
            "SUPACODE_ROOT_PATH".to_string(),
            self.repository_root().to_string(),
        );
        env
    }
}

/// A repository: a git repo or a plain directory, with its worktrees.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Repository {
    pub id: RepositoryId,
    pub location: RepositoryLocation,
    pub kind: RepositoryKind,
    pub name: String,
    /// Insertion-ordered worktrees. Mirrors `IdentifiedArrayOf<Worktree>`.
    pub worktrees: Vec<Worktree>,
}

impl Repository {
    pub fn new(
        location: RepositoryLocation,
        kind: RepositoryKind,
        name: impl Into<String>,
        worktrees: Vec<Worktree>,
    ) -> Self {
        let id = location.id();
        Self {
            id,
            location,
            kind,
            name: name.into(),
            worktrees,
        }
    }

    pub fn host(&self) -> Option<&RemoteHost> {
        self.location.host()
    }

    pub fn is_git_repository(&self) -> bool {
        self.kind.is_git()
    }

    pub fn root_path(&self) -> &str {
        self.location.display_path()
    }

    pub fn local_root_path(&self) -> Option<&str> {
        self.location.local_root_path()
    }

    /// Copy swapping only the worktree set, preserving `location` and `kind`.
    pub fn with_worktrees(&self, worktrees: Vec<Worktree>) -> Repository {
        let mut copy = self.clone();
        copy.worktrees = worktrees;
        copy
    }

    pub fn worktree(&self, id: &WorktreeId) -> Option<&Worktree> {
        self.worktrees.iter().find(|w| &w.id == id)
    }

    pub fn initials(&self) -> String {
        Self::initials_from(&self.name)
    }

    /// Synthetic worktree id for a local folder repository: the repo root path.
    pub fn folder_worktree_id(root_path: &str) -> WorktreeId {
        WorktreeId::new(RepositoryLocation::local(root_path).id().into_inner())
    }

    /// Shared trim + fallback for the sidebar header and the highlight-row tag.
    pub fn sidebar_display_name(custom: Option<&str>, fallback: &str) -> String {
        match custom.map(str::trim) {
            Some(trimmed) if !trimmed.is_empty() => trimmed.to_string(),
            _ => fallback.to_string(),
        }
    }

    /// Derive a display name from a root path's last component, unwrapping a
    /// `.bare` / `.git` metadata directory to its parent.
    pub fn name_for(root_path: &str) -> String {
        let trimmed = root_path.trim_end_matches('/');
        let name = trimmed.rsplit('/').next().unwrap_or("");
        if name == ".bare" || name == ".git" {
            let parent = trimmed
                .trim_end_matches(name)
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .unwrap_or("");
            if !parent.is_empty() && parent != "/" {
                return parent.to_string();
            }
        }
        if name.is_empty() {
            return root_path.to_string();
        }
        name.to_string()
    }

    /// Up-to-two-character uppercased initials from a name, ported faithfully
    /// from `Repository.initials(from:)`.
    pub fn initials_from(name: &str) -> String {
        let mut parts: Vec<String> = Vec::new();
        let mut current = String::new();
        for ch in name.chars() {
            if ch.is_alphanumeric() {
                current.push(ch);
            } else if !current.is_empty() {
                parts.push(std::mem::take(&mut current));
            }
        }
        if !current.is_empty() {
            parts.push(current);
        }
        let initials: String = if parts.len() >= 2 {
            let first: String = parts[0].chars().take(1).collect();
            let second: String = parts[1].chars().take(1).collect();
            format!("{first}{second}")
        } else if let Some(part) = parts.first() {
            part.chars().take(2).collect()
        } else {
            name.chars().take(2).collect()
        };
        initials.to_uppercase()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initials() {
        assert_eq!(Repository::initials_from("supacode rust"), "SR");
        assert_eq!(Repository::initials_from("hello"), "HE");
        assert_eq!(Repository::initials_from("a-b-c"), "AB");
    }

    #[test]
    fn name_for_unwraps_bare() {
        assert_eq!(Repository::name_for("/home/me/proj/.bare"), "proj");
        assert_eq!(Repository::name_for("/home/me/proj"), "proj");
    }
}
