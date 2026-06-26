//! # supacode-agents
//!
//! Coding-agent integration + presence subsystem, ported from the Swift
//! `SupacodeSettingsShared` agent/hook layer and the `supacode` app's
//! `AgentPresence` feature (see `docs/port-specs/03-agents.md`).
//!
//! It owns four things:
//!
//! 1. **OSC 3008 presence protocol** ([`osc`]) — parse the escape sequences
//!    agents emit into the PTY stream to detect idle / busy / awaiting-input,
//!    plus the emit-string generators ([`hook_command`]). Works over SSH.
//! 2. **Agent-hook settings installers** ([`installer`], [`payloads`],
//!    [`agent_installer`]) — generate/merge each agent's hook config under
//!    `$HOME`, preserving unrelated user keys and staying idempotent via the
//!    `# supacode-managed-hook` ownership marker ([`ownership`]). The
//!    [`integration`]/[`service`] facade ties an agent to its installers.
//! 3. **The CLI control-plane socket server** ([`socket_server`]) — a tokio
//!    `UnixListener` that parses deeplink/query POSTs and dispatches to a
//!    handler trait. (Presence rides OSC, not the socket.)
//! 4. **The presence state machine** ([`presence`]) — tracks per-(agent,
//!    surface) [`presence::AgentInstance`] from hook events + OSC signals.
//!
//! Agents are reused from [`supacode_core::SkillAgent`]; all external commands
//! run through [`supacode_shell::ShellClient`] (DI-friendly + testable).

pub mod agent_installer;
pub mod error;
pub mod hook_command;
pub mod hook_event;
pub mod installer;
pub mod integration;
pub mod osc;
pub mod ownership;
pub mod payloads;
pub mod presence;
pub mod service;
pub mod socket_server;

// Re-export the reused core agent type so callers depend on one place.
pub use supacode_core::SkillAgent;

pub use error::{AgentError, AgentResult};
pub use hook_command::{
    composite_command, emit_notify_shell, emit_shell, tty_resolve_snippet, OWNERSHIP_MARKER,
};
pub use hook_event::{AgentHookEvent, EventName, HookEvent};
pub use installer::{aggregate_states, InstallState};
pub use integration::{
    AgentIntegration, AgentIntegrationFactory, ComponentKind, IntegrationComponent,
};
pub use osc::{NotifySignal, Signal};
pub use ownership::{is_legacy_command, is_supacode_managed_command};
pub use presence::{
    Activity, AgentInstance, AgentPresenceState, PresenceKey, PresenceRecord, SurfaceAgentRecord,
};
pub use service::{
    AgentIntegrationService, LiveAgentIntegrationService, MockAgentIntegrationService,
};
pub use socket_server::{
    AgentHookSocketServer, SocketCommandRequest, SocketHandler, MAX_PAYLOAD_SIZE,
};
