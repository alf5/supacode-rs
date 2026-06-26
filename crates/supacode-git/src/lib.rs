//! # supacode-git
//!
//! The git shell-out subsystem ported from `supacode/Clients/Git/GitClient.swift`
//! (porting spec `docs/port-specs/04-git.md`).
//!
//! [`GitClient`] is the DI facade for every git worktree/branch/status/remote
//! operation that drives Supacode's sidebar and new-worktree flow. The live
//! implementation, [`LiveGitClient`], runs `git` through an injected
//! [`supacode_shell::ShellClient`] so the whole stack is unit-testable with a
//! fake transport and transport-swappable (local process vs. `ssh`).
//!
//! ## Linux note
//!
//! The macOS app delegated `repo_root`, worktree listing, and local worktree
//! creation to a bundled `wt` bash helper. `wt` is not available on Linux, so
//! every operation here is expressed with plain `git` subcommands
//! (`git worktree list --porcelain`, `git worktree add`, `git for-each-ref`,
//! `git rev-parse`, `git symbolic-ref`, `git diff --numstat`, …).
//!
//! The bulk of the logic is pure output parsing ([`parse`]) and pure URL parsing
//! ([`remote_info`]); the shell is only touched at the trait boundary.

pub mod client;
pub mod error;
pub mod lock;
pub mod parse;
pub mod remote_info;

pub use client::{
    is_git_repository_at, CreateWorktreeOptions, GitClient, GitCreateStream, GitWorktreeCreateEvent,
    LiveGitClient,
};
pub use error::{map_shell_error, GitClientError, GitOperation};
pub use lock::{
    admin_directory, current_supacode_lock_payload, parse_supacode_lock_metadata,
    remove_supacode_lock, write_supacode_lock, SupacodeWorktreeLockMetadata, WorktreeAdminEntry,
    FALLBACK_LOCK_PAYLOAD, SUPACODE_LOCK_OWNER,
};
pub use parse::{
    basename, count_nonempty_lines, is_valid_branch_name, parse_ref_lines,
    parse_worktree_porcelain, relative_path, sum_numstat, WorktreePorcelainRow,
};
pub use remote_info::{parse_github_remote_info, GithubRemoteInfo};
