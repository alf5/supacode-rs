//! Worktree-name suggestion surface.
//!
//! Ported from `Domain/WorktreeNameGenerator.swift` (§2.19 of the domain spec).
//! The pure vocabulary (`ADJECTIVES`, `ANIMALS`) and the candidate-filtering
//! (`available_names`) live in `supacode_core::names`; this module adds the
//! native, RNG-backed picking plus a DI-friendly trait so an LLM-backed
//! suggester (see [`crate::RigNameSuggester`]) can be swapped in behind the
//! same interface.

use std::collections::HashSet;

use async_trait::async_trait;
use rand::seq::IndexedRandom;
use rand::{Rng, RngExt};
use serde::{Deserialize, Serialize};

use supacode_core::names::{available_names, format_suffix, ADJECTIVES, ANIMALS};

/// Context handed to a suggester describing the work the worktree is for.
///
/// Both fields are optional: the offline generator ignores them entirely, while
/// the `rig` suggester uses them to prompt for a descriptive slug. Persisted
/// field names (`task_description`, `branch_hint`) are part of the IPC contract.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NameContext {
    /// Free-form description of the task (e.g. a ticket title).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_description: Option<String>,
    /// A hint at the desired branch name (e.g. `feature/login`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_hint: Option<String>,
}

impl NameContext {
    /// Convenience constructor.
    pub fn new(task_description: Option<String>, branch_hint: Option<String>) -> Self {
        Self {
            task_description,
            branch_hint,
        }
    }

    /// True when neither field carries any usable text — the LLM path has
    /// nothing to work from and the caller should stick to the offline default.
    pub fn is_empty(&self) -> bool {
        field_is_blank(&self.task_description) && field_is_blank(&self.branch_hint)
    }
}

fn field_is_blank(field: &Option<String>) -> bool {
    field.as_deref().map(str::trim).unwrap_or("").is_empty()
}

/// Errors surfaced by a [`WorktreeNameSuggester`].
#[derive(Debug, thiserror::Error)]
pub enum SuggestError {
    /// Every `<adjective>-<animal>-<suffix>` combination for the chosen suffix
    /// is already taken. Matches Swift's `nextName` returning `nil`.
    #[error("no available worktree name: all combinations for the chosen suffix are taken")]
    Exhausted,
    /// The LLM backend is not configured (e.g. no API key in the environment).
    #[error("ai name suggester unavailable: {0}")]
    Unavailable(String),
    /// The LLM backend returned an error or an unusable response.
    #[error("ai name suggester failed: {0}")]
    Backend(String),
}

/// Strategy for proposing a fresh worktree name not already in `existing`.
///
/// Implementors must be `Send + Sync` so the facade can hold them as trait
/// objects and call them from async Tauri command handlers.
#[async_trait]
pub trait WorktreeNameSuggester: Send + Sync {
    /// Propose a name not present (case-insensitively) in `existing`.
    async fn suggest(
        &self,
        ctx: &NameContext,
        existing: &HashSet<String>,
    ) -> Result<String, SuggestError>;
}

/// Always-available offline default: a uniformly random `adjective-animal-NNN`.
///
/// Mirrors `WorktreeNameGenerator.nextName`: pick one random suffix `0..=999`,
/// build the cartesian product for that suffix, drop anything already in the
/// (lowercased) exclusion set, then choose uniformly at random.
#[derive(Debug, Clone, Copy, Default)]
pub struct RandomNameSuggester;

impl RandomNameSuggester {
    /// Construct the offline suggester.
    pub fn new() -> Self {
        Self
    }

    /// Pick a name using the thread RNG. `None` when the randomly chosen suffix
    /// is fully exhausted (every adjective/animal pair is taken).
    pub fn next_name(&self, existing: &HashSet<String>) -> Option<String> {
        let mut rng = rand::rng();
        self.next_name_with(&mut rng, existing)
    }

    /// Pick a name using a caller-supplied RNG. Useful for deterministic tests.
    pub fn next_name_with<R: Rng + ?Sized>(
        &self,
        rng: &mut R,
        existing: &HashSet<String>,
    ) -> Option<String> {
        let suffix: u16 = rng.random_range(0..=999);
        Self::pick_for_suffix(suffix, existing, rng)
    }

    /// Pick a name for one fixed suffix (the per-suffix slice of the namespace).
    /// `None` only when all `ADJECTIVES.len() * ANIMALS.len()` combos are taken.
    pub fn pick_for_suffix<R: Rng + ?Sized>(
        suffix: u16,
        existing: &HashSet<String>,
        rng: &mut R,
    ) -> Option<String> {
        let available = available_names(suffix, existing);
        available.choose(rng).cloned()
    }
}

#[async_trait]
impl WorktreeNameSuggester for RandomNameSuggester {
    async fn suggest(
        &self,
        _ctx: &NameContext,
        existing: &HashSet<String>,
    ) -> Result<String, SuggestError> {
        self.next_name(existing).ok_or(SuggestError::Exhausted)
    }
}

/// Maximum slug length before the trailing collision suffix is appended.
const MAX_SLUG_LEN: usize = 40;

/// Normalize an arbitrary string into a kebab-case slug.
///
/// Lowercases, maps every run of non-`[a-z0-9]` characters to a single `-`,
/// trims leading/trailing `-`, and truncates to [`MAX_SLUG_LEN`]. Returns
/// `None` when nothing usable remains (e.g. the input was all punctuation).
///
/// This is the sanitizer applied to raw LLM output; kept pure so it is unit
/// tested without any network access.
pub fn slugify(raw: &str) -> Option<String> {
    let mut slug = String::with_capacity(raw.len());
    let mut prev_dash = true; // leading dashes are suppressed
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash {
            slug.push('-');
            prev_dash = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.len() > MAX_SLUG_LEN {
        slug.truncate(MAX_SLUG_LEN);
        while slug.ends_with('-') {
            slug.pop();
        }
    }
    if slug.is_empty() {
        None
    } else {
        Some(slug)
    }
}

/// Ensure `base` does not collide (case-insensitively) with `existing`.
///
/// Returns `base` untouched when free; otherwise appends `-NNN` (a 3-digit
/// zero-padded numeric suffix, matching the offline namespace shape) for the
/// first free `1..=999`. `None` when even those are exhausted.
pub fn dedupe_slug(base: &str, existing: &HashSet<String>) -> Option<String> {
    let normalized: HashSet<String> = existing.iter().map(|s| s.to_lowercase()).collect();
    if !normalized.contains(&base.to_lowercase()) {
        return Some(base.to_string());
    }
    for n in 1u16..=999 {
        let candidate = format!("{base}-{}", format_suffix(n));
        if !normalized.contains(&candidate.to_lowercase()) {
            return Some(candidate);
        }
    }
    None
}

/// True when `name` matches the offline `<adjective>-<animal>-<NNN>` shape with
/// values drawn from the shared vocabularies. Used by the facade to validate
/// random output and by tests; exposed because the LLM path produces names that
/// deliberately do *not* match this (free-form slugs).
pub fn is_well_formed_random_name(name: &str) -> bool {
    let mut parts = name.split('-');
    let (Some(adj), Some(animal), Some(suffix), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    ADJECTIVES.contains(&adj)
        && ANIMALS.contains(&animal)
        && suffix.len() == 3
        && suffix.bytes().all(|b| b.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::rngs::StdRng;
    use rand::SeedableRng;

    #[test]
    fn random_name_is_well_formed_and_excluded() {
        let mut rng = StdRng::seed_from_u64(42);
        let mut existing = HashSet::new();
        existing.insert("bold-cat-007".to_string());

        for _ in 0..200 {
            let name = RandomNameSuggester
                .next_name_with(&mut rng, &existing)
                .expect("namespace is far from exhausted");
            assert!(
                is_well_formed_random_name(&name),
                "generated name is not adj-animal-NNN: {name}"
            );
            assert!(
                !existing.contains(&name),
                "generated name collides with exclusion set: {name}"
            );
        }
    }

    #[test]
    fn excluded_name_is_never_returned() {
        // Fill every combo for suffix 7 *except* one, then assert the single
        // free slot is the only thing ever returned.
        let mut existing: HashSet<String> = HashSet::new();
        for adj in ADJECTIVES {
            for animal in ANIMALS {
                existing.insert(format!("{adj}-{animal}-007"));
            }
        }
        let free = "swift-fox-007";
        existing.remove(free);

        let mut rng = StdRng::seed_from_u64(1);
        for _ in 0..50 {
            let picked = RandomNameSuggester::pick_for_suffix(7, &existing, &mut rng)
                .expect("exactly one slot is free");
            assert_eq!(picked, free);
        }
    }

    #[test]
    fn exhausted_suffix_returns_none() {
        // Every combination for suffix 007 is taken -> the per-suffix pick is
        // exhausted (exclusion-exhaustion handling).
        let mut existing: HashSet<String> = HashSet::new();
        for adj in ADJECTIVES {
            for animal in ANIMALS {
                existing.insert(format!("{adj}-{animal}-007"));
            }
        }
        assert_eq!(existing.len(), ADJECTIVES.len() * ANIMALS.len());

        let mut rng = StdRng::seed_from_u64(99);
        assert!(RandomNameSuggester::pick_for_suffix(7, &existing, &mut rng).is_none());
    }

    #[test]
    fn exclusion_is_case_insensitive() {
        // A differently-cased exclusion must still block the name.
        let mut existing: HashSet<String> = HashSet::new();
        for adj in ADJECTIVES {
            for animal in ANIMALS {
                existing.insert(format!("{}-{}-007", adj.to_uppercase(), animal));
            }
        }
        let mut rng = StdRng::seed_from_u64(7);
        assert!(RandomNameSuggester::pick_for_suffix(7, &existing, &mut rng).is_none());
    }

    #[tokio::test]
    async fn suggest_trait_returns_well_formed() {
        let existing = HashSet::new();
        let name = RandomNameSuggester::new()
            .suggest(&NameContext::default(), &existing)
            .await
            .expect("namespace not exhausted");
        assert!(is_well_formed_random_name(&name), "{name}");
    }

    #[test]
    fn slugify_normalizes() {
        assert_eq!(slugify("Add Login Page"), Some("add-login-page".into()));
        assert_eq!(
            slugify("  feature/Cool__Thing!! "),
            Some("feature-cool-thing".into())
        );
        assert_eq!(slugify("ALL-CAPS"), Some("all-caps".into()));
        assert_eq!(slugify("***"), None);
        assert_eq!(slugify(""), None);
    }

    #[test]
    fn slugify_truncates_without_trailing_dash() {
        let long = "a".repeat(100);
        let slug = slugify(&long).unwrap();
        assert_eq!(slug.len(), MAX_SLUG_LEN);
        assert!(!slug.ends_with('-'));

        // A boundary landing on a separator must not leave a trailing dash.
        let words = "word ".repeat(30); // dashes fall on word boundaries
        let slug = slugify(&words).unwrap();
        assert!(!slug.ends_with('-'));
        assert!(slug.len() <= MAX_SLUG_LEN);
    }

    #[test]
    fn dedupe_appends_numeric_suffix_on_collision() {
        let mut existing = HashSet::new();
        existing.insert("login-page".to_string());
        assert_eq!(
            dedupe_slug("login-page", &existing),
            Some("login-page-001".into())
        );

        // Free slug is returned untouched.
        assert_eq!(dedupe_slug("brand-new", &existing), Some("brand-new".into()));

        // Case-insensitive collision still bumps.
        existing.insert("Brand-New".to_string());
        assert_eq!(
            dedupe_slug("brand-new", &existing),
            Some("brand-new-001".into())
        );
    }

    #[test]
    fn dedupe_returns_none_when_fully_exhausted() {
        let mut existing = HashSet::new();
        existing.insert("dup".to_string());
        for n in 1u16..=999 {
            existing.insert(format!("dup-{}", format_suffix(n)));
        }
        assert_eq!(dedupe_slug("dup", &existing), None);
    }

    #[test]
    fn context_emptiness() {
        assert!(NameContext::default().is_empty());
        assert!(NameContext::new(Some("   ".into()), Some("".into())).is_empty());
        assert!(!NameContext::new(Some("fix bug".into()), None).is_empty());
    }

    #[test]
    fn context_serde_round_trip() {
        let ctx = NameContext::new(Some("Add login".into()), Some("feat/login".into()));
        let json = serde_json::to_string(&ctx).unwrap();
        let back: NameContext = serde_json::from_str(&json).unwrap();
        assert_eq!(ctx, back);

        // Empty context serializes to `{}` (fields skipped) and round-trips.
        let empty = NameContext::default();
        assert_eq!(serde_json::to_string(&empty).unwrap(), "{}");
        let back: NameContext = serde_json::from_str("{}").unwrap();
        assert_eq!(empty, back);
    }
}
