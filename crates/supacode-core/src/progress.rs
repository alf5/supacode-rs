//! In-flight worktree creation/removal progress + small presentational types,
//! ported from `Domain/WorktreeCreationProgress.swift`, `PendingWorktree.swift`,
//! `WorktreeLoadingInfo.swift`, `OpenActionError.swift`.

use crate::color::RepositoryColor;
use crate::ids::{RepositoryId, WorktreeId};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorktreeCreationStage {
    LoadingLocalBranches,
    ChoosingWorktreeName,
    CheckingRepositoryMode,
    ResolvingBaseReference,
    FetchingOrigin,
    CreatingWorktree,
}

/// Live progress of a worktree creation. All `Option`s default `None`,
/// `output_lines` defaults `[]`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeCreationProgress {
    pub stage: WorktreeCreationStage,
    #[serde(default)]
    pub worktree_name: Option<String>,
    #[serde(default)]
    pub base_ref: Option<String>,
    #[serde(default)]
    pub copy_ignored: Option<bool>,
    #[serde(default)]
    pub copy_untracked: Option<bool>,
    #[serde(default)]
    pub ignored_files_to_copy_count: Option<i64>,
    #[serde(default)]
    pub untracked_files_to_copy_count: Option<i64>,
    #[serde(default)]
    pub fetch_remote_name: Option<String>,
    #[serde(default)]
    pub command_text: Option<String>,
    #[serde(default)]
    pub latest_output_line: Option<String>,
    #[serde(default)]
    pub output_lines: Vec<String>,
}

impl WorktreeCreationProgress {
    pub fn new(stage: WorktreeCreationStage) -> Self {
        Self {
            stage,
            worktree_name: None,
            base_ref: None,
            copy_ignored: None,
            copy_untracked: None,
            ignored_files_to_copy_count: None,
            untracked_files_to_copy_count: None,
            fetch_remote_name: None,
            command_text: None,
            latest_output_line: None,
            output_lines: Vec::new(),
        }
    }

    pub fn title_text(&self) -> String {
        match self.worktree_name.as_deref() {
            Some(name) if !name.is_empty() => format!("Creating {name}"),
            _ => "Creating worktree".to_string(),
        }
    }

    fn base_ref_display(&self) -> String {
        match self.base_ref.as_deref() {
            Some(r) if !r.is_empty() => r.to_string(),
            _ => "HEAD".to_string(),
        }
    }

    fn base_ref_branch_display(&self) -> String {
        let display = self.base_ref_display();
        match display.to_lowercase().as_str() {
            "main" | "origin/main" => "main branch".to_string(),
            "head" => "HEAD".to_string(),
            _ => format!("{display} branch"),
        }
    }

    fn copy_summary(&self) -> Option<String> {
        let mut parts = Vec::new();
        if self.copy_ignored == Some(true) {
            let n = self.ignored_files_to_copy_count.unwrap_or(0);
            parts.push(format!("Copying {n} ignored files"));
        }
        if self.copy_untracked == Some(true) {
            let n = self.untracked_files_to_copy_count.unwrap_or(0);
            parts.push(format!("copying {n} untracked files"));
        }
        if parts.is_empty() {
            None
        } else {
            Some(parts.join(" and "))
        }
    }

    pub fn detail_text(&self) -> String {
        use WorktreeCreationStage::*;
        match self.stage {
            LoadingLocalBranches => "Reading local branches".to_string(),
            ChoosingWorktreeName => "Choosing available worktree name".to_string(),
            CheckingRepositoryMode => "Checking repository mode".to_string(),
            ResolvingBaseReference => {
                format!("Resolving base reference ({})", self.base_ref_display())
            }
            FetchingOrigin => format!(
                "Fetching latest from {}",
                self.fetch_remote_name.as_deref().unwrap_or("remote")
            ),
            CreatingWorktree => {
                if let Some(last) = self.output_lines.iter().rev().find(|l| !l.is_empty()) {
                    return last.clone();
                }
                if let Some(latest) = self.latest_output_line.as_deref() {
                    if !latest.is_empty() {
                        return latest.to_string();
                    }
                }
                let mut text = format!("Creating from {}.", self.base_ref_branch_display());
                if let Some(summary) = self.copy_summary() {
                    text.push(' ');
                    text.push_str(&summary);
                }
                text
            }
        }
    }

    /// Output lines shown live, only while creating.
    pub fn live_output_lines(&self) -> Vec<String> {
        if self.stage != WorktreeCreationStage::CreatingWorktree {
            return Vec::new();
        }
        if !self.output_lines.is_empty() {
            return self.output_lines.clone();
        }
        match self.latest_output_line.as_deref() {
            Some(l) if !l.is_empty() => vec![l.to_string()],
            _ => Vec::new(),
        }
    }

    /// Append a line, trimming from the front so `output_lines.len() <= max_lines`.
    pub fn append_output_line(&mut self, line: String, max_lines: usize) {
        self.latest_output_line = Some(line.clone());
        self.output_lines.push(line);
        while self.output_lines.len() > max_lines {
            self.output_lines.remove(0);
        }
    }
}

/// Per-worktree customization the user typed while a creation is in flight.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingWorktreeCustomization {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub color: Option<RepositoryColor>,
}

/// A worktree being created, carrying its progress + customization.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingWorktree {
    pub id: WorktreeId,
    pub repository_id: RepositoryId,
    pub progress: WorktreeCreationProgress,
    #[serde(default)]
    pub customization: Option<PendingWorktreeCustomization>,
}

/// A loading row in the sidebar (creating or removing).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WorktreeLoadingKind {
    Creating { progress: WorktreeLoadingProgress },
    Removing { is_folder: bool },
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeLoadingProgress {
    #[serde(default)]
    pub status_title: Option<String>,
    #[serde(default)]
    pub status_detail: Option<String>,
    #[serde(default)]
    pub status_command: Option<String>,
    #[serde(default)]
    pub status_lines: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeLoadingInfo {
    pub name: String,
    #[serde(default)]
    pub repository_name: Option<String>,
    pub kind: WorktreeLoadingKind,
}

impl WorktreeLoadingInfo {
    pub fn is_folder(&self) -> bool {
        matches!(self.kind, WorktreeLoadingKind::Removing { is_folder: true })
    }

    pub fn action_label(&self) -> &'static str {
        match self.kind {
            WorktreeLoadingKind::Creating { .. } => "Creating",
            WorktreeLoadingKind::Removing { .. } => "Removing",
        }
    }
}

/// A presentational error surfaced as a dialog.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenActionError {
    pub title: String,
    pub message: String,
}
