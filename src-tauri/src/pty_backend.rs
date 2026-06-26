//! A [`SurfaceBackend`] that bridges `supacode-terminal` PTY sessions to the
//! Tauri webview.
//!
//! `PtySession` owns its output channel privately, so rather than share it we
//! give every surface a dedicated OS thread that *owns* the session: the thread
//! reads PTY output and emits `terminal-output` events, and receives
//! write/resize/kill commands over an mpsc channel. This keeps the session
//! single-owner (no lock held across reads) while still being event-driven.

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::time::Duration;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use parking_lot::Mutex;
use serde::Serialize;
use supacode_terminal::{PtyCommand, PtySession, SurfaceBackend, TerminalError};
use tauri::{AppHandle, Emitter};
use uuid::Uuid;

/// Event payload for `terminal-output`. `data` is base64 of the raw PTY bytes so
/// multibyte UTF-8 split across reads survives the JSON boundary (the xterm.js
/// glue decodes it to a `Uint8Array`).
#[derive(Clone, Serialize)]
struct TerminalOutput {
    surface_id: String,
    data: String,
}

#[derive(Clone, Serialize)]
struct TerminalExit {
    surface_id: String,
}

enum PtyCmd {
    Write(Vec<u8>),
    Resize(u16, u16),
    Kill,
}

/// Surface backend that streams PTY output to the frontend over Tauri events.
pub struct TauriPtyBackend {
    app: AppHandle,
    channels: Mutex<HashMap<Uuid, Sender<PtyCmd>>>,
}

impl TauriPtyBackend {
    pub fn new(app: AppHandle) -> Self {
        Self {
            app,
            channels: Mutex::new(HashMap::new()),
        }
    }
}

impl SurfaceBackend for TauriPtyBackend {
    fn spawn_surface(&self, surface_id: Uuid, command: PtyCommand) -> Result<(), TerminalError> {
        let session = PtySession::spawn(command)?;
        let (tx, rx) = mpsc::channel::<PtyCmd>();
        self.channels.lock().insert(surface_id, tx);
        let app = self.app.clone();
        std::thread::Builder::new()
            .name(format!("pty-{surface_id}"))
            .spawn(move || run_surface(surface_id, session, rx, app))
            .map_err(|e| TerminalError::Pty(format!("spawn reader thread: {e}")))?;
        Ok(())
    }

    fn write(&self, surface_id: Uuid, bytes: &[u8]) -> Result<(), TerminalError> {
        if let Some(tx) = self.channels.lock().get(&surface_id) {
            let _ = tx.send(PtyCmd::Write(bytes.to_vec()));
        }
        Ok(())
    }

    fn resize(&self, surface_id: Uuid, cols: u16, rows: u16) -> Result<(), TerminalError> {
        if let Some(tx) = self.channels.lock().get(&surface_id) {
            let _ = tx.send(PtyCmd::Resize(cols, rows));
        }
        Ok(())
    }

    fn kill(&self, surface_id: Uuid) -> Result<(), TerminalError> {
        if let Some(tx) = self.channels.lock().remove(&surface_id) {
            let _ = tx.send(PtyCmd::Kill);
        }
        Ok(())
    }
}

fn run_surface(surface_id: Uuid, mut session: PtySession, cmd_rx: Receiver<PtyCmd>, app: AppHandle) {
    let id = surface_id.to_string();
    loop {
        // 1. Apply any pending input/resize/kill (drained first so heavy output
        //    can't starve keystrokes).
        loop {
            match cmd_rx.try_recv() {
                Ok(PtyCmd::Write(bytes)) => {
                    let _ = session.write(&bytes);
                }
                Ok(PtyCmd::Resize(cols, rows)) => {
                    let _ = session.resize(cols, rows);
                }
                Ok(PtyCmd::Kill) => {
                    let _ = session.kill();
                    emit_exit(&app, &id);
                    return;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    let _ = session.kill();
                    emit_exit(&app, &id);
                    return;
                }
            }
        }

        // 2. Pump output with a short timeout so we stay responsive to commands.
        match session.output().recv_timeout(Duration::from_millis(10)) {
            Ok(bytes) => {
                let _ = app.emit(
                    "terminal-output",
                    TerminalOutput {
                        surface_id: id.clone(),
                        data: STANDARD.encode(&bytes),
                    },
                );
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                // PTY reader hit EOF (child exited).
                emit_exit(&app, &id);
                return;
            }
        }
    }
}

fn emit_exit(app: &AppHandle, surface_id: &str) {
    let _ = app.emit(
        "terminal-exit",
        TerminalExit {
            surface_id: surface_id.to_string(),
        },
    );
}
