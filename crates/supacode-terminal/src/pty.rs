//! PTY session layer (the surface ↔ child-process boundary).
//!
//! Each terminal **surface** is backed by a `portable-pty` `PtyPair` plus a
//! spawned child. Swift drove this through libghostty's exec; the Rust port owns
//! the PTY directly. A [`PtySession`] exposes the four operations the spec calls
//! out — `write`, `resize`, an **output stream** (a reader thread feeding an
//! `mpsc` channel), and `kill` — and stays Tauri-free.
//!
//! [`SurfaceBackend`] is the DI seam (swift-dependencies style): a trait for the
//! "spawn/write/resize/kill a surface by id" surface, with a [`LivePtyBackend`]
//! live implementation. Tests can substitute a recording fake.

use crate::error::TerminalError;
use portable_pty::{native_pty_system, CommandBuilder, PtySize};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Mutex;
use std::thread::JoinHandle;
use std::time::Duration;
use supacode_core::Worktree;
use uuid::Uuid;

/// Default terminal grid until the frontend reports a real size.
pub const DEFAULT_COLS: u16 = 80;
pub const DEFAULT_ROWS: u16 = 24;

/// The per-surface PTY launch config (mirrors the Swift `GhosttySurfaceView`
/// init params that survive the port: command, cwd, env, size).
#[derive(Clone, Debug)]
pub struct PtyCommand {
    pub program: String,
    pub args: Vec<String>,
    /// Working directory; `None` inherits the spawning process's cwd (and is
    /// always `None` for remote worktrees).
    pub cwd: Option<String>,
    pub env: HashMap<String, String>,
    pub cols: u16,
    pub rows: u16,
}

impl PtyCommand {
    pub fn new(program: impl Into<String>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            cwd: None,
            env: HashMap::new(),
            cols: DEFAULT_COLS,
            rows: DEFAULT_ROWS,
        }
    }

    /// The user's interactive shell (`$SHELL`, falling back to `/bin/sh`).
    pub fn shell() -> Self {
        let program = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_string());
        Self::new(program)
    }

    pub fn arg(mut self, arg: impl Into<String>) -> Self {
        self.args.push(arg.into());
        self
    }

    pub fn cwd(mut self, cwd: impl Into<String>) -> Self {
        self.cwd = Some(cwd.into());
        self
    }

    pub fn env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.insert(key.into(), value.into());
        self
    }

    pub fn envs(mut self, vars: HashMap<String, String>) -> Self {
        self.env.extend(vars);
        self
    }

    pub fn size(mut self, cols: u16, rows: u16) -> Self {
        self.cols = cols;
        self.rows = rows;
        self
    }

    /// Build an interactive-shell command for a worktree: the user's shell, the
    /// worktree's local working directory (nil for remote), and the worktree's
    /// `script_environment()`.
    pub fn interactive_for(worktree: &Worktree) -> Self {
        let mut command = Self::shell();
        if let Some(cwd) = worktree.local_working_directory() {
            command.cwd = Some(cwd.to_string());
        }
        command.env.extend(worktree.script_environment());
        command
    }
}

/// A live PTY surface: a master pty, the spawned child, a writer, and a reader
/// thread pumping output into an `mpsc` channel.
pub struct PtySession {
    master: Box<dyn portable_pty::MasterPty + Send>,
    child: Box<dyn portable_pty::Child + Send + Sync>,
    writer: Box<dyn Write + Send>,
    output_rx: Receiver<Vec<u8>>,
    reader: Option<JoinHandle<()>>,
}

impl PtySession {
    /// Open a PTY and spawn the configured child, starting the reader pump.
    pub fn spawn(config: PtyCommand) -> Result<Self, TerminalError> {
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows: config.rows,
                cols: config.cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| TerminalError::Pty(e.to_string()))?;
        let portable_pty::PtyPair { master, slave } = pair;

        let mut builder = CommandBuilder::new(config.program.as_str());
        for arg in &config.args {
            builder.arg(arg.as_str());
        }
        if let Some(cwd) = &config.cwd {
            builder.cwd(cwd.as_str());
        }
        for (key, value) in &config.env {
            builder.env(key.as_str(), value.as_str());
        }

        let child = slave
            .spawn_command(builder)
            .map_err(|e| TerminalError::Pty(e.to_string()))?;
        // Drop our slave handle so the master sees EOF once the child exits.
        drop(slave);

        let mut reader = master
            .try_clone_reader()
            .map_err(|e| TerminalError::Pty(e.to_string()))?;
        let writer = master
            .take_writer()
            .map_err(|e| TerminalError::Pty(e.to_string()))?;

        let (tx, output_rx) = channel::<Vec<u8>>();
        let reader = std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if tx.send(buf[..n].to_vec()).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });

        Ok(Self {
            master,
            child,
            writer,
            output_rx,
            reader: Some(reader),
        })
    }

    /// Write bytes (typically keystrokes) to the PTY.
    pub fn write(&mut self, bytes: &[u8]) -> Result<(), TerminalError> {
        self.writer.write_all(bytes)?;
        self.writer.flush()?;
        Ok(())
    }

    /// Resize the PTY grid.
    pub fn resize(&self, cols: u16, rows: u16) -> Result<(), TerminalError> {
        self.master
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| TerminalError::Pty(e.to_string()))
    }

    /// The output channel fed by the reader thread.
    pub fn output(&self) -> &Receiver<Vec<u8>> {
        &self.output_rx
    }

    /// Non-blocking read of one output chunk.
    pub fn try_read(&self) -> Option<Vec<u8>> {
        self.output_rx.try_recv().ok()
    }

    /// Blocking read with a timeout.
    pub fn read_timeout(&self, timeout: Duration) -> Option<Vec<u8>> {
        self.output_rx.recv_timeout(timeout).ok()
    }

    /// Kill the child process.
    pub fn kill(&mut self) -> Result<(), TerminalError> {
        self.child.kill()?;
        Ok(())
    }

    /// The child's OS process id, if known.
    pub fn process_id(&self) -> Option<u32> {
        self.child.process_id()
    }

    /// Wait for the child to exit, returning its exit code.
    pub fn wait(&mut self) -> Result<u32, TerminalError> {
        let status = self.child.wait()?;
        Ok(status.exit_code())
    }
}

impl Drop for PtySession {
    fn drop(&mut self) {
        // Best-effort: stop the child so the reader thread reaches EOF.
        let _ = self.child.kill();
        if let Some(handle) = self.reader.take() {
            let _ = handle.join();
        }
    }
}

/// The DI seam for surface processes: spawn / write / resize / kill keyed by
/// surface id. The manager depends on this trait, not on [`PtySession`]
/// directly, so a fake backend can drive logical tests deterministically.
pub trait SurfaceBackend: Send + Sync {
    fn spawn_surface(&self, surface_id: Uuid, command: PtyCommand) -> Result<(), TerminalError>;
    fn write(&self, surface_id: Uuid, bytes: &[u8]) -> Result<(), TerminalError>;
    fn resize(&self, surface_id: Uuid, cols: u16, rows: u16) -> Result<(), TerminalError>;
    fn kill(&self, surface_id: Uuid) -> Result<(), TerminalError>;
}

/// The live backend: a registry of real [`PtySession`]s keyed by surface id.
#[derive(Default)]
pub struct LivePtyBackend {
    sessions: Mutex<HashMap<Uuid, PtySession>>,
}

impl LivePtyBackend {
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of live sessions (for diagnostics/tests).
    pub fn session_count(&self) -> usize {
        self.sessions.lock().expect("poisoned").len()
    }
}

impl SurfaceBackend for LivePtyBackend {
    fn spawn_surface(&self, surface_id: Uuid, command: PtyCommand) -> Result<(), TerminalError> {
        let session = PtySession::spawn(command)?;
        self.sessions
            .lock()
            .expect("poisoned")
            .insert(surface_id, session);
        Ok(())
    }

    fn write(&self, surface_id: Uuid, bytes: &[u8]) -> Result<(), TerminalError> {
        let mut sessions = self.sessions.lock().expect("poisoned");
        let session = sessions
            .get_mut(&surface_id)
            .ok_or(TerminalError::UnknownSurface(surface_id))?;
        session.write(bytes)
    }

    fn resize(&self, surface_id: Uuid, cols: u16, rows: u16) -> Result<(), TerminalError> {
        let sessions = self.sessions.lock().expect("poisoned");
        let session = sessions
            .get(&surface_id)
            .ok_or(TerminalError::UnknownSurface(surface_id))?;
        session.resize(cols, rows)
    }

    fn kill(&self, surface_id: Uuid) -> Result<(), TerminalError> {
        let mut session = self
            .sessions
            .lock()
            .expect("poisoned")
            .remove(&surface_id)
            .ok_or(TerminalError::UnknownSurface(surface_id))?;
        session.kill()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn pty_session_runs_printf_and_streams_output() {
        let config = PtyCommand::new("/bin/sh")
            .arg("-c")
            .arg("printf hi");
        let session = PtySession::spawn(config).expect("spawn pty");

        // Read in a short loop until we see "hi" or time out.
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut collected = Vec::new();
        while Instant::now() < deadline {
            match session.read_timeout(Duration::from_millis(200)) {
                Some(chunk) => {
                    collected.extend_from_slice(&chunk);
                    if String::from_utf8_lossy(&collected).contains("hi") {
                        break;
                    }
                }
                None => {
                    // Channel may have closed (EOF) — stop if we already have data.
                    if !collected.is_empty() {
                        break;
                    }
                }
            }
        }
        let text = String::from_utf8_lossy(&collected);
        assert!(text.contains("hi"), "expected 'hi' in output, got {text:?}");
    }

    #[test]
    fn pty_session_write_and_resize() {
        // `cat` echoes back what we write; resize must not error.
        let session = PtySession::spawn(PtyCommand::new("/bin/cat")).expect("spawn cat");
        session.resize(120, 40).expect("resize");

        let mut session = session;
        session.write(b"hello\n").expect("write");
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut collected = Vec::new();
        while Instant::now() < deadline {
            if let Some(chunk) = session.read_timeout(Duration::from_millis(200)) {
                collected.extend_from_slice(&chunk);
                if String::from_utf8_lossy(&collected).contains("hello") {
                    break;
                }
            }
        }
        assert!(String::from_utf8_lossy(&collected).contains("hello"));
        session.kill().expect("kill");
    }

    #[test]
    fn live_backend_spawn_and_kill() {
        let backend = LivePtyBackend::new();
        let id = Uuid::new_v4();
        backend
            .spawn_surface(id, PtyCommand::new("/bin/cat"))
            .expect("spawn");
        assert_eq!(backend.session_count(), 1);
        backend.write(id, b"x").expect("write");
        backend.resize(id, 100, 30).expect("resize");
        backend.kill(id).expect("kill");
        assert_eq!(backend.session_count(), 0);
        // Operating on a gone surface errors.
        assert!(matches!(
            backend.write(id, b"y"),
            Err(TerminalError::UnknownSurface(_))
        ));
    }
}
