//! Derived (computed, not decoded) value types: check state, the check
//! breakdown, merge readiness, and merge-queue status.

use serde::{Deserialize, Serialize};

use crate::models::{GithubPullRequest, GithubPullRequestStatusCheck};

// ---------------------------------------------------------------------------
// 2.3 GithubPullRequestCheckState
// ---------------------------------------------------------------------------

/// Derived per-check state (spec §2.3 / §3.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GithubPullRequestCheckState {
    Success,
    Failure,
    InProgress,
    Expected,
    Skipped,
}

// ---------------------------------------------------------------------------
// 2.6 PullRequestCheckBreakdown
// ---------------------------------------------------------------------------

/// Counts of checks by [`GithubPullRequestCheckState`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestCheckBreakdown {
    pub passed: i64,
    pub failed: i64,
    pub in_progress: i64,
    pub expected: i64,
    pub skipped: i64,
}

impl PullRequestCheckBreakdown {
    /// Aggregate a slice of checks into a breakdown.
    pub fn from_checks(checks: &[GithubPullRequestStatusCheck]) -> Self {
        let mut b = Self::default();
        for check in checks {
            match check.check_state() {
                GithubPullRequestCheckState::Success => b.passed += 1,
                GithubPullRequestCheckState::Failure => b.failed += 1,
                GithubPullRequestCheckState::InProgress => b.in_progress += 1,
                GithubPullRequestCheckState::Expected => b.expected += 1,
                GithubPullRequestCheckState::Skipped => b.skipped += 1,
            }
        }
        b
    }

    /// Aggregate a PR's rollup checks.
    pub fn from_pull_request(pr: &GithubPullRequest) -> Self {
        Self::from_checks(pr.checks())
    }

    /// `passed + failed + inProgress + expected + skipped`.
    pub fn total(&self) -> i64 {
        self.passed + self.failed + self.in_progress + self.expected + self.skipped
    }

    /// Human summary (spec §2.6): nonzero parts in a fixed order joined with
    /// `", "`; a `"{passed} successful"` tail whenever `total > 0`.
    pub fn summary_text(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if self.failed > 0 {
            parts.push(format!("{} failed", self.failed));
        }
        if self.in_progress > 0 {
            parts.push(format!("{} in progress", self.in_progress));
        }
        if self.skipped > 0 {
            parts.push(format!("{} skipped", self.skipped));
        }
        if self.expected > 0 {
            parts.push(format!("{} expected", self.expected));
        }
        if self.total() > 0 {
            parts.push(format!("{} successful", self.passed));
        }
        parts.join(", ")
    }
}

// ---------------------------------------------------------------------------
// 2.7 PullRequestMergeReadiness
// ---------------------------------------------------------------------------

/// Why a PR can't be merged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind", content = "value")]
pub enum PullRequestMergeBlockingReason {
    MergeConflicts,
    ChangesRequested,
    ChecksFailed(i64),
    Blocked,
}

/// Whether a PR is mergeable, and if not, why.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestMergeReadiness {
    pub blocking_reason: Option<PullRequestMergeBlockingReason>,
}

impl PullRequestMergeReadiness {
    /// Compute readiness from a PR (spec §3.5). Order matters.
    pub fn from_pull_request(pr: &GithubPullRequest) -> Self {
        let mergeable = pr
            .mergeable
            .as_deref()
            .unwrap_or("")
            .to_uppercase();
        let merge_state = pr
            .merge_state_status
            .as_deref()
            .unwrap_or("")
            .to_uppercase();
        let review = pr
            .review_decision
            .as_deref()
            .unwrap_or("")
            .to_uppercase();
        let breakdown = PullRequestCheckBreakdown::from_pull_request(pr);

        let reason = if mergeable == "CONFLICTING" || merge_state == "DIRTY" {
            Some(PullRequestMergeBlockingReason::MergeConflicts)
        } else if review == "CHANGES_REQUESTED" {
            Some(PullRequestMergeBlockingReason::ChangesRequested)
        } else if breakdown.failed > 0 {
            Some(PullRequestMergeBlockingReason::ChecksFailed(breakdown.failed))
        } else if mergeable == "MERGEABLE" {
            None
        } else {
            Some(PullRequestMergeBlockingReason::Blocked)
        };

        Self {
            blocking_reason: reason,
        }
    }

    /// Whether merging is currently blocked.
    pub fn is_blocking(&self) -> bool {
        self.blocking_reason.is_some()
    }

    /// Whether the block is a merge conflict.
    pub fn is_conflicting(&self) -> bool {
        matches!(
            self.blocking_reason,
            Some(PullRequestMergeBlockingReason::MergeConflicts)
        )
    }

    /// Human label.
    pub fn label(&self) -> String {
        match self.blocking_reason {
            None => "Mergeable".to_string(),
            Some(PullRequestMergeBlockingReason::MergeConflicts) => "Merge conflicts".to_string(),
            Some(PullRequestMergeBlockingReason::ChangesRequested) => {
                "Changes requested".to_string()
            }
            Some(PullRequestMergeBlockingReason::ChecksFailed(n)) => {
                if n == 1 {
                    "1 check failed".to_string()
                } else {
                    format!("{} checks failed", n)
                }
            }
            Some(PullRequestMergeBlockingReason::Blocked) => "Blocked".to_string(),
        }
    }
}

// ---------------------------------------------------------------------------
// 2.8 PullRequestMergeQueueStatus (failable init)
// ---------------------------------------------------------------------------

/// Merge-queue state, parsed loosely from a string.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PullRequestMergeQueueState {
    Queued,
    AwaitingChecks,
    Mergeable,
    Unmergeable,
    Locked,
    Unknown,
}

impl PullRequestMergeQueueState {
    /// Parse from an optional, possibly-mixed-case string.
    pub fn from_raw(raw: Option<&str>) -> Self {
        match raw.unwrap_or("").to_uppercase().as_str() {
            "QUEUED" => PullRequestMergeQueueState::Queued,
            "AWAITING_CHECKS" => PullRequestMergeQueueState::AwaitingChecks,
            "MERGEABLE" => PullRequestMergeQueueState::Mergeable,
            "UNMERGEABLE" => PullRequestMergeQueueState::Unmergeable,
            "LOCKED" => PullRequestMergeQueueState::Locked,
            _ => PullRequestMergeQueueState::Unknown,
        }
    }
}

/// A PR's merge-queue status; only meaningful for open, non-draft, queued PRs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestMergeQueueStatus {
    /// 1-based.
    pub position: i64,
    pub estimated_time_to_merge: Option<i64>,
    pub state: PullRequestMergeQueueState,
}

impl PullRequestMergeQueueStatus {
    /// Failable init (spec §2.8): `None` unless the PR is OPEN, not a draft, and
    /// has a merge-queue entry.
    pub fn from_pull_request(pr: &GithubPullRequest) -> Option<Self> {
        if pr.state.to_uppercase() != "OPEN" || pr.is_draft {
            return None;
        }
        let entry = pr.merge_queue_entry.as_ref()?;
        Some(Self {
            position: entry.display_position(),
            estimated_time_to_merge: entry.estimated_time_to_merge,
            state: PullRequestMergeQueueState::from_raw(entry.state.as_deref()),
        })
    }

    /// `"Position {position}"`.
    pub fn position_label(&self) -> String {
        format!("Position {}", self.position)
    }
}
