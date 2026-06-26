//! # supacode-terminal
//!
//! The logical terminal model + a PTY session layer for the Supacode Rust/Tauri
//! port. Ported from the Swift `Features/Terminal/` subsystem (porting spec 06).
//!
//! This crate owns the *engine*, not the rendering:
//!
//! - [`split_tree`] — the binary split layout ([`SplitTree`]) with insert / close
//!   / zoom and the focus queries that drive pane navigation.
//! - [`layout_snapshot`] — the persisted `~/.supacode/layouts.json` contract
//!   ([`TerminalLayoutSnapshot`] and friends), faithful to the Swift JSON shape
//!   (the `_0` enum wrapping, uppercase UUIDs, single-string enums), with
//!   [`load_layouts`]/[`save_layouts`] free functions.
//! - [`tab_manager`] — the ordered tab list + selection ([`TerminalTabManager`]).
//! - [`worktree_state`] — the per-worktree engine ([`WorktreeTerminalState`]):
//!   tabs + selection + per-tab split trees + focus + snapshot capture/restore.
//! - [`manager`] — the cross-worktree coordinator ([`WorktreeTerminalManager`]).
//! - [`pty`] — the PTY session layer ([`PtySession`], [`PtyCommand`]) and the DI
//!   [`SurfaceBackend`] seam with a live [`LivePtyBackend`].
//! - [`progress`] — per-tab progress bucketing.
//! - [`blocking_script`] — OSC-133 blocking-script helpers.
//!
//! Domain value types (ids, `SplitDirection`, `RepositoryColor`, `Worktree`,
//! `SkillAgent`, …) are reused from `supacode-core`; this crate never redefines
//! them. The crate is deliberately Tauri-free.

pub mod blocking_script;
pub mod error;
pub mod layout_snapshot;
pub mod manager;
pub mod progress;
pub mod pty;
pub mod split_tree;
pub mod tab_manager;
pub mod worktree_state;

pub use error::TerminalError;
pub use layout_snapshot::{
    base_directory, layouts_path, load_layouts, load_layouts_from, save_layouts, save_layouts_to,
    LayoutNode, LayoutsFile, SplitSnapshot, SurfaceAgentRecord, SurfaceSnapshot, TabSnapshot,
    TerminalLayoutSnapshot,
};
pub use manager::WorktreeTerminalManager;
pub use progress::{
    bucketed_percent, TerminalProgressState, TerminalTabProgressDisplay, TerminalTabProgressStyle,
};
pub use pty::{LivePtyBackend, PtyCommand, PtySession, SurfaceBackend, DEFAULT_COLS, DEFAULT_ROWS};
pub use split_tree::{InsertDirection, Node, Split, SplitTree};
pub use tab_manager::{TerminalTabId, TerminalTabItem, TerminalTabManager};
pub use worktree_state::{CloseSurfaceOutcome, WorktreeTerminalState};

// Re-export the core types this crate's public API leans on, so downstream
// crates can name them without a direct `supacode-core` dependency.
pub use supacode_core::{RepositoryColor, SplitDirection, Worktree, WorktreeId};
