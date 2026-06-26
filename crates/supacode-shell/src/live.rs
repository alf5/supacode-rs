//! The live `ShellClient` over `tokio::process::Command`.
//!
//! Reproduces the Swift `runProcessStream` engine: stdin=/dev/null, piped
//! stdout/stderr, per-source line accumulation, CRLF-stripped + lossy-UTF-8 line
//! splitting (§3.6), and the exit-code contract (§3.4): exit 0 → one `Finished`;
//! exit != 0 → ends with a [`ShellClientError`] and no `Finished`.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use async_trait::async_trait;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;

use crate::login::{default_shell_path, login_shell_invocation};
use crate::types::{
    ShellClientError, ShellError, ShellOutput, ShellStreamEvent, ShellStreamLine, ShellStreamSource,
};
use crate::{command_string, ShellClient, ShellStream};

/// The live, process-spawning shell client. Cheap to clone (stateless).
#[derive(Clone, Default)]
pub struct LiveShellClient;

impl LiveShellClient {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl ShellClient for LiveShellClient {
    fn run_stream(&self, exe: &Path, args: &[String], cwd: Option<&Path>) -> ShellStream {
        spawn_process_stream(
            exe.to_path_buf(),
            args.to_vec(),
            cwd.map(|c| c.to_path_buf()),
        )
    }

    fn run_login_stream(
        &self,
        exe: &Path,
        args: &[String],
        cwd: Option<&Path>,
        log: bool,
    ) -> ShellStream {
        // Wrap the target command in a one-shot login shell so the full
        // profile-sourced PATH/env is restored. `--` separates the rc snippet
        // from the positional args that become `$0,$1,…` for the script.
        let user_shell = default_shell_path();
        let (shell_path, exec_command) = login_shell_invocation(&user_shell);
        let mut argv = vec![
            "-l".to_string(),
            "-c".to_string(),
            exec_command,
            "--".to_string(),
            exe.display().to_string(),
        ];
        argv.extend(args.iter().cloned());
        if log {
            tracing::debug!(
                target: "shell",
                "runLoginStream cwd={} cmd={} {}",
                cwd.map(|c| c.display().to_string()).unwrap_or_else(|| "nil".into()),
                shell_path.display(),
                argv.join(" "),
            );
        }
        spawn_process_stream(shell_path, argv, cwd.map(|c| c.to_path_buf()))
    }
}

/// Spawn the engine on a detached task and hand back a stream over its events.
fn spawn_process_stream(exe: PathBuf, args: Vec<String>, cwd: Option<PathBuf>) -> ShellStream {
    let (tx, rx) = mpsc::channel(64);
    let command = command_string(&exe, &args);
    tokio::spawn(async move {
        run_engine(exe, args, cwd, command, tx).await;
    });
    Box::pin(ReceiverStream::new(rx))
}

type EventSender = mpsc::Sender<Result<ShellStreamEvent, ShellError>>;

/// The core run engine (§3.3).
async fn run_engine(
    exe: PathBuf,
    args: Vec<String>,
    cwd: Option<PathBuf>,
    command: String,
    tx: EventSender,
) {
    let mut cmd = Command::new(&exe);
    cmd.args(&args);
    if let Some(cwd) = &cwd {
        cmd.current_dir(cwd);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // Tear the child down if the consumer drops the stream (best-effort
        // cancellation in lieu of the macOS SIGTERM→SIGKILL grace).
        .kill_on_drop(true);

    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(source) => {
            let _ = tx.send(Err(ShellError::Spawn { command, source })).await;
            return;
        }
    };

    // Take the pipes; piped() guarantees they are present.
    let stdout = child.stdout.take().expect("stdout piped");
    let stderr = child.stderr.take().expect("stderr piped");

    let stdout_reader = tokio::spawn(read_pipe(stdout, ShellStreamSource::Stdout, tx.clone()));
    let stderr_reader = tokio::spawn(read_pipe(stderr, ShellStreamSource::Stderr, tx.clone()));

    let exit_code = match child.wait().await {
        Ok(status) => status.code().unwrap_or(-1),
        Err(_) => -1,
    };

    // Drain both readers to EOF before producing the terminal event.
    let stdout_lines = stdout_reader.await.unwrap_or_default();
    let stderr_lines = stderr_reader.await.unwrap_or_default();

    let output = ShellOutput {
        stdout: normalize(&stdout_lines),
        stderr: normalize(&stderr_lines),
        exit_code,
    };

    if exit_code != 0 {
        // Error path: no `Finished` event.
        let _ = tx
            .send(Err(ShellError::Failed(ShellClientError {
                command,
                stdout: output.stdout,
                stderr: output.stderr,
                exit_code,
            })))
            .await;
    } else {
        let _ = tx.send(Ok(ShellStreamEvent::Finished(output))).await;
    }
}

/// Read a pipe to EOF, yielding `Line` events as they arrive and returning the
/// accumulated (untrimmed) lines for normalization.
async fn read_pipe<R: AsyncRead + Unpin>(
    mut reader: R,
    source: ShellStreamSource,
    tx: EventSender,
) -> Vec<String> {
    let mut splitter = LineBuffer::default();
    let mut chunk = [0_u8; 4096];
    let mut lines = Vec::new();
    let mut ready = Vec::new();

    loop {
        match reader.read(&mut chunk).await {
            Ok(0) => break,
            Ok(n) => {
                ready.clear();
                splitter.push(&chunk[..n], &mut ready);
                for text in ready.drain(..) {
                    lines.push(text.clone());
                    if tx
                        .send(Ok(ShellStreamEvent::Line(ShellStreamLine { source, text })))
                        .await
                        .is_err()
                    {
                        // Consumer dropped the stream — stop early.
                        return lines;
                    }
                }
            }
            Err(_) => break,
        }
    }

    if let Some(text) = splitter.finish() {
        lines.push(text.clone());
        let _ = tx
            .send(Ok(ShellStreamEvent::Line(ShellStreamLine { source, text })))
            .await;
    }
    lines
}

/// Normalize accumulated lines into the final blocking output: join with `\n`,
/// then trim leading/trailing whitespace (incl. newlines). Mirrors Swift's
/// `lines.joined("\n").trimmingCharacters(in: .whitespacesAndNewlines)`.
fn normalize(lines: &[String]) -> String {
    lines.join("\n").trim().to_string()
}

/// Byte buffer that yields complete lines (§3.6): split on LF, drop a single
/// trailing CR, lossily decode (invalid UTF-8 → `""`), and flush a final
/// newline-less line on EOF.
#[derive(Default)]
struct LineBuffer {
    buf: Vec<u8>,
}

impl LineBuffer {
    fn push(&mut self, chunk: &[u8], out: &mut Vec<String>) {
        self.buf.extend_from_slice(chunk);
        while let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
            let mut line: Vec<u8> = self.buf.drain(..=pos).collect();
            line.pop(); // drop LF
            if line.last() == Some(&b'\r') {
                line.pop(); // drop CR of a CRLF
            }
            out.push(decode_line(line));
        }
    }

    fn finish(self) -> Option<String> {
        if self.buf.is_empty() {
            None
        } else {
            Some(decode_line(self.buf))
        }
    }
}

/// Decode a line's bytes as UTF-8, degrading invalid input to `""` (Swift's
/// behavior — not the lossy-replacement-char form).
fn decode_line(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collect(chunks: &[&[u8]]) -> (Vec<String>, Option<String>) {
        let mut lb = LineBuffer::default();
        let mut out = Vec::new();
        for c in chunks {
            lb.push(c, &mut out);
        }
        let tail = lb.finish();
        (out, tail)
    }

    #[test]
    fn splits_lf_and_strips_crlf() {
        let (lines, tail) = collect(&[b"a\nb\r\nc\n"]);
        assert_eq!(lines, vec!["a".to_string(), "b".into(), "c".into()]);
        assert_eq!(tail, None);
    }

    #[test]
    fn flushes_trailing_partial_line() {
        let (lines, tail) = collect(&[b"hello\nworld"]);
        assert_eq!(lines, vec!["hello".to_string()]);
        assert_eq!(tail.as_deref(), Some("world"));
    }

    #[test]
    fn line_split_across_chunks() {
        let (lines, tail) = collect(&[b"he", b"llo\nwo", b"rld\n"]);
        assert_eq!(lines, vec!["hello".to_string(), "world".into()]);
        assert_eq!(tail, None);
    }

    #[test]
    fn invalid_utf8_line_becomes_empty() {
        // 0xFF is not valid UTF-8; the whole line degrades to "".
        let (lines, _tail) = collect(&[&[b'o', b'k', b'\n', 0xff, 0xfe, b'\n']]);
        assert_eq!(lines, vec!["ok".to_string(), "".into()]);
    }

    #[test]
    fn normalize_joins_and_trims() {
        assert_eq!(normalize(&["  a".into(), "b  ".into()]), "a\nb");
        assert_eq!(normalize(&["".into(), "hi".into(), "".into()]), "hi");
        assert_eq!(normalize(&[]), "");
    }
}
