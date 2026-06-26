//! Offline worktree-name vocabulary + pure candidate generation, ported from
//! `Domain/WorktreeNameGenerator.swift`.
//!
//! The random pick and the optional `rig`-backed LLM suggester live in
//! `supacode-ai` (native, needs an RNG / network); this module keeps the pure,
//! wasm-safe data and filtering so the same lists are shared everywhere.

use std::collections::HashSet;

pub const ADJECTIVES: [&str; 28] = [
    "bold", "bright", "brisk", "calm", "clever", "curious", "daring", "eager", "gentle", "happy",
    "jolly", "keen", "lively", "mighty", "nimble", "noble", "playful", "proud", "quick", "quiet",
    "rapid", "shy", "smart", "steady", "sunny", "swift", "witty", "zesty",
];

pub const ANIMALS: [&str; 53] = [
    "cat", "dog", "fox", "bear", "wolf", "lion", "tiger", "leopard", "cheetah", "horse", "cow",
    "pig", "sheep", "goat", "deer", "moose", "rabbit", "hare", "squirrel", "otter", "beaver",
    "badger", "raccoon", "panda", "koala", "kangaroo", "monkey", "gorilla", "lemur", "owl",
    "eagle", "hawk", "falcon", "raven", "crow", "duck", "goose", "swan", "penguin", "seal",
    "dolphin", "whale", "shark", "turtle", "frog", "lizard", "octopus", "squid", "crab",
    "lobster", "bee", "ant", "butterfly",
];

/// Format a numeric suffix as a 3-digit zero-padded string (`7` → `"007"`).
pub fn format_suffix(suffix: u16) -> String {
    format!("{suffix:03}")
}

/// All `<adjective>-<animal>-<suffix>` combinations for one fixed suffix that
/// are not already present (case-insensitively) in `existing`. The caller picks
/// one uniformly at random (see `supacode-ai`). Empty when every combo is taken.
pub fn available_names(suffix: u16, existing: &HashSet<String>) -> Vec<String> {
    let normalized: HashSet<String> = existing.iter().map(|s| s.to_lowercase()).collect();
    let suffix = format_suffix(suffix);
    let mut out = Vec::with_capacity(ADJECTIVES.len() * ANIMALS.len());
    for adj in ADJECTIVES {
        for animal in ANIMALS {
            let name = format!("{adj}-{animal}-{suffix}");
            if !normalized.contains(&name) {
                out.push(name);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suffix_padding() {
        assert_eq!(format_suffix(7), "007");
        assert_eq!(format_suffix(123), "123");
    }

    #[test]
    fn excludes_existing() {
        let mut existing = HashSet::new();
        existing.insert("Bold-Cat-007".to_string()); // case-insensitive
        let names = available_names(7, &existing);
        assert!(!names.contains(&"bold-cat-007".to_string()));
        assert_eq!(names.len(), ADJECTIVES.len() * ANIMALS.len() - 1);
    }
}
