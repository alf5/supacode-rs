//! The crate-wide error type for hook installers + integration.
//!
//! Collapses the four Swift `JSONHookSettingsFile.Errors` closures
//! (`invalidEventHooks`, `invalidHooksObject`, `invalidJSON`, `invalidRootObject`)
//! plus the per-agent ownership/process errors into one enum, as recommended by
//! port spec §3.4.

/// Result alias used throughout the installer surface.
pub type AgentResult<T> = Result<T, AgentError>;

/// Everything that can go wrong installing/uninstalling an agent integration.
#[derive(Debug, thiserror::Error)]
pub enum AgentError {
    /// A filesystem read/write/rename failed.
    #[error("io error: {0}")]
    Io(String),

    /// The settings file contained invalid JSON.
    #[error("invalid JSON: {0}")]
    InvalidJson(String),

    /// The settings file's root was not a JSON object.
    #[error("settings root is not a JSON object")]
    InvalidRootObject,

    /// The existing `hooks` value was present but not a JSON object — we refuse
    /// to clobber non-object user data.
    #[error("`hooks` is present but is not a JSON object")]
    InvalidHooksObject,

    /// A per-event hooks value was not an array.
    #[error("hooks for event `{0}` is not an array")]
    InvalidEventHooks(String),

    /// An own-file agent (Copilot/OpenCode/Pi) had a pre-existing file that is
    /// not Supacode-managed; refuse to overwrite or delete it.
    #[error("file is not managed by Supacode: {0}")]
    NotManaged(String),

    /// A spawned helper (`codex`/`kiro-cli`) failed or was unavailable.
    #[error("{0}")]
    Tool(String),

    /// Anything else.
    #[error("{0}")]
    Other(String),
}

impl AgentError {
    pub fn io<E: std::fmt::Display>(e: E) -> Self {
        AgentError::Io(e.to_string())
    }
}
