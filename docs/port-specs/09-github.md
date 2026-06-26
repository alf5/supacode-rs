# Porting Spec 09 — GitHub Client (PR status & checks)

Source: `supacode/Clients/Github/` (14 files) plus closely related consumers
(`RepositoriesFeature.swift`, `WorktreeInfoWatcherManager.swift`, the sidebar/popover
views, `ShellClient.swift`, `PullRequestMergeStrategy.swift`).

---

## 1. Purpose & responsibilities

This subsystem talks to GitHub **exclusively through the `gh` CLI** (no direct REST/GraphQL
HTTP client, no token handling in-app). It powers: the sidebar/worktree pull-request badges
(state, number, check rollup, merge readiness, merge-queue position), CI run inspection
(latest run, failed-job logs, re-run failed jobs), and PR lifecycle actions (merge / close /
mark-ready). It also resolves a repo's GitHub remote (host/owner/repo) and default branch, and
reports `gh` availability + the authenticated account. Everything is wrapped behind a
`swift-dependencies` "Client" struct (`GithubCLIClient`) — i.e. a trait-with-live-impl in Rust.

The hot path is `batchPullRequests`: given a host/owner/repo and a list of branch names, it runs
a **batched GraphQL query** (aliased, chunked, with bounded concurrency and a 504 retry) and
returns one best-matching `GithubPullRequest` per branch. The result feeds per-worktree PR badges.

---

## 2. Data types (exhaustive, with persisted/wire shapes)

> None of these are persisted to disk as a file-format contract. They are **wire shapes** decoded
> from `gh` JSON / GraphQL output. The only persisted flag is `githubIntegrationEnabled` (a bool in
> the global settings file, owned by the Settings subsystem — see §4). Treat the JSON key names and
> enum string values below as **gh-compatibility contracts**: they must match exactly what `gh`
> emits, otherwise decoding breaks.

### 2.1 `GithubRemoteInfo`
Identifies the GitHub repo a local checkout points at.
| Swift field | Type | Rust |
|---|---|---|
| `host` | `String` | `String` |
| `owner` | `String` | `String` |
| `repo` | `String` | `String` |

Not Codable; constructed in code. Rust: plain struct, `Clone, PartialEq, Eq`.
Helper `repoSlug(for:)` formats it as `"{host}/{owner}/{repo}"` (used for `gh --repo`).

### 2.2 `GithubPullRequest` — the central badge model
`Decodable, Equatable, Hashable`. Built from the GraphQL `PullRequestNode` (not decoded directly
from a single key map; the JSON decode happens at the node level then is projected). Fields:

| field | Rust type | notes / JSON key |
|---|---|---|
| `number` | `i64` | `number` |
| `title` | `String` | `title` |
| `state` | `String` | `state` — raw GraphQL enum string, e.g. `"OPEN"`, `"MERGED"`, `"CLOSED"`. Compared **uppercased** everywhere. Keep as `String`, do not pre-parse to enum (loose matching). |
| `additions` | `i64` | `additions` |
| `deletions` | `i64` | `deletions` |
| `isDraft` | `bool` | `isDraft` |
| `reviewDecision` | `Option<String>` | `reviewDecision` (e.g. `"CHANGES_REQUESTED"`, `"APPROVED"`, `"REVIEW_REQUIRED"`, or null) |
| `mergeable` | `Option<String>` | `mergeable` (`"MERGEABLE"`, `"CONFLICTING"`, `"UNKNOWN"`) |
| `mergeStateStatus` | `Option<String>` | `mergeStateStatus` (e.g. `"CLEAN"`, `"DIRTY"`, `"BLOCKED"`, `"BEHIND"`) |
| `updatedAt` | `Option<DateTime<Utc>>` | `updatedAt` ISO-8601; decoded with `.iso8601` strategy. Used only for tie-breaking ranking. |
| `url` | `String` | `url` |
| `headRefName` | `Option<String>` | `headRefName` |
| `baseRefName` | `Option<String>` | `baseRefName` |
| `commitsCount` | `Option<i64>` | from GraphQL `commits.totalCount` |
| `authorLogin` | `Option<String>` | from GraphQL `author.login` |
| `statusCheckRollup` | `Option<GithubPullRequestStatusCheckRollup>` | see 2.5 |
| `mergeQueueEntry` | `Option<GithubMergeQueueEntry>` | see 2.4 |

Rust: `#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]`. For the Tauri boundary this is
the struct streamed to the Leptos frontend; serialize with camelCase keys to match the views.

### 2.3 `GithubPullRequestCheckState` (derived enum, not decoded)
```
enum GithubPullRequestCheckState { Success, Failure, InProgress, Expected, Skipped }
```
Pure value, `PartialEq`. Computed from a check (see algorithm §3.4).

### 2.4 `GithubMergeQueueEntry`
`Decodable, Equatable, Hashable`.
| field | Rust | JSON key |
|---|---|---|
| `position` | `i64` | `position` — **observed 0-based** |
| `estimatedTimeToMerge` | `Option<i64>` | `estimatedTimeToMerge` (seconds) |
| `state` | `Option<String>` | `state` |

Computed: `displayPosition = position + 1` (renders 1-based).

### 2.5 `GithubPullRequestStatusCheck` + `GithubPullRequestStatusCheckRollup`
These have **custom decoding** to tolerate two GitHub shapes (CheckRun vs StatusContext).

`GithubPullRequestStatusCheck` (`Decodable, Equatable, Hashable`):
| field | Rust | source keys |
|---|---|---|
| `name` | `Option<String>` | `name` **falling back to** `context` (StatusContext uses `context`) |
| `detailsUrl` | `Option<String>` | `detailsUrl` **falling back to** `targetUrl` (StatusContext uses `targetUrl`) |
| `status` | `Option<String>` | `status` (CheckRun: `QUEUED`/`IN_PROGRESS`/`COMPLETED`) |
| `conclusion` | `Option<String>` | `conclusion` (CheckRun: `SUCCESS`/`FAILURE`/…) |
| `state` | `Option<String>` | `state` (StatusContext: `SUCCESS`/`FAILURE`/`PENDING`/`EXPECTED`/`ERROR`) |

CodingKeys enumerate both: `name, context, detailsUrl, targetUrl, status, conclusion, state`.
Decode rule: `name = name ?? context`; `detailsUrl = detailsUrl ?? targetUrl`; the rest direct
`decodeIfPresent`. In Rust: deserialize a superset struct with all six keys then collapse, or use a
custom `Deserialize` impl. Computed `displayName = name.unwrap_or("Check")`.

`GithubPullRequestStatusCheckRollup` (`Decodable, Equatable, Hashable`) holds `checks: Vec<GithubPullRequestStatusCheck>`.
Custom decode tries, in order:
1. decode the whole value as a bare `[GithubPullRequestStatusCheck]`;
2. else decode object key `contexts` as `[GithubPullRequestStatusCheck]`;
3. else decode object key `contexts` as `{ nodes: [...] }` (the GraphQL shape — this is what the
   batch query actually returns: `statusCheckRollup.contexts.nodes`);
4. else `checks = []`.
All failures are swallowed to the empty list. **Never throws.**

### 2.6 `PullRequestCheckBreakdown` (derived, not decoded)
Counts checks by `checkState`. Fields `passed, failed, inProgress, expected, skipped: i64`.
- `total = passed+failed+inProgress+expected+skipped`.
- `summaryText`: joins, in this exact order, only nonzero parts with `", "`:
  `"{failed} failed"`, `"{inProgress} in progress"`, `"{skipped} skipped"`, `"{expected} expected"`,
  and **if `total > 0`** `"{passed} successful"`. Empty string if no parts.

### 2.7 `PullRequestMergeReadiness` (derived)
`Equatable, Hashable`. Field `blockingReason: Option<PullRequestMergeBlockingReason>`.
`PullRequestMergeBlockingReason` enum: `MergeConflicts`, `ChangesRequested`, `ChecksFailed(i64)`, `Blocked`.
Computed from a `GithubPullRequest` (algorithm §3.5). Helpers: `isBlocking`, `isConflicting`
(== mergeConflicts), and `label` (`"Mergeable"`, `"Merge conflicts"`, `"Changes requested"`,
`"{n} check(s) failed"` with singular/plural, `"Blocked"`).

### 2.8 `PullRequestMergeQueueStatus` (derived, **failable init**)
`Equatable, Hashable`. Nested `State` enum: `Queued, AwaitingChecks, Mergeable, Unmergeable, Locked, Unknown`
parsed from an `Option<String>` uppercased (`QUEUED`→Queued, `AWAITING_CHECKS`→AwaitingChecks,
`MERGEABLE`→Mergeable, `UNMERGEABLE`→Unmergeable, `LOCKED`→Locked, else Unknown).
Fields: `position: i64`, `estimatedTimeToMerge: Option<i64>`, `state: State`.
`from(pull_request) -> Option<Self>`: returns `None` unless PR `state`=="OPEN" (uppercased) **and**
`!isDraft` **and** `mergeQueueEntry` present. Then `position = entry.displayPosition` (1-based),
`estimatedTimeToMerge = entry.estimatedTimeToMerge`, `state = State::from(entry.state)`.
Display: `summary` (state-dependent string), `positionLabel = "Position {position}"`,
`estimatedTimeLabel` (nil if ≤0; `"<1 min left"` if <60s; else `"~{humanized} left"` with
days/hours/minutes abbreviated, max 2 units), `detail` joins `[positionLabel, estimatedTimeLabel]`
present parts with `" · "`.

### 2.9 `GithubWorkflowRun`
`Decodable, Equatable`. From `gh run list --json …`.
| field | Rust | JSON key |
|---|---|---|
| `databaseId` | `i64` | `databaseId` |
| `workflowName` | `Option<String>` | `workflowName` |
| `name` | `Option<String>` | `name` |
| `displayTitle` | `Option<String>` | `displayTitle` |
| `status` | `String` | `status` |
| `conclusion` | `Option<String>` | `conclusion` |
| `createdAt` | `Option<DateTime<Utc>>` | `createdAt` (iso8601) |
| `updatedAt` | `Option<DateTime<Utc>>` | `updatedAt` (iso8601) |

### 2.10 Small response wrappers
- `GithubDefaultBranchRef { name: String }` (Decodable).
- `GithubRepoViewResponse { defaultBranchRef: GithubDefaultBranchRef }` (from `gh repo view --json defaultBranchRef`).
- `GithubRepoViewRemoteInfoResponse` (private) `{ name: String, owner: { login: String }, url: Option<String> }`
  (from `gh repo view --json owner,name,url`).
- `GithubAuthStatus { username: String, host: String }` (in-code result).
- `GithubAuthStatusResponse { hosts: Map<String, Vec<{ active: bool, login: String }>> }`
  (from `gh auth status --json hosts`). Nested account type `GithubAuthAccount { active: bool, login: String }`.

### 2.11 `GithubGraphQLPullRequestResponse` (the batch decode target)
`Decodable`. Shape: `{ data: { repository: { <alias>: { nodes: [PullRequestNode] }, … } } }`.
`repository` is decoded with a **dynamic key container** — each key is a PR-query alias
(`branch0`, `branch1`, …) mapping to a `PullRequestConnection { nodes: [PullRequestNode] }`. Stored
as `pullRequestsByAlias: Map<String, PullRequestConnection>`.

`PullRequestNode` (`Decodable`) fields (all the GraphQL selections):
`number:i64, title:String, state:String, additions:i64, deletions:i64, isDraft:bool,
reviewDecision:Option<String>, mergeable:Option<String>, mergeStateStatus:Option<String>,
updatedAt:Option<DateTime>, url:String, headRefName:Option<String>, baseRefName:Option<String>,
commits:Option<{ totalCount:i64 }>, author:Option<{ login:String }>,
statusCheckRollup:Option<GithubPullRequestStatusCheckRollup>,
mergeQueueEntry:Option<GithubMergeQueueEntry>, headRepository:Option<{ name:String, owner:{ login:String } }>`.
Computed: `pullRequest` (projects to `GithubPullRequest`), `stateRank` (OPEN=2, MERGED=1, else 0),
`matches(owner, repo)` (head-repo owner.login & name match, both lowercased).

### 2.12 Error type `GithubCLIError`
`enum { Unavailable, Outdated, GatewayTimeout, CommandFailed(String) }` with messages:
- Unavailable → "GitHub CLI is unavailable"
- Outdated → "GitHub CLI is outdated. Update to the latest version."
- GatewayTimeout → "GitHub returned a gateway timeout (HTTP 504)."
- CommandFailed(msg) → the message verbatim.

### 2.13 `PullRequestMergeStrategy` (from SettingsShared)
`enum { Merge, Squash, Rebase }`, `Codable` with lowercase raw values `merge|squash|rebase`.
`ghArgument == rawValue`. `title` is the capitalized form. Persisted in settings; used as
`gh pr merge --{merge|squash|rebase}`.

### 2.14 View-layer derived models (pin the sidebar badge shapes)
- `PullRequestStatusModel` (failable init from `Option<GithubPullRequest>`): returns `None` if no PR,
  or if `shouldDisplay` is false (number must be present **and** state != "CLOSED"). Carries
  `pullRequest`, `number`, `state: Option<String>` (uppercased), `title`, `statusChecks: Vec<…>`,
  `detailText: Option<String>`, `isQueued: bool`. For `state=="MERGED"`: `detailText=None`,
  `statusChecks=[]`. Otherwise builds `detailText` from a `(Drafted) ` prefix (when draft) +
  `mergeReadiness.label` (when blocking) + check summary (`summaryText + " check(s)"`). `badgeText` =
  `"#{number}"`. `badgeColor`/`badgeText` come from `PullRequestBadgeStyle`.
- `PullRequestBadgeStyle.style(state, number, isQueued) -> Option<(text, color)>`:
  MERGED → (`"#{n}"`, **purple**); OPEN → (`"#{n}"`, **brown if queued else green**); else `None`.
  Colors: merged=purple, open=green, queued=brown.
- `PullRequestCheckStatusStyle(state)` maps `GithubPullRequestCheckState` → SF Symbol + color + label:
  Success=green checkmark "Success"; Failure=red xmark "Failed"; InProgress=yellow spinner "In progress";
  Expected=yellow clock "Expected"; Skipped=gray minus "Skipped". (Reimplement as CSS classes / icons.)

---

## 3. Key behaviors / algorithms / invariants

### 3.0 Client surface (`GithubCLIClient`) — the trait to port
Twelve async fns (all `Sendable` closures in Swift):
- `defaultBranch(repoRoot) -> String`
- `latestRun(repoRoot, branch) -> Option<GithubWorkflowRun>`
- `resolveRemoteInfo(repoRoot) -> Option<GithubRemoteInfo>` (never throws; errors → None)
- `batchPullRequests(host, owner, repo, branches) -> Map<String, GithubPullRequest>` (key = branch name)
- `mergePullRequest(repoRoot, Option<remote>, prNumber, strategy)`
- `closePullRequest(repoRoot, Option<remote>, prNumber)`
- `markPullRequestReady(repoRoot, Option<remote>, prNumber)`
- `rerunFailedJobs(repoRoot, runID)`
- `failedRunLogs(repoRoot, runID) -> String`
- `runLogs(repoRoot, runID) -> String`
- `isAvailable() -> bool` (runs `gh --version`; any error → false)
- `authStatus() -> Option<GithubAuthStatus>`

### 3.1 Executable resolution (`GithubCLIExecutableResolver`, actor)
Caches the resolved `gh` path; single-flight in-flight resolution (concurrent callers await the
same task). `resolveExecutableURL`:
1. `locateExecutableURL(useLoginShell:false)` → runs `/usr/bin/which gh` **non-login**;
2. if empty/error, retry with `useLoginShell:true` → `which gh` through a **login shell**;
3. if both fail → throw `Unavailable`.
Trims whitespace; empty output → not found. `invalidate()` clears cache + cancels in-flight (used
on ENOENT-style failures to re-resolve).

### 3.2 Running `gh` (`runGh`)
- Resolves the executable, runs `shell.runLogin(exe, args, repoRoot, log:false)`, returns **stdout**.
- On failure, `shouldRetryGhExecution`: if stdout/stderr contains "no such file or directory" or
  "command not found", or exitCode==127, or NSError ENOENT → invalidate resolver, re-resolve, retry once.
- Error mapping: a `ShellClientError` is converted: `isOutdatedGitHubCLI` (stdout+stderr lowercased
  contains "unknown flag: --json", OR contains "unknown shorthand flag" AND "json") → `Outdated`;
  `isGatewayTimeoutStderr` (regex `\bHTTP(?:/[0-9.]+)?\s+504\b` on stderr) → `GatewayTimeout`;
  otherwise `CommandFailed(errorDescription)`. Already-`GithubCLIError` errors pass through.

### 3.3 Noisy-stdout JSON extraction (`GithubCLIOutput`) — important
A **login shell** sources `.zprofile`/`.zshrc` etc., so banners/version-manager lines can prepend
garbage to stdout and corrupt the JSON. Defense:
- `balancedJSONSpans(in:)` — scans for every balanced top-level `{…}` or `[…]` value in source
  order, respecting strings and `\` escapes. An opener that never balances (stray brace from noise)
  is **skipped** so leading noise can't swallow a real later payload.
- `decodeIfPresent<T>(from:)` — returns `None` if no spans; tries spans **in reverse** (last
  decodable span wins, since gh prints JSON after noise); if a span is valid JSON but fails to decode
  it sets `sawValidJSON`; if nothing decodes, logs a 500-char-capped snapshot and throws
  `CommandFailed(undecodableMessage)` when valid JSON was seen (schema drift) else
  `CommandFailed(noPayloadMessage)`.
- `decode<T>(from:)` — like above but throws `CommandFailed(noPayloadMessage)` when **no** payload at all.
- Messages: `noPayloadMessage` = "Could not read GitHub CLI output. Your shell startup files may be
  printing extra output to stdout."; `undecodableMessage` = "Could not parse GitHub CLI output. The
  installed GitHub CLI version may be incompatible."

**Port this carefully** — it's a real robustness behavior. Implement a balanced-span scanner + try
spans from the end; only treat as schema error if a span parses as generic JSON but not as `T`.

### 3.4 Check-state derivation (`GithubPullRequestStatusCheck.checkState`)
Order matters:
1. If `status` present and uppercased != "COMPLETED" → `InProgress`. (CheckRun still running.)
2. Else if `state` present (StatusContext): `SUCCESS`→Success; `FAILURE`/`ERROR`→Failure;
   `EXPECTED`→Expected; `PENDING`→InProgress; default→InProgress.
3. Else if `conclusion` present (completed CheckRun): `SUCCESS`/`NEUTRAL`→Success;
   `CANCELLED`/`SKIPPED`→Skipped; `FAILURE`/`TIMED_OUT`/`ACTION_REQUIRED`/`STARTUP_FAILURE`/`STALE`→Failure;
   default→InProgress.
4. Else → `InProgress`.

### 3.5 Merge readiness (`PullRequestMergeReadiness.init`)
From a PR, with `mergeable`/`mergeStateStatus`/`reviewDecision` uppercased and a check breakdown:
1. `mergeable=="CONFLICTING" || mergeStateStatus=="DIRTY"` → `MergeConflicts`.
2. `reviewDecision=="CHANGES_REQUESTED"` → `ChangesRequested`.
3. `breakdown.failed > 0` → `ChecksFailed(failed)`.
4. `mergeable=="MERGEABLE"` → no blocking (None).
5. else → `Blocked`.

### 3.6 Batch PR fetch (`batchPullRequests`) — the hot path
1. **Dedup** branches: drop empties + dedup preserving first-seen order.
2. If empty → return `{}`.
3. **Chunk** into groups of `chunkSize = 5` (keeps the `statusCheckRollup` GraphQL payload under the
   gateway 504 threshold on busy repos).
4. Run chunks with a **bounded worker pool of `maxConcurrentRequests = 3`** (start 3 tasks, refill as
   each finishes — a task group with sliding window). Each chunk indexed so results merge in order.
5. Merge chunk results into `{branch: GithubPullRequest}` (later chunks override on key collision,
   though branches are partitioned so collisions don't actually occur).

Per-chunk (`fetchPullRequestsChunk`):
- Build the GraphQL query via `makeBatchPullRequestsQuery(branches, includeMergeQueueEntry:true)`
  (see §3.7), run `gh api graphql --hostname {host} -f query=… -f owner=… -f repo=…`.
- **504 retry:** on `GithubCLIError.gatewayTimeout`, sleep `1s` (`gatewayRetryBackoff`) and retry once.
- **GHES < 3.8 fallback:** if the error is `CommandFailed` whose message lowercased contains
  "mergequeueentry" AND "doesn't exist", re-run the query with `includeMergeQueueEntry:false`
  (GHES < 3.8 lacks the `mergeQueueEntry` field and rejects the whole query).
- Empty output → `{}`. Else decode `GithubGraphQLPullRequestResponse` (iso8601 dates), then call
  `pullRequestsByBranch(aliasMap, owner, repo)`.

### 3.7 GraphQL query builder (`makeBatchPullRequestsQuery`)
- One aliased selection per branch: alias `branch{index}`, recorded in `aliasMap[alias]=branch`.
- Selection: `<alias>: pullRequests(first: 5, states: [OPEN, MERGED], headRefName: "<escaped>",
  orderBy: {field: UPDATED_AT, direction: DESC}) { nodes { number title state additions deletions
  isDraft reviewDecision mergeable mergeStateStatus url updatedAt headRefName baseRefName
  commits { totalCount } author { login } [mergeQueueEntry { position estimatedTimeToMerge state }]
  headRepository { name owner { login } } statusCheckRollup { contexts(first: 100) { nodes {
  ... on CheckRun { name status conclusion startedAt completedAt detailsUrl }
  ... on StatusContext { context state targetUrl createdAt } } } } } }`.
- Wrapped in `query($owner: String!, $repo: String!) { repository(owner: $owner, name: $repo) { …selections… } }`.
- `mergeQueueEntry` selection omitted entirely when `includeMergeQueueEntry==false`.
- Branch names escaped via `escapeGraphQLString`: `\`→`\\`, `"`→`\"`, `\n`→`\n`, `\r`→`\r`, `\t`→`\t`.

### 3.8 Branch→PR matching (`pullRequestsByBranch`) — non-obvious, must port faithfully
The query asks `headRefName == branch` but fork PRs (`user:main → main`) also surface when querying
"main" even though the local branch is the PR's **target**. Tiered candidate selection per alias
(owner/repo lowercased):
- **Tier 1 (upstream):** nodes whose `headRepository` owner.login & name match the queried repo
  (lowercased) — most trustworthy.
- **Tier 2 (fork):** nodes with non-nil `headRepository` AND `baseRefName` present and != branch
  (lowercased). (nil baseRefName excluded conservatively.)
- **Tier 3 (deleted fork):** nodes with nil `headRepository` AND `baseRefName` present and != branch.
  Only consulted when Tiers 1&2 empty (deleted-fork never outranks verifiable provenance).
- Use the first non-empty tier; pick the **max** by: higher `stateRank` (OPEN>MERGED>other), then
  newer `updatedAt` (nil = distantPast), then higher `number`. Store under the branch name.

### 3.9 Availability gating (`GithubIntegrationClient`)
`isAvailable()` (MainActor): if `settingsFile.global.githubIntegrationEnabled` is false → clear cache,
return false. Else return a **30s-TTL cached** result of `githubCLI.isAvailable()` with single-flight
(concurrent callers await one probe). Cache is a module-global actor; `clear()` cancels in-flight.

### 3.10 Auth account selection (`GithubAuthStatusParsing.activeAccount`)
`hosts` is an unordered map. Order hosts: `github.com` first, then remaining keys sorted
ascending. Return the first host that has an account with `active==true`, as `(host, login)`. None if
no active account anywhere.

### 3.11 Remote resolution (`resolveRemoteInfoFetcher` + consumer fallback)
`resolveRemoteInfo` runs `gh repo view --json owner,name,url`; on any error → None. Decodes
tolerantly (`decodeIfPresent`, `try?`→None). `host` = host parsed from `url` (via URL host) else
`"github.com"`. Returns None if owner.login or name empty. **Consumer fallback:** the reducer's
`resolveRemoteInfo` helper first tries `githubCLI.resolveRemoteInfo`; if None, falls back to
`gitClient.remoteInfo(repoRoot)` which runs `git -C <path> remote` then `git remote get-url <remote>`
(origin preferred) and parses a GitHub URL. Port both paths.

### 3.12 Polling / refresh cadence (consumer: `WorktreeInfoWatcherManager` + `RepositoriesFeature`)
- A per-repository PR refresh task loops: emit immediately on (re)schedule when `immediate`, then
  `sleep(interval)` and emit `repositoryPullRequestRefresh(repoRootURL, worktreeIDs)` each tick.
- **Intervals:** focused repo (selected worktree belongs to it) = **30s**; unfocused = **60s**.
  (`focusedInterval=.seconds(30)`, `unfocusedInterval=.seconds(60)`.)
- Re-scheduling with an unchanged interval and `!immediate` is a no-op (avoids loop restart).
- Gated by `pullRequestTrackingEnabled` (off → cancel + remove the task). No worktrees → no task.
- On refresh: `RepositoriesFeature.refreshRepositoryPullRequests` resolves remote info (else completes
  with no PRs), collects the repo's branch names, calls `batchPullRequests`, then maps
  `prsByBranch[worktree.name]` into `pullRequestsByWorktreeID` and dispatches `repositoryPullRequestsLoaded`.
  Errors → just complete (no PRs). The feature tracks in-flight repo IDs and **coalesces** overlapping
  refreshes (a queued refresh runs after the in-flight one completes).
- Side effect on load: when a PR transitions to `MERGED` and a `mergedWorktreeAction` (archive/delete)
  is configured, the worktree is auto-archived/deleted (subject to guards). Note for the consuming
  subsystem; not part of the GitHub client itself.

### 3.13 Other actions
- `mergePullRequest`: `gh pr merge {n} --{strategy.ghArgument}` (+ `--repo {slug}` when remote known).
- `closePullRequest`: `gh pr close {n}` (+ `--repo {slug}`).
- `markPullRequestReady`: `gh pr ready {n}` (+ `--repo {slug}`).
- `rerunFailedJobs`: `gh run rerun {runID} --failed`.
- `failedRunLogs`: `gh run view {runID} --log-failed` (returns raw stdout text).
- `runLogs`: `gh run view {runID} --log`.
- `latestRun`: `gh run list --branch {branch} --limit 1 --json databaseId,workflowName,name,displayTitle,status,conclusion,createdAt,updatedAt`,
  decode `[GithubWorkflowRun]` via `decodeIfPresent` (no runs → None), return first.
- `defaultBranch`: `gh repo view --json defaultBranchRef`, return `.defaultBranchRef.name`.

---

## 4. External interactions

### Processes spawned
All via a **login shell** wrapping `gh` (and `/usr/bin/which` for resolution). On macOS the Swift
`ShellClient.runLogin` spawns the user's shell (`$SHELL` or passwd; restricted to zsh/bash/fish, else
`/bin/zsh`) as `<shell> -l -c '<rc-source snippet>; exec "<exe>" "$@"' -- <exe> <args...>`, sourcing
`~/.zshrc` / `~/.bashrc` / fish config so PATH/version-managers are honored. `gh` itself is located
via `which gh` (non-login then login). Env var read: `SHELL`. stdin is `/dev/null`; stdout/stderr
captured line-by-line, joined with `\n`, trimmed. Non-zero exit → `ShellClientError {command, stdout,
stderr, exitCode}`. On cancel: SIGTERM then SIGKILL after 2s grace.

`gh` commands actually run (all cwd = repoRoot when relevant):
| op | argv (after `gh`) |
|---|---|
| version probe | `--version` |
| auth | `auth status --json hosts` |
| default branch | `repo view --json defaultBranchRef` |
| remote info | `repo view --json owner,name,url` |
| batch PRs | `api graphql --hostname {host} -f query={q} -f owner={o} -f repo={r}` |
| latest run | `run list --branch {b} --limit 1 --json databaseId,workflowName,name,displayTitle,status,conclusion,createdAt,updatedAt` |
| merge | `pr merge {n} --{merge\|squash\|rebase} [--repo {host/owner/repo}]` |
| close | `pr close {n} [--repo …]` |
| ready | `pr ready {n} [--repo …]` |
| rerun | `run rerun {id} --failed` |
| failed logs | `run view {id} --log-failed` |
| run logs | `run view {id} --log` |

Git fallback for remote info: `git -C {path} remote`, `git -C {path} remote get-url {remote}`.

### Files read/written
None directly by this subsystem. Indirectly: shell rc files are sourced. The only persisted state is
`githubIntegrationEnabled` (bool) in the global settings JSON, owned by the Settings subsystem.

### Auth
**No tokens handled in-app.** Auth is entirely `gh`'s (its config/keyring). The app only *reads*
`gh auth status`. This is the single biggest portability fact: porting to octocrab would require
re-implementing token discovery.

---

## 5. Recommended Rust mapping

**Crate/module:** `supacode-github` library crate (or `crates/github/`), exposing a
`GithubClient` trait + `GhCliGithubClient` live impl. Tauri commands in the app crate wrap it.

- Trait: `#[async_trait] trait GithubClient: Send + Sync` with the 12 methods of §3.0. Return
  `Result<…, GithubCliError>`. Provide a `MockGithubClient` for tests (mirrors Swift `testValue`).
- Error enum `GithubCliError { Unavailable, Outdated, GatewayTimeout, CommandFailed(String) }`
  via `thiserror`.
- Shell exec: reuse the project's `ShellClient` port (login-shell runner). On Linux, login-shell
  semantics differ (sources `~/.bash_profile`/`~/.profile`/`~/.zprofile`); keep the noisy-stdout
  defense (`balanced_json_spans` + reverse-span decode) because it's still needed.
- Executable resolution: `tokio::sync::OnceCell<PathBuf>` or an `Arc<Mutex<Option<PathBuf>>>` plus a
  single-flight guard; locate via `which gh` (consider the `which` crate as a faster non-shell path,
  but keep the login-shell PATH fallback). Provide `invalidate()`.
- Concurrency: `batch_pull_requests` — chunk (size 5) + bounded concurrency 3 via
  `futures::stream::iter(chunks).map(fetch).buffer_unordered(3).try_collect()`, merge by branch.
  Retry 504 once after `tokio::time::sleep(Duration::from_secs(1))`; GHES fallback re-query without
  `mergeQueueEntry`.
- JSON: `serde` + `serde_json`. Dates: `chrono::DateTime<Utc>` with `chrono::serde` or a custom iso8601
  visitor. Dynamic alias keys: `HashMap<String, PullRequestConnection>`. The dual-shape
  `statusCheckRollup` and `StatusCheck` need `#[serde(untagged)]` or manual `Deserialize`.
- GraphQL query: build the string the same way (aliased per branch); escape branch names identically.
  Alternative: `octocrab`/`graphql_client` — **not recommended** here because the whole design leans on
  `gh`'s auth; staying on `gh` preserves behavior. (octocrab is a viable future redesign — see §6.)
- Derived models (`PullRequestMergeReadiness`, `PullRequestCheckBreakdown`, `PullRequestMergeQueueStatus`,
  `GithubPullRequestCheckState`, `PullRequestStatusModel`, `PullRequestBadgeStyle`,
  `PullRequestCheckStatusStyle`) — pure functions; put compute-only ones (readiness, breakdown, queue,
  check-state) in the shared crate so both Rust and (via serde to the wire) the frontend agree.
  Badge/icon **styling** (`PullRequestBadgeStyle`, `PullRequestCheckStatusStyle`) belongs in the Leptos
  frontend (CSS classes / SVG icons), driven by the serialized `GithubPullRequest` + `checkState`.
- Suggested names: `GhCliGithubClient::batch_pull_requests`, `::resolve_remote_info`, `::default_branch`,
  `::latest_run`, `::merge_pull_request`, `::auth_status`, `gh_output::balanced_json_spans`,
  `gh_output::decode_if_present`, `query::make_batch_pull_requests_query`,
  `matching::pull_requests_by_branch`.
- Polling cadence (consumer side, in the worktree-watcher subsystem): a `tokio` interval task per repo,
  30s focused / 60s unfocused, emitting a Tauri event the frontend (or a Rust reducer) handles by
  calling `batch_pull_requests`. Coalesce overlapping refreshes; key results by branch → worktree.

---

## 6. Risks / Linux-vs-macOS differences / redesign notes

1. **`gh` dependency is load-bearing.** No in-app token. On Linux `gh` must be installed and
   authenticated; behavior identical, but packaging can't assume Homebrew. Keep the
   Unavailable/Outdated UX. Migrating to `octocrab` would remove the `gh` dependency but requires
   re-implementing GitHub auth (token discovery from `gh`'s config, `GH_TOKEN`/`GITHUB_TOKEN`, or a
   device-flow) — a real redesign, not a drop-in. Recommendation: **stay on `gh` for parity**, treat
   octocrab as an optional future backend behind the same trait.
2. **Login-shell stdout pollution** is *more* likely on Linux (varied distro rc files). The
   balanced-JSON-span scanner and reverse-span decode are essential — do not drop them. Test against
   rc files that print banners.
3. **Login-shell invocation differs.** The Swift snippet captures/clears `$@`, sources `~/.zshrc`/
   `~/.bashrc`/fish, then `exec`s — to work around rc scripts that reset positionals or `exit`.
   Reproduce equivalent care on Linux (issues #441, #477, #100 in the Swift). Restrict driven shells
   to zsh/bash/fish, fall back to a known-good shell otherwise.
4. **GHES < 3.8 `mergeQueueEntry` fallback** must be ported (string-match "mergequeueentry" +
   "doesn't exist", re-query without the field). Easy to forget.
5. **504 handling** relies on a regex over stderr (`\bHTTP(?:/[0-9.]+)?\s+504\b`) and a single 1s
   retry per chunk. Reproduce exactly; otherwise busy repos intermittently lose PR state.
6. **Outdated-CLI detection** keys off English substrings ("unknown flag: --json"). Brittle but port
   as-is; consider also checking `gh --version` semver as a hardening improvement.
7. **Date decoding:** `updatedAt`/`createdAt` are only used for ranking/display; a lenient iso8601
   parse that maps failures to `None` is safer than a hard error (matches the optional Swift fields).
8. **`mergeQueueEntry.position` 0-based vs displayed 1-based** — keep `displayPosition = position + 1`;
   don't double-adjust.
9. **Concurrency model:** Swift uses actors for the resolver/availability caches. In Rust prefer
   `tokio::sync::Mutex`/`OnceCell` + single-flight; ensure the availability cache TTL (30s) and the
   resolver single-flight are preserved to avoid hammering `gh`.
10. **Frontend split:** badge text/colors and check icons live in Leptos. Serialize `GithubPullRequest`
    (camelCase) + a precomputed `checkState` per check (or compute in the frontend from the same
    fields) so the sidebar badges render identically. Pin the badge contract: state ∈ {OPEN, MERGED}
    shows `#{number}`; CLOSED hides; OPEN+queued = brown, OPEN = green, MERGED = purple.
