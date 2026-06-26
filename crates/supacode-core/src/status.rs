//! Worktree task/agent status enums.

use serde::{Deserialize, Serialize};

/// Whether a worktree currently has a running task, ported from
/// `Domain/WorktreeTaskStatus.swift`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WorktreeTaskStatus {
    #[default]
    Idle,
    Running,
}

/// Lifecycle of a coding agent detected inside a worktree's terminal. Drives the
/// sidebar agent badge (see `Features/AgentPresence`). Refined by the agents
/// porting spec; the three observable states are idle / working / awaiting input.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentPresence {
    #[default]
    Idle,
    Working,
    AwaitingInput,
}
