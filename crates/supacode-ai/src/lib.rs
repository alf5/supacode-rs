//! # supacode-ai
//!
//! LLM / AI layer for Supacode. Ported from the AI-candidate behavior of
//! `Domain/WorktreeNameGenerator.swift` (§2.19 of the domain spec).
//!
//! The crate provides a single capability today — suggesting a worktree name —
//! behind the [`WorktreeNameSuggester`] trait, with two implementations:
//!
//! * [`RandomNameSuggester`] — the always-available, offline default. Picks a
//!   uniformly random `adjective-animal-NNN` from the shared vocabulary in
//!   `supacode_core::names`, excluding names already in use.
//! * [`RigNameSuggester`] (default `rig` feature) — uses the `rig` crate
//!   (`rig-core`) to prompt an Anthropic Claude model for a descriptive
//!   kebab-case slug derived from a task/branch description.
//!
//! The [`AiClient`] facade is what the Tauri backend calls
//! ([`AiClient::suggest_worktree_name`]). It prefers the AI suggester when one
//! is configured and **always** falls back to the offline generator when the
//! API key is absent or any error occurs — so the crate compiles and its tests
//! pass with no network access and no API key. The rig-backed path is only ever
//! constructed when `ANTHROPIC_API_KEY` is set, which the test suite never does.

mod client;
mod suggester;

#[cfg(feature = "rig")]
mod rig_suggester;

pub use client::AiClient;
pub use suggester::{
    dedupe_slug, is_well_formed_random_name, slugify, NameContext, RandomNameSuggester,
    SuggestError, WorktreeNameSuggester,
};

#[cfg(feature = "rig")]
pub use rig_suggester::RigNameSuggester;

// Re-export the shared vocabulary so callers (and the frontend) can reference
// the same lists without reaching into `supacode_core` directly.
pub use supacode_core::names::{ADJECTIVES, ANIMALS};
