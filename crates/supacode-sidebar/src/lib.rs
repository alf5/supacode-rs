//! # supacode-sidebar
//!
//! The curated sidebar state for Supacode: the per-repository
//! pinned/unpinned/archived bucket model persisted to `~/.supacode/sidebar.json`,
//! its mutation primitives, and the ordered render projection. Pure logic that
//! depends only on `supacode-core` (+ `supacode-settings` for paths/atomic write).
//! Ported from `Features/Repositories/BusinessLogic/SidebarState.swift`.

pub mod mutate;
pub mod order;
pub mod persist;
pub mod types;

pub use order::{main_worktree_id, ordered_rows, reconcile, OrderedRow};
pub use persist::{load, load_from, save, save_to, sidebar_path};
pub use types::{ArchivedWorktreeRef, Bucket, Item, Section, SidebarState};
