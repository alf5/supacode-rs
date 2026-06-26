//! # supacode-github
//!
//! GitHub PR status & checks via the `gh` CLI. Ported from
//! `supacode/Clients/Github/` (porting spec `docs/port-specs/09-github.md`).
//!
//! This subsystem talks to GitHub **exclusively through the `gh` CLI** — no
//! in-app token handling. It powers the sidebar/worktree PR badges (state,
//! number, check rollup, merge readiness), CI run inspection, and PR lifecycle
//! actions, and resolves a repo's GitHub remote + default branch.
//!
//! - [`GithubClient`] — the DI trait (the twelve `gh` operations).
//! - [`GhCliGithubClient`] — the live impl over [`supacode_shell::ShellClient`].
//! - [`gh_output`] — the noisy-stdout balanced-JSON span decoder.
//! - [`query`] / [`matching`] — the batched GraphQL query + branch→PR matching.

pub mod client;
pub mod derived;
pub mod error;
pub mod gh_output;
pub mod matching;
pub mod models;
pub mod query;

pub use client::{GhCliGithubClient, GithubClient};
pub use derived::{
    GithubPullRequestCheckState, PullRequestCheckBreakdown, PullRequestMergeBlockingReason,
    PullRequestMergeQueueState, PullRequestMergeQueueStatus, PullRequestMergeReadiness,
};
pub use error::{GithubCLIError, GithubCliError};
pub use gh_output::{
    balanced_json_spans, decode, decode_if_present, NO_PAYLOAD_MESSAGE, UNDECODABLE_MESSAGE,
};
pub use matching::pull_requests_by_branch;
pub use models::{
    GithubAuthAccount, GithubAuthStatus, GithubAuthStatusResponse, GithubDefaultBranchRef,
    GithubGraphQLPullRequestResponse, GithubMergeQueueEntry, GithubPullRequest,
    GithubPullRequestStatusCheck, GithubPullRequestStatusCheckRollup, GithubRemoteInfo,
    GithubRepoViewRemoteInfoResponse, GithubRepoViewResponse, GithubWorkflowRun,
    PullRequestConnection, PullRequestMergeStrategy, PullRequestNode,
};
pub use query::{escape_graphql_string, make_batch_pull_requests_query};

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::sync::Arc;
    use supacode_shell::{FakeShellClient, ShellOutput};

    // -- representative `gh pr view --json` JSON ----------------------------

    /// A flat PR object with a **bare-array** `statusCheckRollup` (the shape
    /// `gh pr view --json statusCheckRollup` emits).
    const PR_VIEW_JSON: &str = r#"{
      "number": 42,
      "title": "Add widget",
      "state": "OPEN",
      "additions": 120,
      "deletions": 7,
      "isDraft": false,
      "reviewDecision": "APPROVED",
      "mergeable": "MERGEABLE",
      "mergeStateStatus": "CLEAN",
      "updatedAt": "2026-06-20T10:30:00Z",
      "url": "https://github.com/acme/widget/pull/42",
      "headRefName": "feature/widget",
      "baseRefName": "main",
      "statusCheckRollup": [
        { "__typename": "CheckRun", "name": "build", "status": "COMPLETED", "conclusion": "SUCCESS", "detailsUrl": "https://ci/build" },
        { "__typename": "CheckRun", "name": "test", "status": "IN_PROGRESS", "conclusion": null },
        { "__typename": "CheckRun", "name": "lint", "status": "COMPLETED", "conclusion": "FAILURE" },
        { "__typename": "StatusContext", "context": "legacy/ci", "state": "SUCCESS", "targetUrl": "https://ci/legacy" }
      ]
    }"#;

    #[test]
    fn deserializes_gh_pr_view_json() {
        let pr: GithubPullRequest = serde_json::from_str(PR_VIEW_JSON).unwrap();
        assert_eq!(pr.number, 42);
        assert_eq!(pr.title, "Add widget");
        assert_eq!(pr.state, "OPEN");
        assert_eq!(pr.additions, 120);
        assert_eq!(pr.deletions, 7);
        assert!(!pr.is_draft);
        assert_eq!(pr.review_decision.as_deref(), Some("APPROVED"));
        assert_eq!(pr.mergeable.as_deref(), Some("MERGEABLE"));
        assert_eq!(pr.head_ref_name.as_deref(), Some("feature/widget"));
        assert!(pr.updated_at.is_some());

        // The bare-array rollup decoded into four checks via custom decode.
        let checks = pr.checks();
        assert_eq!(checks.len(), 4);
        // StatusContext `context` collapsed into `name`; `targetUrl` into `detailsUrl`.
        let legacy = &checks[3];
        assert_eq!(legacy.name.as_deref(), Some("legacy/ci"));
        assert_eq!(legacy.details_url.as_deref(), Some("https://ci/legacy"));
    }

    #[test]
    fn pr_round_trips_camel_case() {
        let pr: GithubPullRequest = serde_json::from_str(PR_VIEW_JSON).unwrap();
        let json = serde_json::to_string(&pr).unwrap();
        assert!(json.contains("\"isDraft\""));
        assert!(json.contains("\"headRefName\""));
        assert!(json.contains("\"statusCheckRollup\""));
        let back: GithubPullRequest = serde_json::from_str(&json).unwrap();
        assert_eq!(back, pr);
    }

    // -- check-state derivation + breakdown aggregation ---------------------

    #[test]
    fn check_state_derivation_order() {
        use GithubPullRequestCheckState::*;
        let pr: GithubPullRequest = serde_json::from_str(PR_VIEW_JSON).unwrap();
        let states: Vec<_> = pr.checks().iter().map(|c| c.check_state()).collect();
        // build=COMPLETED/SUCCESS, test=IN_PROGRESS, lint=COMPLETED/FAILURE, legacy state=SUCCESS
        assert_eq!(states, vec![Success, InProgress, Failure, Success]);
    }

    #[test]
    fn check_rollup_aggregates_into_breakdown() {
        let pr: GithubPullRequest = serde_json::from_str(PR_VIEW_JSON).unwrap();
        let breakdown = PullRequestCheckBreakdown::from_pull_request(&pr);
        assert_eq!(breakdown.passed, 2);
        assert_eq!(breakdown.failed, 1);
        assert_eq!(breakdown.in_progress, 1);
        assert_eq!(breakdown.expected, 0);
        assert_eq!(breakdown.skipped, 0);
        assert_eq!(breakdown.total(), 4);
        assert_eq!(
            breakdown.summary_text(),
            "1 failed, 1 in progress, 2 successful"
        );
    }

    #[test]
    fn breakdown_summary_empty_when_no_checks() {
        let breakdown = PullRequestCheckBreakdown::default();
        assert_eq!(breakdown.total(), 0);
        assert_eq!(breakdown.summary_text(), "");
    }

    // -- merge readiness ----------------------------------------------------

    #[test]
    fn merge_readiness_checks_failed() {
        let pr: GithubPullRequest = serde_json::from_str(PR_VIEW_JSON).unwrap();
        // The fixture has one failing check → ChecksFailed(1) even though mergeable.
        let readiness = PullRequestMergeReadiness::from_pull_request(&pr);
        assert_eq!(
            readiness.blocking_reason,
            Some(PullRequestMergeBlockingReason::ChecksFailed(1))
        );
        assert!(readiness.is_blocking());
        assert!(!readiness.is_conflicting());
        assert_eq!(readiness.label(), "1 check failed");
    }

    #[test]
    fn merge_readiness_conflicts_take_priority() {
        let json = r#"{"number":1,"title":"t","state":"OPEN","additions":0,"deletions":0,
            "isDraft":false,"mergeable":"CONFLICTING","mergeStateStatus":"DIRTY",
            "reviewDecision":"CHANGES_REQUESTED","url":"u","statusCheckRollup":[]}"#;
        let pr: GithubPullRequest = serde_json::from_str(json).unwrap();
        let readiness = PullRequestMergeReadiness::from_pull_request(&pr);
        assert_eq!(
            readiness.blocking_reason,
            Some(PullRequestMergeBlockingReason::MergeConflicts)
        );
        assert!(readiness.is_conflicting());
        assert_eq!(readiness.label(), "Merge conflicts");
    }

    #[test]
    fn merge_readiness_mergeable() {
        let json = r#"{"number":1,"title":"t","state":"OPEN","additions":0,"deletions":0,
            "isDraft":false,"mergeable":"MERGEABLE","url":"u","statusCheckRollup":[]}"#;
        let pr: GithubPullRequest = serde_json::from_str(json).unwrap();
        let readiness = PullRequestMergeReadiness::from_pull_request(&pr);
        assert_eq!(readiness.blocking_reason, None);
        assert_eq!(readiness.label(), "Mergeable");
    }

    // -- balanced-JSON span decoder -----------------------------------------

    #[test]
    fn balanced_spans_skips_noise_and_stray_braces() {
        let noisy = "nvm: v1.2 loaded\ngarbage { broken\n[1, 2, 3]\n";
        let spans = balanced_json_spans(noisy);
        // The stray `{` never balances and is skipped; only `[1, 2, 3]` survives.
        assert_eq!(spans, vec!["[1, 2, 3]".to_string()]);
        let decoded: Option<Vec<i64>> = decode_if_present(noisy).unwrap();
        assert_eq!(decoded, Some(vec![1, 2, 3]));
    }

    #[test]
    fn balanced_spans_respects_strings_with_braces() {
        let source = "banner: hello {world}\n{\"key\": \"a } string with ] braces\", \"n\": 5}";
        let spans = balanced_json_spans(source);
        // `{world}` balances on its own (one span); then the real object.
        assert_eq!(spans.len(), 2);
        let decoded: serde_json::Value = decode(source).unwrap();
        assert_eq!(decoded["n"], serde_json::json!(5));
        assert_eq!(decoded["key"], serde_json::json!("a } string with ] braces"));
    }

    #[test]
    fn decode_if_present_uses_last_decodable_span() {
        // First span is valid JSON but wrong shape; last span is the real auth payload.
        let source = r#"{"unexpected": true}
{"hosts": {"github.com": [{"active": true, "login": "octocat"}]}}"#;
        let resp: Option<GithubAuthStatusResponse> = decode_if_present(source).unwrap();
        let account = resp.unwrap().active_account().unwrap();
        assert_eq!(account.username, "octocat");
        assert_eq!(account.host, "github.com");
    }

    #[test]
    fn decode_if_present_none_when_no_spans() {
        let decoded: Option<GithubAuthStatusResponse> = decode_if_present("no json here").unwrap();
        assert!(decoded.is_none());
    }

    #[test]
    fn decode_if_present_schema_drift_is_error() {
        // Valid JSON, but never decodes to the target type → undecodable error.
        let source = r#"{"totally": "different"}"#;
        let err = decode_if_present::<Vec<GithubWorkflowRun>>(source).unwrap_err();
        match err {
            GithubCliError::CommandFailed(msg) => assert_eq!(msg, UNDECODABLE_MESSAGE),
            other => panic!("expected CommandFailed, got {other:?}"),
        }
    }

    // -- query builder ------------------------------------------------------

    #[test]
    fn query_aliases_and_escapes_branches() {
        let branches = vec!["main".to_string(), "feat/\"weird\"".to_string()];
        let (query, alias_map) = make_batch_pull_requests_query(&branches, true);
        assert_eq!(alias_map.get("branch0").unwrap(), "main");
        assert_eq!(alias_map.get("branch1").unwrap(), "feat/\"weird\"");
        assert!(query.contains("branch0: pullRequests"));
        assert!(query.contains("branch1: pullRequests"));
        // The `"` in the branch name is escaped in the embedded GraphQL literal.
        assert!(query.contains(r#"headRefName: "feat/\"weird\"""#));
        assert!(query.contains("mergeQueueEntry"));

        let (no_mqe, _) = make_batch_pull_requests_query(&branches, false);
        assert!(!no_mqe.contains("mergeQueueEntry"));
    }

    #[test]
    fn escape_graphql_string_handles_specials() {
        assert_eq!(escape_graphql_string("a\\b\"c\nd\te"), "a\\\\b\\\"c\\nd\\te");
    }

    // -- branch→PR matching -------------------------------------------------

    fn graphql_response(body: &str) -> GithubGraphQLPullRequestResponse {
        serde_json::from_str(body).unwrap()
    }

    #[test]
    fn matching_prefers_upstream_then_ranks_by_state() {
        // Two upstream candidates for the same branch: one OPEN, one MERGED.
        let body = r#"{
          "data": { "repository": { "branch0": { "nodes": [
            { "number": 1, "title": "old", "state": "MERGED", "additions": 0, "deletions": 0,
              "isDraft": false, "url": "u1", "baseRefName": "main",
              "headRepository": { "name": "widget", "owner": { "login": "acme" } } },
            { "number": 2, "title": "new", "state": "OPEN", "additions": 0, "deletions": 0,
              "isDraft": false, "url": "u2", "baseRefName": "main",
              "headRepository": { "name": "widget", "owner": { "login": "acme" } } }
          ] } } }
        }"#;
        let response = graphql_response(body);
        let mut alias_map = std::collections::HashMap::new();
        alias_map.insert("branch0".to_string(), "feature".to_string());

        let by_branch = pull_requests_by_branch(&alias_map, &response, "acme", "widget");
        let pr = by_branch.get("feature").expect("a PR for the branch");
        // OPEN outranks MERGED.
        assert_eq!(pr.number, 2);
        assert_eq!(pr.state, "OPEN");
    }

    // -- FakeShellClient-driven trait calls ---------------------------------

    #[tokio::test]
    async fn auth_status_via_fake_shell() {
        let stdout = r#"{"hosts": {"github.com": [{"active": true, "login": "octocat"}]}}"#;
        let fake = FakeShellClient::new(ShellOutput {
            stdout: stdout.to_string(),
            stderr: String::new(),
            exit_code: 0,
        });
        let client = GhCliGithubClient::with_shell(Arc::new(fake.clone()));

        let status = client.auth_status().await.unwrap().unwrap();
        assert_eq!(status.username, "octocat");
        assert_eq!(status.host, "github.com");

        // Verify the exact argv + login-shell usage.
        let calls = fake.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].exe, "gh");
        assert_eq!(
            calls[0].args,
            vec![
                "auth".to_string(),
                "status".to_string(),
                "--json".to_string(),
                "hosts".to_string()
            ]
        );
        assert!(calls[0].login);
    }

    #[tokio::test]
    async fn pull_request_for_branch_via_fake_shell() {
        let fake = FakeShellClient::new(ShellOutput {
            stdout: PR_VIEW_JSON.to_string(),
            stderr: String::new(),
            exit_code: 0,
        });
        let client = GhCliGithubClient::with_shell(Arc::new(fake.clone()));

        let pr = client
            .pull_request_for_branch(Path::new("/repo"), "feature/widget")
            .await
            .unwrap()
            .expect("a PR");
        assert_eq!(pr.number, 42);

        let calls = fake.calls();
        assert_eq!(calls[0].exe, "gh");
        assert_eq!(calls[0].args[0], "pr");
        assert_eq!(calls[0].args[1], "view");
        assert_eq!(calls[0].args[2], "feature/widget");
        assert_eq!(calls[0].cwd.as_deref(), Some("/repo"));
    }

    #[tokio::test]
    async fn batch_pull_requests_via_fake_shell() {
        let body = r#"{
          "data": { "repository": { "branch0": { "nodes": [
            { "number": 7, "title": "feat", "state": "OPEN", "additions": 3, "deletions": 1,
              "isDraft": false, "url": "u", "baseRefName": "main", "headRefName": "feature",
              "headRepository": { "name": "widget", "owner": { "login": "acme" } },
              "statusCheckRollup": { "contexts": { "nodes": [
                { "name": "build", "status": "COMPLETED", "conclusion": "SUCCESS" }
              ] } } }
          ] } } }
        }"#;
        let fake = FakeShellClient::new(ShellOutput {
            stdout: body.to_string(),
            stderr: String::new(),
            exit_code: 0,
        });
        let client = GhCliGithubClient::with_shell(Arc::new(fake.clone()));

        let by_branch = client
            .batch_pull_requests("github.com", "acme", "widget", &["feature".to_string()])
            .await
            .unwrap();
        let pr = by_branch.get("feature").expect("a PR for feature");
        assert_eq!(pr.number, 7);
        // GraphQL `contexts.nodes` rollup decoded.
        assert_eq!(pr.checks().len(), 1);

        // The graphql call used `api graphql --hostname github.com`.
        let calls = fake.calls();
        assert_eq!(calls[0].args[0], "api");
        assert_eq!(calls[0].args[1], "graphql");
        assert!(calls[0].args.contains(&"--hostname".to_string()));
        assert!(calls[0].args.contains(&"github.com".to_string()));
    }

    #[tokio::test]
    async fn batch_pull_requests_dedups_and_empty_is_noop() {
        let fake = FakeShellClient::new(ShellOutput::empty_success());
        let client = GhCliGithubClient::with_shell(Arc::new(fake.clone()));
        let result = client
            .batch_pull_requests("github.com", "acme", "widget", &[])
            .await
            .unwrap();
        assert!(result.is_empty());
        // No branches → no `gh` call at all.
        assert!(fake.calls().is_empty());
    }

    #[tokio::test]
    async fn is_available_true_on_success() {
        let fake = FakeShellClient::new(ShellOutput {
            stdout: "gh version 2.40.0".to_string(),
            stderr: String::new(),
            exit_code: 0,
        });
        let client = GhCliGithubClient::with_shell(Arc::new(fake));
        assert!(client.is_available().await);
    }

    // -- error mapping ------------------------------------------------------

    #[test]
    fn gateway_timeout_regex_matches() {
        use client::is_gateway_timeout;
        assert!(is_gateway_timeout("error: HTTP 504: Gateway Timeout"));
        assert!(is_gateway_timeout("HTTP/2.0 504 something"));
        assert!(!is_gateway_timeout("HTTP 200 OK"));
        assert!(!is_gateway_timeout("status 504 unrelated"));
        assert!(!is_gateway_timeout("XHTTP 504"));
    }

    #[test]
    fn outdated_detection() {
        use client::is_outdated_github_cli;
        assert!(is_outdated_github_cli("", "unknown flag: --json"));
        assert!(is_outdated_github_cli("", "unknown shorthand flag: 'j' in -json"));
        assert!(!is_outdated_github_cli("", "some other error"));
    }

    #[test]
    fn host_from_url_variants() {
        use client::host_from_url;
        assert_eq!(
            host_from_url("https://github.com/acme/widget").as_deref(),
            Some("github.com")
        );
        assert_eq!(
            host_from_url("https://ghe.example.com/acme/widget").as_deref(),
            Some("ghe.example.com")
        );
        assert_eq!(
            host_from_url("git@github.com:acme/widget.git").as_deref(),
            Some("github.com")
        );
    }

    #[test]
    fn merge_strategy_arguments() {
        assert_eq!(PullRequestMergeStrategy::Squash.gh_argument(), "squash");
        assert_eq!(PullRequestMergeStrategy::Rebase.title(), "Rebase");
        let json = serde_json::to_string(&PullRequestMergeStrategy::Merge).unwrap();
        assert_eq!(json, "\"merge\"");
    }

    #[test]
    fn workflow_run_deserializes() {
        let json = r#"[{"databaseId":555,"workflowName":"CI","name":"ci","displayTitle":"Fix",
            "status":"completed","conclusion":"success","createdAt":"2026-06-20T10:00:00Z",
            "updatedAt":"2026-06-20T10:05:00Z"}]"#;
        let runs: Vec<GithubWorkflowRun> = serde_json::from_str(json).unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].database_id, 555);
        assert_eq!(runs[0].status, "completed");
        assert!(runs[0].created_at.is_some());
    }

    #[test]
    fn merge_queue_status_failable_init() {
        let json = r#"{"number":1,"title":"t","state":"OPEN","additions":0,"deletions":0,
            "isDraft":false,"url":"u","mergeQueueEntry":{"position":2,"estimatedTimeToMerge":120,"state":"QUEUED"}}"#;
        let pr: GithubPullRequest = serde_json::from_str(json).unwrap();
        let status = PullRequestMergeQueueStatus::from_pull_request(&pr).unwrap();
        // 0-based 2 → displayed 3.
        assert_eq!(status.position, 3);
        assert_eq!(status.state, PullRequestMergeQueueState::Queued);
        assert_eq!(status.position_label(), "Position 3");

        // Draft PRs have no queue status.
        let draft_json = json.replace("\"isDraft\":false", "\"isDraft\":true");
        let draft: GithubPullRequest = serde_json::from_str(&draft_json).unwrap();
        assert!(PullRequestMergeQueueStatus::from_pull_request(&draft).is_none());
    }
}
