//! `SkillAgent` and agent-presence value types, ported from
//! `SupacodeSettingsShared/Models/SkillAgent.swift` and the `AgentPresence`
//! feature. The presence state machine itself lives in `supacode-agents`; these
//! are the shared value types used by the sidebar and terminal projections.

use crate::ids::WorktreeId;
use serde::{Deserialize, Serialize};

/// A coding agent Supacode knows how to integrate with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SkillAgent {
    Claude,
    Codex,
    Copilot,
    Kiro,
    Opencode,
    Pi,
}

impl SkillAgent {
    pub const ALL: [SkillAgent; 6] = [
        SkillAgent::Claude,
        SkillAgent::Codex,
        SkillAgent::Copilot,
        SkillAgent::Kiro,
        SkillAgent::Opencode,
        SkillAgent::Pi,
    ];

    /// Raw value matching the Swift `String`-raw enum.
    pub fn raw(self) -> &'static str {
        match self {
            SkillAgent::Claude => "claude",
            SkillAgent::Codex => "codex",
            SkillAgent::Copilot => "copilot",
            SkillAgent::Kiro => "kiro",
            SkillAgent::Opencode => "opencode",
            SkillAgent::Pi => "pi",
        }
    }

    pub fn from_raw(raw: &str) -> Option<SkillAgent> {
        SkillAgent::ALL.into_iter().find(|a| a.raw() == raw)
    }

    /// Path under the user's home where the agent stores its config.
    pub fn config_directory_name(self) -> &'static str {
        match self {
            SkillAgent::Claude => ".claude",
            SkillAgent::Codex => ".codex",
            SkillAgent::Copilot => ".copilot",
            SkillAgent::Kiro => ".kiro",
            SkillAgent::Opencode => ".config/opencode",
            SkillAgent::Pi => ".pi/agent",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            SkillAgent::Claude => "Claude Code",
            SkillAgent::Codex => "Codex",
            SkillAgent::Copilot => "Copilot CLI",
            SkillAgent::Kiro => "Kiro",
            SkillAgent::Opencode => "OpenCode",
            SkillAgent::Pi => "Pi",
        }
    }

    /// Asset basename for the agent's logo mark (an SVG bundled in the frontend).
    pub fn asset_name(self) -> &'static str {
        match self {
            SkillAgent::Claude => "claude-code-mark",
            SkillAgent::Codex => "codex-mark",
            SkillAgent::Copilot => "copilot-mark",
            SkillAgent::Kiro => "kiro-mark",
            SkillAgent::Opencode => "opencode-mark",
            SkillAgent::Pi => "pi-mark",
        }
    }
}

/// What an agent is currently doing inside a terminal surface.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentActivity {
    #[default]
    Idle,
    Working,
    AwaitingInput,
}

/// A single tracked agent instance shown as a sidebar badge.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AgentInstance {
    pub agent: SkillAgent,
    pub activity: AgentActivity,
    /// The terminal surface (PTY session) the agent is running in.
    pub surface_id: String,
    /// The worktree this instance belongs to.
    pub worktree_id: WorktreeId,
}
