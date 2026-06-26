//! The `GithubClient` trait + `GhCliGithubClient` live impl (spec §3.0).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use supacode_shell::{LiveShellClient, ShellClient, ShellError};

use crate::error::GithubCliError;
use crate::gh_output;
use crate::matching::pull_requests_by_branch;
use crate::models::{
    GithubAuthStatus, GithubAuthStatusResponse, GithubGraphQLPullRequestResponse, GithubPullRequest,
    GithubRemoteInfo, GithubRepoViewRemoteInfoResponse, GithubRepoViewResponse, GithubWorkflowRun,
    PullRequestMergeStrategy,
};
use crate::query::make_batch_pull_requests_query;

use std::collections::HashMap;

/// PR fields requested from `gh pr view --json`.
const PR_VIEW_FIELDS: &str = "number,title,state,additions,deletions,isDraft,reviewDecision,mergeable,mergeStateStatus,updatedAt,url,headRefName,baseRefName,statusCheckRollup";
/// Run-list fields requested from `gh run list --json`.
const RUN_LIST_FIELDS: &str =
    "databaseId,workflowName,name,displayTitle,status,conclusion,createdAt,updatedAt";

const CHUNK_SIZE: usize = 5;
const GATEWAY_RETRY_BACKOFF: Duration = Duration::from_secs(1);

/// The DI seam: everything that talks to `gh`.
#[async_trait]
pub trait GithubClient: Send + Sync {
    /// Whether `gh` is installed (`gh --version`). Any error → false.
    async fn is_available(&self) -> bool;

    /// The authenticated account, if any (`gh auth status --json hosts`).
    async fn auth_status(&self) -> Result<Option<GithubAuthStatus>, GithubCliError>;

    /// The repo's default branch (`gh repo view --json defaultBranchRef`).
    async fn default_branch(&self, repo_root: &Path) -> Result<String, GithubCliError>;

    /// Resolve the GitHub remote (`gh repo view --json owner,name,url`). Never
    /// throws — any error maps to `None`.
    async fn resolve_remote_info(&self, repo_root: &Path) -> Option<GithubRemoteInfo>;

    /// The PR for a single branch (`gh pr view <branch> --json ...`). `None`
    /// when no PR exists.
    async fn pull_request_for_branch(
        &self,
        repo_root: &Path,
        branch: &str,
    ) -> Result<Option<GithubPullRequest>, GithubCliError>;

    /// Batch PRs by branch via the aliased GraphQL query (spec §3.6).
    async fn batch_pull_requests(
        &self,
        host: &str,
        owner: &str,
        repo: &str,
        branches: &[String],
    ) -> Result<HashMap<String, GithubPullRequest>, GithubCliError>;

    /// The latest CI run for a branch (`gh run list ...`).
    async fn latest_run(
        &self,
        repo_root: &Path,
        branch: &str,
    ) -> Result<Option<GithubWorkflowRun>, GithubCliError>;

    /// `gh pr merge {n} --{strategy} [--repo {slug}]`.
    async fn merge_pull_request(
        &self,
        repo_root: &Path,
        remote: Option<&GithubRemoteInfo>,
        pr_number: i64,
        strategy: PullRequestMergeStrategy,
    ) -> Result<(), GithubCliError>;

    /// `gh pr close {n} [--repo {slug}]`.
    async fn close_pull_request(
        &self,
        repo_root: &Path,
        remote: Option<&GithubRemoteInfo>,
        pr_number: i64,
    ) -> Result<(), GithubCliError>;

    /// `gh pr ready {n} [--repo {slug}]`.
    async fn mark_pull_request_ready(
        &self,
        repo_root: &Path,
        remote: Option<&GithubRemoteInfo>,
        pr_number: i64,
    ) -> Result<(), GithubCliError>;

    /// `gh run rerun {id} --failed`.
    async fn rerun_failed_jobs(
        &self,
        repo_root: &Path,
        run_id: i64,
    ) -> Result<(), GithubCliError>;

    /// `gh run view {id} --log-failed` (raw text).
    async fn failed_run_logs(
        &self,
        repo_root: &Path,
        run_id: i64,
    ) -> Result<String, GithubCliError>;

    /// `gh run view {id} --log` (raw text).
    async fn run_logs(&self, repo_root: &Path, run_id: i64) -> Result<String, GithubCliError>;
}

/// Live impl: shells out to `gh` through a [`ShellClient`].
#[derive(Clone)]
pub struct GhCliGithubClient {
    shell: Arc<dyn ShellClient>,
    gh_path: PathBuf,
}

impl Default for GhCliGithubClient {
    fn default() -> Self {
        Self::new()
    }
}

impl GhCliGithubClient {
    /// A client over the live (real-process) shell.
    pub fn new() -> Self {
        Self::with_shell(Arc::new(LiveShellClient::new()))
    }

    /// A client over an injected shell (testable with `FakeShellClient`).
    pub fn with_shell(shell: Arc<dyn ShellClient>) -> Self {
        Self {
            shell,
            gh_path: PathBuf::from("gh"),
        }
    }

    /// Run `gh <args>` via a login shell, returning stdout.
    async fn run_gh(&self, args: &[String], cwd: Option<&Path>) -> Result<String, GithubCliError> {
        match self.shell.run_login(&self.gh_path, args, cwd, false).await {
            Ok(out) => Ok(out.stdout),
            Err(err) => Err(map_shell_error(err)),
        }
    }

    /// Fetch one chunk of branches via GraphQL, with 504 retry + GHES fallback.
    async fn fetch_pull_requests_chunk(
        &self,
        host: &str,
        owner: &str,
        repo: &str,
        branches: &[String],
        include_merge_queue_entry: bool,
    ) -> Result<HashMap<String, GithubPullRequest>, GithubCliError> {
        let mut include_merge_queue_entry = include_merge_queue_entry;
        loop {
            let (query, alias_map) =
                make_batch_pull_requests_query(branches, include_merge_queue_entry);
            let args = vec![
                "api".to_string(),
                "graphql".to_string(),
                "--hostname".to_string(),
                host.to_string(),
                "-f".to_string(),
                format!("query={query}"),
                "-f".to_string(),
                format!("owner={owner}"),
                "-f".to_string(),
                format!("repo={repo}"),
            ];

            let stdout = match self.run_gh(&args, None).await {
                Ok(stdout) => stdout,
                Err(GithubCliError::GatewayTimeout) => {
                    // Single 504 retry after a short backoff.
                    tokio::time::sleep(GATEWAY_RETRY_BACKOFF).await;
                    self.run_gh(&args, None).await?
                }
                Err(GithubCliError::CommandFailed(msg))
                    if include_merge_queue_entry && is_merge_queue_unsupported(&msg) =>
                {
                    // GHES < 3.8: re-query without `mergeQueueEntry`.
                    include_merge_queue_entry = false;
                    continue;
                }
                Err(err) => return Err(err),
            };

            if stdout.trim().is_empty() {
                return Ok(HashMap::new());
            }
            let response: GithubGraphQLPullRequestResponse =
                match gh_output::decode_if_present(&stdout)? {
                    Some(response) => response,
                    None => return Ok(HashMap::new()),
                };
            return Ok(pull_requests_by_branch(&alias_map, &response, owner, repo));
        }
    }
}

/// Append `--repo {slug}` when a remote is known.
fn with_repo_arg(mut args: Vec<String>, remote: Option<&GithubRemoteInfo>) -> Vec<String> {
    if let Some(remote) = remote {
        args.push("--repo".to_string());
        args.push(remote.repo_slug());
    }
    args
}

#[async_trait]
impl GithubClient for GhCliGithubClient {
    async fn is_available(&self) -> bool {
        self.run_gh(&["--version".to_string()], None).await.is_ok()
    }

    async fn auth_status(&self) -> Result<Option<GithubAuthStatus>, GithubCliError> {
        let stdout = self
            .run_gh(
                &[
                    "auth".to_string(),
                    "status".to_string(),
                    "--json".to_string(),
                    "hosts".to_string(),
                ],
                None,
            )
            .await?;
        let response: GithubAuthStatusResponse = match gh_output::decode_if_present(&stdout)? {
            Some(response) => response,
            None => return Ok(None),
        };
        Ok(response.active_account())
    }

    async fn default_branch(&self, repo_root: &Path) -> Result<String, GithubCliError> {
        let stdout = self
            .run_gh(
                &[
                    "repo".to_string(),
                    "view".to_string(),
                    "--json".to_string(),
                    "defaultBranchRef".to_string(),
                ],
                Some(repo_root),
            )
            .await?;
        let response: GithubRepoViewResponse = gh_output::decode(&stdout)?;
        Ok(response.default_branch_ref.name)
    }

    async fn resolve_remote_info(&self, repo_root: &Path) -> Option<GithubRemoteInfo> {
        let stdout = self
            .run_gh(
                &[
                    "repo".to_string(),
                    "view".to_string(),
                    "--json".to_string(),
                    "owner,name,url".to_string(),
                ],
                Some(repo_root),
            )
            .await
            .ok()?;
        let response: GithubRepoViewRemoteInfoResponse =
            gh_output::decode_if_present(&stdout).ok().flatten()?;
        let owner = response.owner.login;
        let name = response.name;
        if owner.is_empty() || name.is_empty() {
            return None;
        }
        let host = response
            .url
            .as_deref()
            .and_then(host_from_url)
            .unwrap_or_else(|| "github.com".to_string());
        Some(GithubRemoteInfo {
            host,
            owner,
            repo: name,
        })
    }

    async fn pull_request_for_branch(
        &self,
        repo_root: &Path,
        branch: &str,
    ) -> Result<Option<GithubPullRequest>, GithubCliError> {
        let args = vec![
            "pr".to_string(),
            "view".to_string(),
            branch.to_string(),
            "--json".to_string(),
            PR_VIEW_FIELDS.to_string(),
        ];
        match self.run_gh(&args, Some(repo_root)).await {
            Ok(stdout) => gh_output::decode_if_present::<GithubPullRequest>(&stdout),
            Err(GithubCliError::CommandFailed(msg)) if is_no_pull_request(&msg) => Ok(None),
            Err(err) => Err(err),
        }
    }

    async fn batch_pull_requests(
        &self,
        host: &str,
        owner: &str,
        repo: &str,
        branches: &[String],
    ) -> Result<HashMap<String, GithubPullRequest>, GithubCliError> {
        // Dedup: drop empties, preserve first-seen order.
        let mut seen = HashSet::new();
        let mut deduped: Vec<String> = Vec::new();
        for branch in branches {
            if branch.is_empty() {
                continue;
            }
            if seen.insert(branch.clone()) {
                deduped.push(branch.clone());
            }
        }
        if deduped.is_empty() {
            return Ok(HashMap::new());
        }

        let mut result = HashMap::new();
        for chunk in deduped.chunks(CHUNK_SIZE) {
            let chunk_result = self
                .fetch_pull_requests_chunk(host, owner, repo, chunk, true)
                .await?;
            result.extend(chunk_result);
        }
        Ok(result)
    }

    async fn latest_run(
        &self,
        repo_root: &Path,
        branch: &str,
    ) -> Result<Option<GithubWorkflowRun>, GithubCliError> {
        let stdout = self
            .run_gh(
                &[
                    "run".to_string(),
                    "list".to_string(),
                    "--branch".to_string(),
                    branch.to_string(),
                    "--limit".to_string(),
                    "1".to_string(),
                    "--json".to_string(),
                    RUN_LIST_FIELDS.to_string(),
                ],
                Some(repo_root),
            )
            .await?;
        let runs: Vec<GithubWorkflowRun> = match gh_output::decode_if_present(&stdout)? {
            Some(runs) => runs,
            None => return Ok(None),
        };
        Ok(runs.into_iter().next())
    }

    async fn merge_pull_request(
        &self,
        repo_root: &Path,
        remote: Option<&GithubRemoteInfo>,
        pr_number: i64,
        strategy: PullRequestMergeStrategy,
    ) -> Result<(), GithubCliError> {
        let args = with_repo_arg(
            vec![
                "pr".to_string(),
                "merge".to_string(),
                pr_number.to_string(),
                format!("--{}", strategy.gh_argument()),
            ],
            remote,
        );
        self.run_gh(&args, Some(repo_root)).await.map(|_| ())
    }

    async fn close_pull_request(
        &self,
        repo_root: &Path,
        remote: Option<&GithubRemoteInfo>,
        pr_number: i64,
    ) -> Result<(), GithubCliError> {
        let args = with_repo_arg(
            vec![
                "pr".to_string(),
                "close".to_string(),
                pr_number.to_string(),
            ],
            remote,
        );
        self.run_gh(&args, Some(repo_root)).await.map(|_| ())
    }

    async fn mark_pull_request_ready(
        &self,
        repo_root: &Path,
        remote: Option<&GithubRemoteInfo>,
        pr_number: i64,
    ) -> Result<(), GithubCliError> {
        let args = with_repo_arg(
            vec![
                "pr".to_string(),
                "ready".to_string(),
                pr_number.to_string(),
            ],
            remote,
        );
        self.run_gh(&args, Some(repo_root)).await.map(|_| ())
    }

    async fn rerun_failed_jobs(
        &self,
        repo_root: &Path,
        run_id: i64,
    ) -> Result<(), GithubCliError> {
        let args = vec![
            "run".to_string(),
            "rerun".to_string(),
            run_id.to_string(),
            "--failed".to_string(),
        ];
        self.run_gh(&args, Some(repo_root)).await.map(|_| ())
    }

    async fn failed_run_logs(
        &self,
        repo_root: &Path,
        run_id: i64,
    ) -> Result<String, GithubCliError> {
        let args = vec![
            "run".to_string(),
            "view".to_string(),
            run_id.to_string(),
            "--log-failed".to_string(),
        ];
        self.run_gh(&args, Some(repo_root)).await
    }

    async fn run_logs(&self, repo_root: &Path, run_id: i64) -> Result<String, GithubCliError> {
        let args = vec![
            "run".to_string(),
            "view".to_string(),
            run_id.to_string(),
            "--log".to_string(),
        ];
        self.run_gh(&args, Some(repo_root)).await
    }
}

// ---------------------------------------------------------------------------
// Error mapping (spec §3.2)
// ---------------------------------------------------------------------------

/// Map a `ShellError` to a `GithubCliError`.
pub(crate) fn map_shell_error(err: ShellError) -> GithubCliError {
    match err {
        // Could not spawn `gh` at all → treat as unavailable.
        ShellError::Spawn { .. } => GithubCliError::Unavailable,
        ShellError::MissingFinished { command } => {
            GithubCliError::CommandFailed(format!("command produced no result: {command}"))
        }
        ShellError::Failed(e) => {
            if is_outdated_github_cli(&e.stdout, &e.stderr) {
                GithubCliError::Outdated
            } else if is_gateway_timeout(&e.stderr) {
                GithubCliError::GatewayTimeout
            } else {
                GithubCliError::CommandFailed(e.to_string())
            }
        }
    }
}

/// English-substring detection of an outdated `gh` (spec §3.2).
pub(crate) fn is_outdated_github_cli(stdout: &str, stderr: &str) -> bool {
    let combined = format!("{stdout} {stderr}").to_lowercase();
    combined.contains("unknown flag: --json")
        || (combined.contains("unknown shorthand flag") && combined.contains("json"))
}

/// `\bHTTP(?:/[0-9.]+)?\s+504\b` over stderr, hand-rolled (no `regex` dep).
pub(crate) fn is_gateway_timeout(stderr: &str) -> bool {
    let bytes = stderr.as_bytes();
    let mut search_from = 0usize;
    while let Some(rel) = stderr[search_from..].find("HTTP") {
        let pos = search_from + rel;
        search_from = pos + 4;

        // Word boundary before `HTTP`.
        if pos > 0 {
            let prev = bytes[pos - 1];
            if prev.is_ascii_alphanumeric() || prev == b'_' {
                continue;
            }
        }

        let mut j = pos + 4;
        // Optional `/[0-9.]+`.
        if j < bytes.len() && bytes[j] == b'/' {
            j += 1;
            let digits_start = j;
            while j < bytes.len() && (bytes[j].is_ascii_digit() || bytes[j] == b'.') {
                j += 1;
            }
            if j == digits_start {
                continue;
            }
        }
        // `\s+`.
        let ws_start = j;
        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
            j += 1;
        }
        if j == ws_start {
            continue;
        }
        // `504\b`.
        if j + 3 <= bytes.len() && &bytes[j..j + 3] == b"504" {
            let after = j + 3;
            if after == bytes.len()
                || !(bytes[after].is_ascii_alphanumeric() || bytes[after] == b'_')
            {
                return true;
            }
        }
    }
    false
}

/// GHES < 3.8 rejects the whole query because `mergeQueueEntry` doesn't exist.
fn is_merge_queue_unsupported(message: &str) -> bool {
    let lower = message.to_lowercase();
    lower.contains("mergequeueentry") && lower.contains("doesn't exist")
}

/// `gh pr view` failing because there's simply no PR for the branch.
fn is_no_pull_request(message: &str) -> bool {
    let lower = message.to_lowercase();
    lower.contains("no pull requests found")
        || lower.contains("no open pull requests")
        || lower.contains("no pull request found")
}

/// Extract the host from a repo URL (`https://host/...` or `git@host:...`).
pub(crate) fn host_from_url(url: &str) -> Option<String> {
    if let Some(idx) = url.find("://") {
        let rest = &url[idx + 3..];
        let authority = rest.split('/').next().unwrap_or("");
        // Strip any `userinfo@` and `:port`.
        let host = authority.rsplit('@').next().unwrap_or(authority);
        let host = host.split(':').next().unwrap_or(host);
        if !host.is_empty() {
            return Some(host.to_string());
        }
    } else if let Some(at) = url.find('@') {
        // `git@host:owner/repo`.
        let rest = &url[at + 1..];
        let host = rest.split(':').next().unwrap_or("");
        if !host.is_empty() {
            return Some(host.to_string());
        }
    }
    None
}
