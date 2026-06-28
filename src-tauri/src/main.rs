// Prevent a console window on Windows in release.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! Supacode desktop application (Tauri v2 backend).
//!
//! The native host process. It owns the ported clients (git, github, settings,
//! terminal/PTY, ai) and the orchestration state, exposing them to the Leptos
//! webview through Tauri commands + events.

mod commands;
mod pty_backend;
mod repositories;
mod socket;
mod state;

use std::sync::Arc;

use tauri::{Emitter, Manager};
use tracing_subscriber::{fmt, prelude::*, EnvFilter};

use pty_backend::TauriPtyBackend;
use state::AppState;
use supacode_terminal::WorktreeTerminalManager;

fn main() {
    // webkit2gtk's DMABUF renderer raises "Gdk Error 71 (Protocol error)" on a
    // number of Wayland compositors (and nested/VM sessions), leaving a blank or
    // dead window. Disabling it falls back to a reliable render path. Set before
    // GTK initializes; respect an explicit override so power users can opt back in.
    #[cfg(target_os = "linux")]
    {
        if std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none() {
            std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
        }
    }

    init_tracing();

    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let handle = app.handle().clone();

            // The PTY backend streams output to the webview, so it needs the app
            // handle. Build the terminal manager on top of it and stash the
            // whole application state.
            let backend = Arc::new(TauriPtyBackend::new(handle.clone()));
            let manager = WorktreeTerminalManager::new(backend.clone());
            app.manage(AppState::new(manager, backend));

            // Serve the CLI control socket.
            socket::spawn(handle.clone());

            // Load the repository roster asynchronously after launch.
            tauri::async_runtime::spawn(async move {
                let state = handle.state::<AppState>();
                repositories::reload_repositories(&state).await;
                let _ = handle.emit("repositories-changed", ());
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::ping,
            commands::app_info,
            commands::repos_snapshot,
            commands::repos_refresh,
            commands::repos_open,
            commands::pick_repository_folder,
            commands::select_worktree,
            commands::worktree_create,
            commands::worktree_pin,
            commands::worktree_unpin,
            commands::worktree_archive,
            commands::worktree_unarchive,
            commands::worktree_delete,
            commands::worktree_terminal,
            commands::terminal_open_tab,
            commands::terminal_close_tab,
            commands::terminal_select_tab,
            commands::pty_write,
            commands::pty_resize,
            commands::pty_snapshot,
            commands::settings_get,
            commands::settings_set,
            commands::ai_suggest_worktree_name,
            commands::command_palette_items,
            commands::command_run,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Supacode");
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("info,supacode=debug"));
    tracing_subscriber::registry()
        .with(fmt::layer().with_target(true))
        .with(filter)
        .init();
}
