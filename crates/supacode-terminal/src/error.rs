//! Error type shared across the terminal subsystem.

use uuid::Uuid;

/// Errors surfaced by PTY spawning, layout persistence, and command routing.
#[derive(Debug, thiserror::Error)]
pub enum TerminalError {
    /// A `portable-pty` operation failed (openpty / spawn / resize / kill).
    #[error("pty error: {0}")]
    Pty(String),

    /// An I/O error (reading/writing the PTY, layout file access).
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    /// A surface id has no live backing session.
    #[error("unknown surface: {0}")]
    UnknownSurface(Uuid),

    /// JSON (de)serialization of a layout snapshot failed.
    #[error("serde error: {0}")]
    Serde(#[from] serde_json::Error),
}
