//! # supacode-shell
//!
//! Process & SSH execution. Ported from `SupacodeSettingsShared/Clients/Shell/`
//! and `Support/SSHCommand.swift`.
//!
//! The [`ShellClient`] trait is Supacode's run-to-completion + streaming
//! process-execution abstraction: everything that shells out (git/worktree
//! commands, remote probes, blocking script runners) goes through it rather than
//! spawning processes directly, which makes the stack testable (a fake client)
//! and transport-swappable. This is a *command runner*, not a TTY — stdin is
//! always `/dev/null` and stdout/stderr are captured pipes.
//!
//! - [`LiveShellClient`] — the live impl over `tokio::process::Command`.
//! - [`SshShellClient`] — a decorator that rewrites every call into an `ssh`
//!   invocation against a [`supacode_core::RemoteHost`] and delegates to a base.
//! - [`FakeShellClient`] — a test/DI fake (canned output + argv recorder).
//! - [`ssh`] — the pure, dependency-free `ssh` command builder.

mod fake;
pub mod login;
pub mod ssh;
mod live;
mod ssh_client;
mod types;

use std::path::Path;
use std::pin::Pin;

use tokio_stream::{Stream, StreamExt};

pub use fake::{FakeShellClient, RecordedCall};
pub use live::LiveShellClient;
pub use ssh_client::SshShellClient;
pub use types::{
    ShellClientError, ShellError, ShellOutput, ShellStreamEvent, ShellStreamLine, ShellStreamSource,
};

// Re-export the persisted host type so callers depend on one place.
pub use supacode_core::RemoteHost;

/// A framework-agnostic stream of shell events (no Tauri coupling). Backed by a
/// `tokio` mpsc channel in the live impl.
pub type ShellStream = Pin<Box<dyn Stream<Item = Result<ShellStreamEvent, ShellError>> + Send>>;

/// The DI seam: run-to-completion + streaming process execution.
///
/// The two stream methods are canonical; [`run`](ShellClient::run) /
/// [`run_login`](ShellClient::run_login) default to draining them (keeping the
/// last `Finished`; a stream that ends with neither a `Finished` nor an error
/// yields a synthetic exit-code `-1` [`ShellError::MissingFinished`]). The live
/// impl overrides the streamers; the SSH decorator overrides all four.
#[async_trait::async_trait]
pub trait ShellClient: Send + Sync {
    /// Stream a command's output line-by-line (plain).
    fn run_stream(&self, exe: &Path, args: &[String], cwd: Option<&Path>) -> ShellStream;

    /// Stream a command wrapped in a one-shot login shell.
    fn run_login_stream(
        &self,
        exe: &Path,
        args: &[String],
        cwd: Option<&Path>,
        log: bool,
    ) -> ShellStream;

    /// Run a command to completion (plain).
    async fn run(
        &self,
        exe: &Path,
        args: &[String],
        cwd: Option<&Path>,
    ) -> Result<ShellOutput, ShellError> {
        drain(self.run_stream(exe, args, cwd), command_string(exe, args)).await
    }

    /// Run a command to completion wrapped in a one-shot login shell.
    async fn run_login(
        &self,
        exe: &Path,
        args: &[String],
        cwd: Option<&Path>,
        log: bool,
    ) -> Result<ShellOutput, ShellError> {
        drain(
            self.run_login_stream(exe, args, cwd, log),
            command_string(exe, args),
        )
        .await
    }
}

/// The human-readable command line for error messages: space-joined
/// `[exe] + args` (display only — **not** shell-quoted).
pub(crate) fn command_string(exe: &Path, args: &[String]) -> String {
    let mut parts = vec![exe.display().to_string()];
    parts.extend(args.iter().cloned());
    parts.join(" ")
}

/// Drive a stream to completion, returning the payload of the last `Finished`
/// event (Swift's `collectOutput`). Propagates the first error; a clean end with
/// no `Finished` yields [`ShellError::MissingFinished`].
pub(crate) async fn drain(mut stream: ShellStream, command: String) -> Result<ShellOutput, ShellError> {
    let mut last: Option<ShellOutput> = None;
    while let Some(item) = stream.next().await {
        match item? {
            ShellStreamEvent::Line(_) => {}
            ShellStreamEvent::Finished(output) => last = Some(output),
        }
    }
    last.ok_or(ShellError::MissingFinished { command })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn live_run_captures_trimmed_stdout() {
        let client = LiveShellClient::new();
        let out = client
            .run(Path::new("/bin/sh"), &["-c".into(), "printf hi".into()], None)
            .await
            .unwrap();
        assert_eq!(out.stdout, "hi");
        assert_eq!(out.stderr, "");
        assert_eq!(out.exit_code, 0);
    }

    #[tokio::test]
    async fn live_run_nonzero_exit_yields_failed_error() {
        let client = LiveShellClient::new();
        let err = client
            .run(
                Path::new("/bin/sh"),
                &["-c".into(), "printf oops 1>&2; exit 3".into()],
                None,
            )
            .await
            .unwrap_err();
        match err {
            ShellError::Failed(e) => {
                assert_eq!(e.exit_code, 3);
                assert_eq!(e.stderr, "oops");
                assert_eq!(e.stdout, "");
                assert!(e.to_string().starts_with("Command failed:"));
            }
            other => panic!("expected Failed, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn live_run_spawn_failure_is_surfaced() {
        let client = LiveShellClient::new();
        let err = client
            .run(Path::new("/nonexistent/definitely-not-a-binary"), &[], None)
            .await
            .unwrap_err();
        assert!(matches!(err, ShellError::Spawn { .. }));
    }

    #[tokio::test]
    async fn live_run_stream_emits_lines_then_finished() {
        let client = LiveShellClient::new();
        let mut stream = client.run_stream(
            Path::new("/bin/sh"),
            &["-c".into(), "printf 'a\\nb\\n'".into()],
            None,
        );

        let mut lines = Vec::new();
        let mut finished: Option<ShellOutput> = None;
        while let Some(event) = stream.next().await {
            match event.unwrap() {
                ShellStreamEvent::Line(line) => {
                    assert_eq!(line.source, ShellStreamSource::Stdout);
                    lines.push(line.text);
                }
                ShellStreamEvent::Finished(out) => finished = Some(out),
            }
        }

        assert_eq!(lines, vec!["a".to_string(), "b".to_string()]);
        let out = finished.expect("a Finished event");
        assert_eq!(out.stdout, "a\nb");
        assert_eq!(out.exit_code, 0);
    }

    #[tokio::test]
    async fn live_stream_nonzero_exit_emits_no_finished() {
        let client = LiveShellClient::new();
        let mut stream = client.run_stream(
            Path::new("/bin/sh"),
            &["-c".into(), "printf line; printf '\\n'; exit 5".into()],
            None,
        );

        let mut saw_line = false;
        let mut terminal_err = None;
        while let Some(event) = stream.next().await {
            match event {
                Ok(ShellStreamEvent::Line(_)) => saw_line = true,
                Ok(ShellStreamEvent::Finished(_)) => panic!("must not emit Finished on non-zero exit"),
                Err(e) => terminal_err = Some(e),
            }
        }
        assert!(saw_line);
        assert!(matches!(terminal_err, Some(ShellError::Failed(_))));
    }
}
