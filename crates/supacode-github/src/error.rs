//! The GitHub CLI error type (`GithubCLIError` in the Swift source).

/// Errors surfaced by the `gh` CLI client.
///
/// Mirrors Swift `GithubCLIError`. The `Display` messages are part of the UX
/// contract and are reproduced verbatim.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GithubCliError {
    /// `gh` is not installed / not on PATH.
    #[error("GitHub CLI is unavailable")]
    Unavailable,
    /// `gh` is too old to understand a flag we passed (e.g. `--json`).
    #[error("GitHub CLI is outdated. Update to the latest version.")]
    Outdated,
    /// GitHub answered with an HTTP 504 (used to drive a single retry).
    #[error("GitHub returned a gateway timeout (HTTP 504).")]
    GatewayTimeout,
    /// Any other failure; carries the message verbatim.
    #[error("{0}")]
    CommandFailed(String),
}

/// Swift-spelling alias for [`GithubCliError`].
pub type GithubCLIError = GithubCliError;
