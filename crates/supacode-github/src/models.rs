//! Wire shapes decoded from `gh` JSON / GraphQL output.
//!
//! These are **gh-compatibility contracts**: the JSON key names and enum string
//! values must match what `gh` emits. Ported from `supacode/Clients/Github/`.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::derived::GithubPullRequestCheckState;

/// Lenient ISO-8601 → `Option<DateTime<Utc>>`. Missing/null/unparsable → `None`.
///
/// These timestamps are only used for ranking/display, so a parse failure must
/// not abort decoding (spec §6.7).
pub(crate) fn lenient_opt_datetime<'de, D>(d: D) -> Result<Option<DateTime<Utc>>, D::Error>
where
    D: Deserializer<'de>,
{
    let opt = Option::<String>::deserialize(d)?;
    Ok(opt.and_then(|s| {
        if s.is_empty() {
            return None;
        }
        DateTime::parse_from_rfc3339(&s)
            .ok()
            .map(|dt| dt.with_timezone(&Utc))
    }))
}

/// `{ login: String }` — GraphQL `owner`/`author` sub-selection.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct OwnerLogin {
    #[serde(default)]
    pub login: String,
}

// ---------------------------------------------------------------------------
// 2.1 GithubRemoteInfo
// ---------------------------------------------------------------------------

/// Identifies the GitHub repo a local checkout points at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubRemoteInfo {
    pub host: String,
    pub owner: String,
    pub repo: String,
}

impl GithubRemoteInfo {
    /// `"{host}/{owner}/{repo}"` — the `--repo` slug `gh` expects.
    pub fn repo_slug(&self) -> String {
        format!("{}/{}/{}", self.host, self.owner, self.repo)
    }
}

// ---------------------------------------------------------------------------
// 2.4 GithubMergeQueueEntry
// ---------------------------------------------------------------------------

/// A PR's position in the GitHub merge queue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GithubMergeQueueEntry {
    /// Observed **0-based**.
    #[serde(default)]
    pub position: i64,
    #[serde(default)]
    pub estimated_time_to_merge: Option<i64>,
    #[serde(default)]
    pub state: Option<String>,
}

impl GithubMergeQueueEntry {
    /// Renders 1-based.
    pub fn display_position(&self) -> i64 {
        self.position + 1
    }
}

// ---------------------------------------------------------------------------
// 2.5 GithubPullRequestStatusCheck (+ rollup) — dual-shape custom decode
// ---------------------------------------------------------------------------

/// One status check, tolerating both `CheckRun` and `StatusContext` shapes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GithubPullRequestStatusCheck {
    /// `name` falling back to `context`.
    pub name: Option<String>,
    /// `detailsUrl` falling back to `targetUrl`.
    pub details_url: Option<String>,
    /// CheckRun status: `QUEUED`/`IN_PROGRESS`/`COMPLETED`.
    pub status: Option<String>,
    /// CheckRun conclusion: `SUCCESS`/`FAILURE`/…
    pub conclusion: Option<String>,
    /// StatusContext state: `SUCCESS`/`FAILURE`/`PENDING`/`EXPECTED`/`ERROR`.
    pub state: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawStatusCheck {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    context: Option<String>,
    #[serde(default)]
    details_url: Option<String>,
    #[serde(default)]
    target_url: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    conclusion: Option<String>,
    #[serde(default)]
    state: Option<String>,
}

impl<'de> Deserialize<'de> for GithubPullRequestStatusCheck {
    fn deserialize<D>(d: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = RawStatusCheck::deserialize(d)?;
        Ok(Self {
            name: raw.name.or(raw.context),
            details_url: raw.details_url.or(raw.target_url),
            status: raw.status,
            conclusion: raw.conclusion,
            state: raw.state,
        })
    }
}

impl GithubPullRequestStatusCheck {
    /// `name`, defaulting to `"Check"`.
    pub fn display_name(&self) -> String {
        self.name.clone().unwrap_or_else(|| "Check".to_string())
    }

    /// Derived state (spec §3.4). Order matters.
    pub fn check_state(&self) -> GithubPullRequestCheckState {
        use GithubPullRequestCheckState::*;
        // 1. CheckRun still running.
        if let Some(status) = &self.status {
            if status.to_uppercase() != "COMPLETED" {
                return InProgress;
            }
        }
        // 2. StatusContext.
        if let Some(state) = &self.state {
            return match state.to_uppercase().as_str() {
                "SUCCESS" => Success,
                "FAILURE" | "ERROR" => Failure,
                "EXPECTED" => Expected,
                "PENDING" => InProgress,
                _ => InProgress,
            };
        }
        // 3. Completed CheckRun.
        if let Some(conclusion) = &self.conclusion {
            return match conclusion.to_uppercase().as_str() {
                "SUCCESS" | "NEUTRAL" => Success,
                "CANCELLED" | "SKIPPED" => Skipped,
                "FAILURE" | "TIMED_OUT" | "ACTION_REQUIRED" | "STARTUP_FAILURE" | "STALE" => Failure,
                _ => InProgress,
            };
        }
        // 4. Default.
        InProgress
    }
}

/// A rollup of status checks. Custom decode tolerates four shapes and **never
/// throws** (spec §2.5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GithubPullRequestStatusCheckRollup {
    pub checks: Vec<GithubPullRequestStatusCheck>,
}

fn extract_rollup_checks(value: &Value) -> Vec<GithubPullRequestStatusCheck> {
    // 1. bare array.
    if let Ok(v) = serde_json::from_value::<Vec<GithubPullRequestStatusCheck>>(value.clone()) {
        return v;
    }
    // 1b. our own serialized form `{ checks: [...] }` (round-trip support).
    if let Some(checks) = value.get("checks") {
        if let Ok(v) = serde_json::from_value::<Vec<GithubPullRequestStatusCheck>>(checks.clone()) {
            return v;
        }
    }
    if let Some(contexts) = value.get("contexts") {
        // 2. `{ contexts: [...] }`.
        if let Ok(v) = serde_json::from_value::<Vec<GithubPullRequestStatusCheck>>(contexts.clone())
        {
            return v;
        }
        // 3. `{ contexts: { nodes: [...] } }` (GraphQL shape).
        if let Some(nodes) = contexts.get("nodes") {
            if let Ok(v) =
                serde_json::from_value::<Vec<GithubPullRequestStatusCheck>>(nodes.clone())
            {
                return v;
            }
        }
    }
    // 4. give up — empty.
    Vec::new()
}

impl<'de> Deserialize<'de> for GithubPullRequestStatusCheckRollup {
    fn deserialize<D>(d: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = Value::deserialize(d)?;
        Ok(Self {
            checks: extract_rollup_checks(&value),
        })
    }
}

// ---------------------------------------------------------------------------
// 2.2 GithubPullRequest — the central badge model
// ---------------------------------------------------------------------------

/// The central PR badge model. Serializes camelCase for the Leptos frontend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GithubPullRequest {
    pub number: i64,
    pub title: String,
    /// Raw GraphQL enum string, e.g. `"OPEN"`. Compared uppercased everywhere.
    pub state: String,
    pub additions: i64,
    pub deletions: i64,
    pub is_draft: bool,
    pub review_decision: Option<String>,
    pub mergeable: Option<String>,
    pub merge_state_status: Option<String>,
    pub updated_at: Option<DateTime<Utc>>,
    pub url: String,
    pub head_ref_name: Option<String>,
    pub base_ref_name: Option<String>,
    pub commits_count: Option<i64>,
    pub author_login: Option<String>,
    pub status_check_rollup: Option<GithubPullRequestStatusCheckRollup>,
    pub merge_queue_entry: Option<GithubMergeQueueEntry>,
}

/// `commits` arrives either as `{ totalCount }` (GraphQL) or a `[...]` array
/// (`gh pr view --json commits`).
#[derive(Deserialize)]
#[serde(untagged)]
enum CommitsField {
    Total {
        #[serde(rename = "totalCount")]
        total_count: i64,
    },
    Nodes(Vec<Value>),
}

impl CommitsField {
    fn count(&self) -> i64 {
        match self {
            CommitsField::Total { total_count } => *total_count,
            CommitsField::Nodes(nodes) => nodes.len() as i64,
        }
    }
}

#[derive(Deserialize)]
struct AuthorField {
    #[serde(default)]
    login: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawPullRequest {
    #[serde(default)]
    number: i64,
    #[serde(default)]
    title: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    additions: i64,
    #[serde(default)]
    deletions: i64,
    #[serde(default)]
    is_draft: bool,
    #[serde(default)]
    review_decision: Option<String>,
    #[serde(default)]
    mergeable: Option<String>,
    #[serde(default)]
    merge_state_status: Option<String>,
    #[serde(default, deserialize_with = "lenient_opt_datetime")]
    updated_at: Option<DateTime<Utc>>,
    #[serde(default)]
    url: String,
    #[serde(default)]
    head_ref_name: Option<String>,
    #[serde(default)]
    base_ref_name: Option<String>,
    #[serde(default)]
    commits: Option<CommitsField>,
    #[serde(default)]
    author: Option<AuthorField>,
    #[serde(default)]
    status_check_rollup: Option<GithubPullRequestStatusCheckRollup>,
    #[serde(default)]
    merge_queue_entry: Option<GithubMergeQueueEntry>,
}

impl From<RawPullRequest> for GithubPullRequest {
    fn from(r: RawPullRequest) -> Self {
        Self {
            number: r.number,
            title: r.title,
            state: r.state,
            additions: r.additions,
            deletions: r.deletions,
            is_draft: r.is_draft,
            review_decision: r.review_decision,
            mergeable: r.mergeable,
            merge_state_status: r.merge_state_status,
            updated_at: r.updated_at,
            url: r.url,
            head_ref_name: r.head_ref_name,
            base_ref_name: r.base_ref_name,
            commits_count: r.commits.map(|c| c.count()),
            author_login: r.author.map(|a| a.login),
            status_check_rollup: r.status_check_rollup,
            merge_queue_entry: r.merge_queue_entry,
        }
    }
}

impl<'de> Deserialize<'de> for GithubPullRequest {
    fn deserialize<D>(d: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        Ok(RawPullRequest::deserialize(d)?.into())
    }
}

impl GithubPullRequest {
    /// The checks attached to this PR (empty when no rollup).
    pub fn checks(&self) -> &[GithubPullRequestStatusCheck] {
        match &self.status_check_rollup {
            Some(rollup) => &rollup.checks,
            None => &[],
        }
    }

    /// GraphQL state rank for ranking: OPEN=2, MERGED=1, else 0.
    pub fn state_rank(&self) -> i32 {
        match self.state.to_uppercase().as_str() {
            "OPEN" => 2,
            "MERGED" => 1,
            _ => 0,
        }
    }
}

// ---------------------------------------------------------------------------
// 2.9 GithubWorkflowRun
// ---------------------------------------------------------------------------

/// A CI run (from `gh run list --json …`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GithubWorkflowRun {
    pub database_id: i64,
    #[serde(default)]
    pub workflow_name: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub display_title: Option<String>,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub conclusion: Option<String>,
    #[serde(default, deserialize_with = "lenient_opt_datetime")]
    pub created_at: Option<DateTime<Utc>>,
    #[serde(default, deserialize_with = "lenient_opt_datetime")]
    pub updated_at: Option<DateTime<Utc>>,
}

// ---------------------------------------------------------------------------
// 2.10 Small response wrappers
// ---------------------------------------------------------------------------

/// `{ name }` — `defaultBranchRef`.
#[derive(Debug, Clone, Deserialize)]
pub struct GithubDefaultBranchRef {
    #[serde(default)]
    pub name: String,
}

/// `gh repo view --json defaultBranchRef`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GithubRepoViewResponse {
    pub default_branch_ref: GithubDefaultBranchRef,
}

/// `gh repo view --json owner,name,url`.
#[derive(Debug, Clone, Deserialize)]
pub struct GithubRepoViewRemoteInfoResponse {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub owner: OwnerLogin,
    #[serde(default)]
    pub url: Option<String>,
}

/// The authenticated account (in-code result).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubAuthStatus {
    pub username: String,
    pub host: String,
}

/// One account under a host in `gh auth status --json hosts`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct GithubAuthAccount {
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub login: String,
}

/// `gh auth status --json hosts`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct GithubAuthStatusResponse {
    #[serde(default)]
    pub hosts: HashMap<String, Vec<GithubAuthAccount>>,
}

impl GithubAuthStatusResponse {
    /// The active account (spec §3.10): order `github.com` first, then remaining
    /// keys ascending; return the first host with an `active` account.
    pub fn active_account(&self) -> Option<GithubAuthStatus> {
        let mut keys: Vec<&String> = self.hosts.keys().collect();
        keys.sort();
        let mut ordered: Vec<&String> = Vec::with_capacity(keys.len());
        for k in &keys {
            if k.as_str() == "github.com" {
                ordered.push(*k);
            }
        }
        for k in &keys {
            if k.as_str() != "github.com" {
                ordered.push(*k);
            }
        }
        for host in ordered {
            if let Some(accounts) = self.hosts.get(host) {
                if let Some(acc) = accounts.iter().find(|a| a.active) {
                    return Some(GithubAuthStatus {
                        username: acc.login.clone(),
                        host: host.clone(),
                    });
                }
            }
        }
        None
    }
}

// ---------------------------------------------------------------------------
// 2.11 GraphQL batch decode target
// ---------------------------------------------------------------------------

/// `{ data: { repository: { <alias>: { nodes: [PullRequestNode] } } } }`.
#[derive(Debug, Clone, Deserialize)]
pub struct GithubGraphQLPullRequestResponse {
    #[serde(default)]
    pub data: Option<GraphQLDataField>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GraphQLDataField {
    #[serde(default)]
    pub repository: Option<HashMap<String, PullRequestConnection>>,
}

impl GithubGraphQLPullRequestResponse {
    /// The alias→connection map, if present.
    pub fn repository(&self) -> Option<&HashMap<String, PullRequestConnection>> {
        self.data.as_ref().and_then(|d| d.repository.as_ref())
    }
}

/// `{ nodes: [PullRequestNode] }`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct PullRequestConnection {
    #[serde(default)]
    pub nodes: Vec<PullRequestNode>,
}

/// `{ totalCount }`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct CommitsTotal {
    #[serde(default, rename = "totalCount")]
    pub total_count: i64,
}

/// `{ name, owner { login } }`.
#[derive(Debug, Clone, Deserialize)]
pub struct HeadRepository {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub owner: OwnerLogin,
}

/// A GraphQL `PullRequest` node — all the batch-query selections.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestNode {
    #[serde(default)]
    pub number: i64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub additions: i64,
    #[serde(default)]
    pub deletions: i64,
    #[serde(default)]
    pub is_draft: bool,
    #[serde(default)]
    pub review_decision: Option<String>,
    #[serde(default)]
    pub mergeable: Option<String>,
    #[serde(default)]
    pub merge_state_status: Option<String>,
    #[serde(default, deserialize_with = "lenient_opt_datetime")]
    pub updated_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub head_ref_name: Option<String>,
    #[serde(default)]
    pub base_ref_name: Option<String>,
    #[serde(default)]
    pub commits: Option<CommitsTotal>,
    #[serde(default)]
    pub author: Option<OwnerLogin>,
    #[serde(default)]
    pub status_check_rollup: Option<GithubPullRequestStatusCheckRollup>,
    #[serde(default)]
    pub merge_queue_entry: Option<GithubMergeQueueEntry>,
    #[serde(default)]
    pub head_repository: Option<HeadRepository>,
}

impl PullRequestNode {
    /// Project to the public badge model.
    pub fn pull_request(&self) -> GithubPullRequest {
        GithubPullRequest {
            number: self.number,
            title: self.title.clone(),
            state: self.state.clone(),
            additions: self.additions,
            deletions: self.deletions,
            is_draft: self.is_draft,
            review_decision: self.review_decision.clone(),
            mergeable: self.mergeable.clone(),
            merge_state_status: self.merge_state_status.clone(),
            updated_at: self.updated_at,
            url: self.url.clone(),
            head_ref_name: self.head_ref_name.clone(),
            base_ref_name: self.base_ref_name.clone(),
            commits_count: self.commits.as_ref().map(|c| c.total_count),
            author_login: self.author.as_ref().map(|a| a.login.clone()),
            status_check_rollup: self.status_check_rollup.clone(),
            merge_queue_entry: self.merge_queue_entry.clone(),
        }
    }

    /// OPEN=2, MERGED=1, else 0.
    pub fn state_rank(&self) -> i32 {
        match self.state.to_uppercase().as_str() {
            "OPEN" => 2,
            "MERGED" => 1,
            _ => 0,
        }
    }

    /// Head-repo owner.login & name match (both already lowercased by caller).
    pub fn matches(&self, owner_lower: &str, repo_lower: &str) -> bool {
        match &self.head_repository {
            Some(hr) => {
                hr.owner.login.to_lowercase() == owner_lower
                    && hr.name.to_lowercase() == repo_lower
            }
            None => false,
        }
    }
}

// ---------------------------------------------------------------------------
// 2.13 PullRequestMergeStrategy (from SettingsShared)
// ---------------------------------------------------------------------------

/// Merge strategy passed to `gh pr merge --{strategy}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PullRequestMergeStrategy {
    Merge,
    Squash,
    Rebase,
}

impl PullRequestMergeStrategy {
    /// The `gh` argument (lowercase raw value).
    pub fn gh_argument(&self) -> &'static str {
        match self {
            PullRequestMergeStrategy::Merge => "merge",
            PullRequestMergeStrategy::Squash => "squash",
            PullRequestMergeStrategy::Rebase => "rebase",
        }
    }

    /// Capitalized display title.
    pub fn title(&self) -> &'static str {
        match self {
            PullRequestMergeStrategy::Merge => "Merge",
            PullRequestMergeStrategy::Squash => "Squash",
            PullRequestMergeStrategy::Rebase => "Rebase",
        }
    }
}

/// Decode a `T` from arbitrary JSON text (helper used by tests/consumers).
pub fn decode_json<T: DeserializeOwned>(text: &str) -> Result<T, serde_json::Error> {
    serde_json::from_str(text)
}
