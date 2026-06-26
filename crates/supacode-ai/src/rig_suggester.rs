//! rig-core (the `rig` crate) backed worktree-name suggester.
//!
//! Compiled only with the default `rig` feature. It proposes a short kebab-case
//! slug derived from the task/branch description by prompting an Anthropic
//! Claude model, then sanitizes and de-duplicates the result against the
//! existing names. Construction reads the API key from the environment; every
//! failure mode is surfaced as a [`SuggestError`] so the public facade can fall
//! back to the offline [`RandomNameSuggester`](crate::RandomNameSuggester).
//!
//! Nothing here runs during `cargo test` — the suggester is only built when an
//! `ANTHROPIC_API_KEY` is present, which the offline test suite never sets.

use std::collections::HashSet;

use async_trait::async_trait;
use rig_core::client::completion::CompletionClient;
use rig_core::completion::Prompt;
use rig_core::providers::anthropic::{self, completion::CLAUDE_OPUS_4_8};

use crate::suggester::{dedupe_slug, slugify, NameContext, SuggestError, WorktreeNameSuggester};

/// Env var overriding the model id. Defaults to Anthropic Claude Opus 4.8.
const MODEL_ENV: &str = "SUPACODE_AI_MODEL";
/// Env var carrying the Anthropic API key.
const API_KEY_ENV: &str = "ANTHROPIC_API_KEY";

const PREAMBLE: &str = "You name git worktrees. Given a short description of a \
coding task and/or a branch hint, reply with ONE concise, descriptive \
kebab-case slug (lowercase ASCII words joined by single hyphens, no leading \
verb noise, 2-4 words, no surrounding quotes or punctuation, no file \
extension). Reply with the slug ONLY and nothing else.";

/// LLM-backed [`WorktreeNameSuggester`] using rig-core's Anthropic provider.
#[derive(Clone)]
pub struct RigNameSuggester {
    client: anthropic::Client,
    model: String,
}

impl std::fmt::Debug for RigNameSuggester {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RigNameSuggester")
            .field("model", &self.model)
            .finish_non_exhaustive()
    }
}

impl RigNameSuggester {
    /// Build from `ANTHROPIC_API_KEY` in the environment.
    ///
    /// Returns [`SuggestError::Unavailable`] when the key is missing or blank —
    /// the facade treats that as "use the offline default", never an error to
    /// the user.
    pub fn from_env() -> Result<Self, SuggestError> {
        let key = std::env::var(API_KEY_ENV)
            .map_err(|_| SuggestError::Unavailable(format!("{API_KEY_ENV} not set")))?;
        if key.trim().is_empty() {
            return Err(SuggestError::Unavailable(format!("{API_KEY_ENV} is empty")));
        }
        Self::with_api_key(key)
    }

    /// Build with an explicit API key. The model id comes from
    /// [`MODEL_ENV`] or defaults to [`CLAUDE_OPUS_4_8`].
    pub fn with_api_key(api_key: impl Into<String>) -> Result<Self, SuggestError> {
        let client = anthropic::Client::new(api_key.into())
            .map_err(|e| SuggestError::Backend(format!("anthropic client init: {e}")))?;
        let model = std::env::var(MODEL_ENV).unwrap_or_else(|_| CLAUDE_OPUS_4_8.to_string());
        Ok(Self { client, model })
    }

    /// The model id this suggester will prompt.
    pub fn model(&self) -> &str {
        &self.model
    }
}

/// Render the user-turn prompt from the optional context fields.
fn build_prompt(ctx: &NameContext) -> String {
    let mut out = String::new();
    if let Some(task) = ctx.task_description.as_deref() {
        let task = task.trim();
        if !task.is_empty() {
            out.push_str("Task: ");
            out.push_str(task);
            out.push('\n');
        }
    }
    if let Some(branch) = ctx.branch_hint.as_deref() {
        let branch = branch.trim();
        if !branch.is_empty() {
            out.push_str("Branch hint: ");
            out.push_str(branch);
            out.push('\n');
        }
    }
    out.push_str("Slug:");
    out
}

#[async_trait]
impl WorktreeNameSuggester for RigNameSuggester {
    async fn suggest(
        &self,
        ctx: &NameContext,
        existing: &HashSet<String>,
    ) -> Result<String, SuggestError> {
        if ctx.is_empty() {
            return Err(SuggestError::Unavailable(
                "no task description or branch hint to derive a slug from".into(),
            ));
        }

        let agent = self
            .client
            .agent(self.model.as_str())
            .preamble(PREAMBLE)
            .max_tokens(64)
            .build();

        let raw = agent
            .prompt(build_prompt(ctx))
            .await
            .map_err(|e| SuggestError::Backend(format!("completion failed: {e}")))?;

        let base = slugify(&raw)
            .ok_or_else(|| SuggestError::Backend(format!("model returned no usable slug: {raw:?}")))?;

        dedupe_slug(&base, existing).ok_or(SuggestError::Exhausted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_prompt_includes_present_fields_only() {
        let p = build_prompt(&NameContext::new(
            Some("Add login page".into()),
            Some("feature/login".into()),
        ));
        assert!(p.contains("Task: Add login page"));
        assert!(p.contains("Branch hint: feature/login"));
        assert!(p.trim_end().ends_with("Slug:"));

        let p = build_prompt(&NameContext::new(Some("only task".into()), None));
        assert!(p.contains("Task: only task"));
        assert!(!p.contains("Branch hint"));
    }

    #[test]
    fn from_env_without_key_is_unavailable_not_panic() {
        // The offline test environment carries no key; guard against a stray one.
        let prior = std::env::var(API_KEY_ENV).ok();
        std::env::remove_var(API_KEY_ENV);
        let err = RigNameSuggester::from_env().unwrap_err();
        assert!(matches!(err, SuggestError::Unavailable(_)), "{err:?}");
        if let Some(v) = prior {
            std::env::set_var(API_KEY_ENV, v);
        }
    }
}
