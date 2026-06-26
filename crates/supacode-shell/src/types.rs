//! Value types for the shell client.
//!
//! Ported from `SupacodeSettingsShared/Clients/Shell/`:
//! `ShellOutput.swift`, `ShellStreamEvent.swift`, `ShellClientError.swift`.

use serde::{Deserialize, Serialize};

/// Run-to-completion result.
///
/// `stdout`/`stderr` are already **line-normalized** (joined with `\n`, then
/// trimmed of leading/trailing whitespace incl. newlines — see
/// [`crate::live`] normalization). Serializes camelCase (`exitCode`) to match
/// the Swift wire contract.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShellOutput {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
}

impl ShellOutput {
    /// A zero-exit, empty output (the Swift `testValue` payload).
    pub fn empty_success() -> Self {
        Self {
            stdout: String::new(),
            stderr: String::new(),
            exit_code: 0,
        }
    }
}

/// Which pipe a streamed line came from. JSON tags: `"stdout"` / `"stderr"`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ShellStreamSource {
    Stdout,
    Stderr,
}

/// One streamed line. `text` has its trailing newline already stripped (and a
/// CRLF's `\r` dropped). It is **not** trimmed (only the final blocking
/// [`ShellOutput`] is).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShellStreamLine {
    pub source: ShellStreamSource,
    pub text: String,
}

/// The streamed event union.
///
/// Wire contract (Tauri events / xterm.js-adjacent consumers): adjacently
/// tagged, `{"type":"line","data":{...}}` / `{"type":"finished","data":{...}}`.
///
/// Behavior: on success the stream emits zero-or-more `Line` events, then
/// exactly one `Finished`, then ends. On a non-zero exit the stream emits the
/// `Line` events then ends with a [`ShellError`] and emits **no** `Finished`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "lowercase")]
pub enum ShellStreamEvent {
    Line(ShellStreamLine),
    Finished(ShellOutput),
}

/// A non-zero-exit command failure. Carries the human-readable command line and
/// the accumulated (normalized) stdout/stderr.
///
/// `command` is the display-only space-joined `[exe] + args` (**not**
/// shell-quoted). The [`std::fmt::Display`] impl reproduces the Swift
/// `errorDescription` verbatim.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShellClientError {
    pub command: String,
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
}

impl std::fmt::Display for ShellClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut parts = vec![format!("Command failed: {}", self.command)];
        if !self.stdout.is_empty() {
            parts.push(format!("stdout:\n{}", self.stdout));
        }
        if !self.stderr.is_empty() {
            parts.push(format!("stderr:\n{}", self.stderr));
        }
        write!(f, "{}", parts.join("\n"))
    }
}

impl std::error::Error for ShellClientError {}

/// The error returned by the run/stream APIs.
///
/// Mirrors the Swift surface: a raw spawn/IO failure, a non-zero-exit
/// [`ShellClientError`], or the synthetic "stream ended with no `Finished`"
/// case (run-to-completion only).
#[derive(Debug, thiserror::Error)]
pub enum ShellError {
    /// The child process could not be spawned (the raw OS error).
    #[error("failed to spawn `{command}`: {source}")]
    Spawn {
        command: String,
        #[source]
        source: std::io::Error,
    },
    /// The command exited non-zero.
    #[error(transparent)]
    Failed(#[from] ShellClientError),
    /// The stream ended without a `Finished` event and without an error
    /// (synthetic exit-code `-1`, matching Swift's `collectOutput`).
    #[error("command produced no result: {command}")]
    MissingFinished { command: String },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_output_serializes_camel_case() {
        let out = ShellOutput {
            stdout: "hi".into(),
            stderr: "oops".into(),
            exit_code: 2,
        };
        let json = serde_json::to_string(&out).unwrap();
        assert_eq!(json, r#"{"stdout":"hi","stderr":"oops","exitCode":2}"#);
        let back: ShellOutput = serde_json::from_str(&json).unwrap();
        assert_eq!(back, out);
    }

    #[test]
    fn stream_event_is_adjacently_tagged() {
        let line = ShellStreamEvent::Line(ShellStreamLine {
            source: ShellStreamSource::Stderr,
            text: "boom".into(),
        });
        let json = serde_json::to_string(&line).unwrap();
        assert_eq!(json, r#"{"type":"line","data":{"source":"stderr","text":"boom"}}"#);
        assert_eq!(serde_json::from_str::<ShellStreamEvent>(&json).unwrap(), line);

        let fin = ShellStreamEvent::Finished(ShellOutput::empty_success());
        let json = serde_json::to_string(&fin).unwrap();
        assert_eq!(
            json,
            r#"{"type":"finished","data":{"stdout":"","stderr":"","exitCode":0}}"#
        );
        assert_eq!(serde_json::from_str::<ShellStreamEvent>(&json).unwrap(), fin);
    }

    #[test]
    fn error_description_matches_swift() {
        let err = ShellClientError {
            command: "git status".into(),
            stdout: "on branch main".into(),
            stderr: "fatal: nope".into(),
            exit_code: 128,
        };
        assert_eq!(
            err.to_string(),
            "Command failed: git status\nstdout:\non branch main\nstderr:\nfatal: nope"
        );

        // Empty stdout/stderr sections are omitted.
        let err = ShellClientError {
            command: "true".into(),
            stdout: String::new(),
            stderr: String::new(),
            exit_code: 1,
        };
        assert_eq!(err.to_string(), "Command failed: true");
    }
}
