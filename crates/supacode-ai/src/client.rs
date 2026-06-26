//! `AiClient` — the provider-agnostic facade the Tauri backend calls.
//!
//! It pairs an optional *primary* (AI) suggester with the always-available
//! offline [`RandomNameSuggester`]. The public entry point
//! [`AiClient::suggest_worktree_name`] tries the primary first and **always**
//! falls back to the offline generator when the primary is absent or errors —
//! so callers get a usable name with no network and no API key.

use std::collections::HashSet;

use crate::suggester::{NameContext, RandomNameSuggester, SuggestError, WorktreeNameSuggester};

/// Dependency-injection-friendly entry point for AI features.
pub struct AiClient {
    /// The preferred suggester (e.g. the rig/LLM backend). `None` means
    /// AI is unconfigured and only the offline default is used.
    primary: Option<Box<dyn WorktreeNameSuggester>>,
    /// The offline fallback, always present.
    fallback: RandomNameSuggester,
}

impl AiClient {
    /// Build the default client.
    ///
    /// With the `rig` feature enabled it attempts to construct the LLM-backed
    /// suggester from the environment ([`RigNameSuggester::from_env`]); a
    /// missing/blank API key (or rig being disabled) simply leaves the primary
    /// unset. Never panics and never performs I/O.
    ///
    /// [`RigNameSuggester::from_env`]: crate::RigNameSuggester::from_env
    pub fn new() -> Self {
        let primary: Option<Box<dyn WorktreeNameSuggester>> = {
            #[cfg(feature = "rig")]
            {
                match crate::RigNameSuggester::from_env() {
                    Ok(s) => Some(Box::new(s)),
                    Err(e) => {
                        tracing::debug!(
                            error = %e,
                            "rig name suggester unavailable; using offline default"
                        );
                        None
                    }
                }
            }
            #[cfg(not(feature = "rig"))]
            {
                None
            }
        };
        Self {
            primary,
            fallback: RandomNameSuggester::new(),
        }
    }

    /// A client with no primary suggester — offline only. Handy for tests and
    /// for deployments that deliberately disable AI.
    pub fn offline() -> Self {
        Self {
            primary: None,
            fallback: RandomNameSuggester::new(),
        }
    }

    /// Build a client around an explicit primary suggester (any
    /// [`WorktreeNameSuggester`]), keeping the offline fallback.
    pub fn with_primary<S>(primary: S) -> Self
    where
        S: WorktreeNameSuggester + 'static,
    {
        Self {
            primary: Some(Box::new(primary)),
            fallback: RandomNameSuggester::new(),
        }
    }

    /// Whether an AI (primary) suggester is configured.
    pub fn ai_enabled(&self) -> bool {
        self.primary.is_some()
    }

    /// Suggest a worktree name for `ctx`, avoiding everything in `existing`.
    ///
    /// Tries the primary suggester first; on absence or any error, falls back
    /// to the offline `adjective-animal-NNN` generator. The only error this can
    /// return is [`SuggestError::Exhausted`], when even the offline namespace
    /// has no free slot for the randomly chosen suffix.
    pub async fn suggest_worktree_name(
        &self,
        ctx: &NameContext,
        existing: &HashSet<String>,
    ) -> Result<String, SuggestError> {
        if let Some(primary) = &self.primary {
            match primary.suggest(ctx, existing).await {
                Ok(name) => return Ok(name),
                Err(e) => tracing::warn!(
                    error = %e,
                    "primary name suggester failed; falling back to offline generator"
                ),
            }
        }
        self.fallback.suggest(ctx, existing).await
    }
}

impl Default for AiClient {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::suggester::is_well_formed_random_name;
    use async_trait::async_trait;

    /// Test double that returns a fixed result without any network access.
    struct FakeSuggester(Result<String, ()>);

    #[async_trait]
    impl WorktreeNameSuggester for FakeSuggester {
        async fn suggest(
            &self,
            _ctx: &NameContext,
            _existing: &HashSet<String>,
        ) -> Result<String, SuggestError> {
            match &self.0 {
                Ok(s) => Ok(s.clone()),
                Err(()) => Err(SuggestError::Backend("boom".into())),
            }
        }
    }

    #[tokio::test]
    async fn primary_success_is_returned_verbatim() {
        let client = AiClient::with_primary(FakeSuggester(Ok("add-login-page".into())));
        assert!(client.ai_enabled());
        let name = client
            .suggest_worktree_name(&NameContext::default(), &HashSet::new())
            .await
            .unwrap();
        assert_eq!(name, "add-login-page");
    }

    #[tokio::test]
    async fn primary_failure_falls_back_to_offline() {
        let client = AiClient::with_primary(FakeSuggester(Err(())));
        assert!(client.ai_enabled());
        let name = client
            .suggest_worktree_name(&NameContext::default(), &HashSet::new())
            .await
            .unwrap();
        assert!(
            is_well_formed_random_name(&name),
            "fallback should be adj-animal-NNN, got {name}"
        );
    }

    #[tokio::test]
    async fn offline_client_uses_random_generator() {
        let client = AiClient::offline();
        assert!(!client.ai_enabled());
        let name = client
            .suggest_worktree_name(
                &NameContext::new(Some("anything".into()), None),
                &HashSet::new(),
            )
            .await
            .unwrap();
        assert!(is_well_formed_random_name(&name), "{name}");
    }

    #[tokio::test]
    async fn new_without_api_key_is_offline() {
        // Ensure no key leaks in from the host environment.
        let prior = std::env::var("ANTHROPIC_API_KEY").ok();
        std::env::remove_var("ANTHROPIC_API_KEY");

        let client = AiClient::new();
        assert!(!client.ai_enabled(), "no key -> no AI suggester");
        let name = client
            .suggest_worktree_name(&NameContext::default(), &HashSet::new())
            .await
            .unwrap();
        assert!(is_well_formed_random_name(&name), "{name}");

        if let Some(v) = prior {
            std::env::set_var("ANTHROPIC_API_KEY", v);
        }
    }
}
