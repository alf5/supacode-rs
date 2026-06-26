# Porting Spec 07 — Repositories Feature (Orchestration Core) + Sidebar

Source (Swift): `supacode/Features/Repositories/**`, `supacode/Domain/**`,
`supacode/Clients/{Repositories,Workspace}/**`,
`SupacodeSettingsShared/{Models,BusinessLogic,Support}/**`.

This is the heart of the macOS app. It owns the in-memory roster of repositories
and worktrees, the user-curated sidebar layout (pin / unpin / archive buckets,
ordering, branch nesting, collapse), the create / archive / delete / remove
flows, selection + selection history, and the persisted `sidebar.json` file.
Everything else (terminal, detail pane, settings) hangs off the `Delegate`
events this feature emits.

---

## 1. Purpose & Responsibilities

- Load repositories from persisted roots (local paths + remote SSH ids), classify
  each as **git** or **folder**, enumerate their worktrees, and keep an in-memory
  roster (`repositories: IdentifiedArrayOf<Repository>`).
- Maintain the user-curated sidebar tree (`SidebarState`) — section order, per-repo
  collapse, pinned / unpinned / archived buckets, per-row ordering, branch-prefix
  collapse, and per-repo / per-row title & color customization — persisted atomically
  to `~/.supacode/sidebar.json`.
- Drive the major user flows as command→effect chains: create worktree (random or
  prompted), archive / unarchive, delete worktree, remove repository / folder (with
  optional trash), pin / unpin, reorder, selection (single + multi + history
  back/forward), and reveal-in-sidebar.
- Recompute cached render projections (`sidebarStructure`, `selectedWorktreeSlice`,
  `toolbarNotificationGroups`) after each action so the view does zero layout work.

Port target: a Rust workspace crate `supacode-repositories` (domain + orchestration),
exposing Tauri commands + events; the sidebar render projection is recomputed in
Rust and pushed to Leptos as a serializable snapshot.

---

## 2. Data Types

> Persisted shapes are **file-compatibility contracts** — match the JSON exactly.
> Swift uses `JSONEncoder` with `.prettyPrinted + .sortedKeys` for `sidebar.json`.
> Optional fields are **omitted when nil** (encode-if-present); absent keys decode
> to defaults. Dates encode as Swift's default `Date` strategy = **seconds since
> 2001-01-01 (Apple reference epoch) as a JSON number (Double)**. Preserve this for
> `archivedAt` round-trip, or migrate deliberately.

### 2.1 Branded IDs

`RepositoryID` and `WorktreeID` (`Domain/RepositoryIdentity.swift`) are thin
single-string newtypes. They `Codable` as a bare JSON string (single-value
container) and are used as `OrderedDictionary` keys in `sidebar.json` (so the
on-disk key is the raw string).

```rust
// supacode-domain
#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RepositoryId(pub String);
#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WorktreeId(pub String);
```

ID derivation rules (must match exactly — these are the JSON map keys):

- **Local repo id** = absolute, standardized filesystem path (`/Users/x/repo`).
- **Remote repo id** = `host.authority + path`, e.g. `me@server:2222/srv/repo`.
  `authority` = `[user@]host[:port]` with IPv6 host bracketed; port **always**
  folded in (unlike `displayAuthority`, which drops port 22).
- **Local worktree id** = working-directory absolute path.
- **Remote worktree id** = `host.authority + workingDirectoryPath`.
- **Folder synthetic worktree id** = the repo root path (== repo id string),
  re-wrapped as a `WorktreeId`. A folder repo's single worktree shares the repo's
  id string. (`Repository.folderWorktreeID(for:)`.)
- Discriminator: a local id always starts with `/`; a remote authority never does.

### 2.2 `RemoteHost` (`SupacodeSettingsShared/Models/RemoteHost.swift`)

| Field | Rust type | JSON key | Notes |
|---|---|---|---|
| `alias` | `String` | `alias` | ssh host / `~/.ssh/config` alias. |
| `username` | `Option<String>` | `username` | optional override. |
| `port` | `Option<i32>` | `port` | optional override. |

Derived (not stored): `sshDestination` = `user@alias` or `alias` (bare host even
for IPv6). `authority` = `[user@]host[:port]` (IPv6 bracketed, port always
included). `displayAuthority` = same but omits port 22. `init?(authority:)` parses
`[user@]host[:port]` back, IPv6 bracket-aware. `sshOptionArguments` = `["-p","<port>"]`
when port set, else `[]`. Codable (struct, all keys present/optional standard).

### 2.3 `RepositoryKind` / `RepositoryLocation` / `WorktreeLocation`

- `RepositoryKind` = `git | folder` (in-memory only, not persisted; flips freely
  on reload as a directory is (un)initialized as git).
- `RepositoryLocation` = `Local(PathBuf)` | `Remote { host: RemoteHost, path: String }`.
  Provides `host`, `local_root_url` (`None` for remote), `display_url`, `path`, `id`.
  `normalizedRemotePath` trims trailing slashes (keep ≥1 char).
  `parse(persistedID:)`: leading `/` → local; else split at first `/` into
  `authority` + `path`, parse host, `Remote`. (Used by remote add/edit, removal.)
- `WorktreeLocation` = `Local { working_directory, repository_root }` |
  `Remote { host, working_directory: String, repository_root: String }`. Provides
  `host`, `working_directory` (display URL), `repository_root_url`,
  `local_working_directory` (`None` for remote), `repository_location`, `id`.

### 2.4 `Repository` (`Domain/Repository.swift`) — in-memory only

| Field | Rust type | Notes |
|---|---|---|
| `location` | `RepositoryLocation` | source of truth for id/host/rootURL. |
| `kind` | `RepositoryKind` | git vs folder. |
| `name` | `String` | display name. |
| `worktrees` | `IndexMap<WorktreeId, Worktree>` (ordered, id-keyed) | Swift `IdentifiedArrayOf<Worktree>`. |
| `id` | `RepositoryId` | derived from `location`. |

Derived: `host`, `is_git_repository` (`kind == git`), `root_url` (display),
`local_root_url`, `initials`, `with_worktrees`.

Static helpers to port (`Repository.*`):
- `isGitRepository(at:)` — synchronous FileManager heuristic approximating git's
  `is_git_directory()`: (1) last path component is `.bare` or `.git` → true;
  (2) `<root>/.git` exists (file or dir) → true; (3) `HEAD` (regular file) +
  `objects` + `refs` all present at root → true; else false.
- `name(for:)` — `lastPathComponent`; if `.bare`/`.git`, use parent dir name; if
  empty, full path.
- `initials(from:)` — first letters of first two alnum word-runs, else first 2
  chars, uppercased.
- `sidebarDisplayName(custom:fallback:)` — trimmed custom else fallback.
- `folderWorktreeID(for:)` — synthetic worktree id = standardized root path.

### 2.5 `Worktree` (`Domain/Worktree.swift`) — in-memory only

| Field | Rust type | Notes |
|---|---|---|
| `id` | `WorktreeId` | derived from `location`. |
| `location` | `WorktreeLocation` | |
| `kind` | `RepositoryKind` | git worktree vs folder synthetic. |
| `name` | `String` | **the branch name** (per Sidebar reconcile). |
| `detail` | `String` | subtitle (path detail); empty → `None`. |
| `createdAt` | `Option<DateTime>` | |
| `isMissing` | `bool` | admin entry exists but working dir gone → orphan UI. |
| `isAttached` | `bool` | false for detached-HEAD git worktrees and folder synthetics; gates branch-targeted actions. |

Derived: `host`, `working_directory`, `repository_root_url`,
`local_working_directory`, `is_folder`, `renamed(new_name)` (preserves location/id),
`scriptEnvironment` = `{SUPACODE_WORKTREE_PATH, SUPACODE_ROOT_PATH}`.

### 2.6 `SidebarState` — **persisted to `~/.supacode/sidebar.json`** (THE contract)

(`BusinessLogic/SidebarState.swift`.) Root object:

| Field | Rust type | JSON key | Encoding |
|---|---|---|---|
| `schemaVersion` | `i32` (default `0`) | `schemaVersion` | **always encoded**. `0` = "not migrated / migrator failed"; only the boot migrator writes `1`. Absent on decode → `0`. |
| `sections` | `IndexMap<RepositoryId, Section>` | `sections` | ordered map; **section insertion order = sidebar repo order**. Absent → `{}`. Always encoded. |
| `focusedWorktreeID` | `Option<WorktreeId>` | `focusedWorktreeID` | encode-if-present. Last focused worktree for restore-on-launch. |

`Section`:

| Field | Rust type | JSON key | Encoding |
|---|---|---|---|
| `collapsed` | `bool` (default `false`) | `collapsed` | **always encoded**. Absent → `false`. |
| `buckets` | `IndexMap<BucketId, Bucket>` | `buckets` | **always encoded**. Absent → `{}`. |
| `title` | `Option<String>` | `title` | encode-if-present. User repo-name override. |
| `color` | `Option<RepositoryColor>` | `color` | encode-if-present. |

`BucketId` enum, **raw string values**: `"pinned" | "unpinned" | "archived"`.

`Bucket`:

| Field | Rust type | JSON key | Encoding |
|---|---|---|---|
| `items` | `IndexMap<WorktreeId, Item>` | `items` | **always encoded**. Insertion order = row order within bucket. Absent → `{}`. |
| `collapsedBranchPrefixes` | `HashSet<String>` (default empty) | `collapsedBranchPrefixes` | **omit when empty**; decode is fault-tolerant (`try?` → on malformed value, drop just this field, keep the bucket). Path-component prefixes whose nested children are collapsed. |

`Item`:

| Field | Rust type | JSON key | Encoding |
|---|---|---|---|
| `archivedAt` | `Option<DateTime>` | `archivedAt` | encode-if-present. **Non-nil iff currently in `.archived`** (mutating API clears it on leaving archived). Reliable "is archived?" flag. |
| `title` | `Option<String>` | `title` | encode-if-present. Per-row name override. |
| `color` | `Option<RepositoryColor>` | `color` | encode-if-present; malformed color decodes to `None` (`try?`), not a hard error. |

`ArchivedWorktreeRef` (in-memory fan-out, not persisted): `{ repository_id, worktree_id, archived_at }`.

### 2.7 `RepositoryColor` (`SupacodeSettingsShared/Models/RepositoryColor.swift`)

Codable as a **single JSON string** (single-value container). Cases:
`red, orange, yellow, green, teal, blue, purple` serialize to their lowercase
name; `custom(String)` serializes to `#RRGGBB` or `#RRGGBBAA` (uppercased on
parse). `parse`: lowercase name match → predefined; else must start with `#` and
be valid 6- or 8-hex → `custom(UPPERCASE)`; else `None`. On decode, an
unrecognized value **throws** at the `RepositoryColor` level — but every call site
in `sidebar.json` wraps decode in `try?` so a bad color just drops to `None`.

```rust
pub enum RepositoryColor { Red, Orange, Yellow, Green, Teal, Blue, Purple, Custom(String) }
// Serialize/Deserialize via the rawValue string; custom hex validated #RRGGBB[AA].
```

### 2.8 Pending creation + progress

`PendingWorktree` (`Domain/PendingWorktree.swift`, in-memory):
`{ id: WorktreeId ("pending:<uuid>"), repository_id, progress: WorktreeCreationProgress, customization: Option<Customization> }`.
`Customization = { title: Option<String>, color: Option<RepositoryColor> }`.

`WorktreeCreationProgress` (`Domain/WorktreeCreationProgress.swift`):
`{ stage: WorktreeCreationStage, worktree_name: Option<String>, base_ref: Option<String>,
copy_ignored: Option<bool>, copy_untracked: Option<bool>, ignored_files_to_copy_count: Option<i32>,
untracked_files_to_copy_count: Option<i32>, fetch_remote_name: Option<String>,
command_text: Option<String>, latest_output_line: Option<String>, output_lines: Vec<String> }`.
`WorktreeCreationStage = loadingLocalBranches | choosingWorktreeName | checkingRepositoryMode |
resolvingBaseReference | fetchingOrigin | creatingWorktree`. Carries display helpers
(`titleText`, `detailText`, `liveOutputLines`) and `appendOutputLine(line, maxLines)`
(ring-buffer cap; `maxLines = 200`).

`WorktreeCreationProgressUpdateThrottle { stride }`: emits the **first** line
immediately, then every `stride`-th (stride = 20); `flush()` emits if any unsent.
Used to throttle stream→UI progress updates.

### 2.9 `WorktreePlacementOverride` (`Models/WorktreePlacementOverride.swift`)

`{ name: Option<String>, path: Option<String> }`. `name` = leaf folder override
(default: branch name); `path` = parent dir override (default: resolved base).
`nameValidationError(name)`: empty → ok (`None`); contains `/` or `\` → "can't
contain slashes"; equals `.`, `..`, or (case-insensitive) `.git` → "is invalid";
else ok.

### 2.10 Sidebar render projections (in-memory caches, recomputed each action)

These are NOT persisted; they are computed in the reducer and read by the view.
Port them as serializable snapshots pushed to Leptos.

- `SidebarItemFeature.State` (`Reducer/SidebarItemFeature.swift`) — per-row view
  state. Fields: `id, repository_id, kind (gitWorktree|folder), name, branch_name,
  subtitle: Option, working_directory, repository_accent: Option<RepositoryColor>,
  is_main_worktree, is_pinned, has_merged_badge, is_missing, host: Option<RemoteHost>,
  custom_title: Option, custom_tint: Option<RepositoryColor>, lifecycle (Lifecycle),
  added_lines: Option<i32>, removed_lines: Option<i32>, pull_request: Option<GithubPullRequest>,
  pull_request_branch_at_query_time: Option<String>, running_scripts: Vec<RunningScript{id:Uuid,tint}>,
  agents: Vec<AgentInstance>, has_agent_activity, surface_ids: Vec<Uuid>,
  has_terminal_projection, is_progress_busy, has_unseen_notifications,
  notifications: Vec<..>, is_dragging, should_focus_terminal}`.
  `Lifecycle = idle | pending | archiving | deletingScript | deleting`. (`isTerminating`
  = archiving/deletingScript/deleting.)
- `SidebarStructure` (`BusinessLogic/SidebarStructure.swift`) — the single render
  plan. `sections: Vec<Section>` where `Section = highlight{kind,row_ids} |
  repository{repository_id, groups: Vec<SidebarItemGroup>} | folder{repository_id,row_id} |
  failedRepository{repository_id, root_url, custom_title, color, is_remote} | placeholder`.
  Plus `hoisted_row_ids: HashSet`, `hotkey_slots`, `slot_by_id: Map<WorktreeId,usize>`,
  `repository_highlight_by_id`, `hoist_summary_by_repository_id`, `reorderable_repository_ids`.
- `SidebarItemGroup { slot: Slot(main{is_sole}|pinnedTail|pending|unpinnedTail),
  repository_id, row_ids }`.
- `SidebarActiveClassification` (Int raw, 1..10, lower = higher priority):
  `unreadAwaitingRunning=1, unreadAwaiting=2, unreadAgentRunning=3, unreadAgent=4,
  unreadRunning=5, awaitingRunning=6, awaiting=7, agentRunning=8, agent=9, running=10`.
  Pure `classify(hasUnread, hasAwaiting, hasAgent, hasRunning) -> Option`.
- `SelectedWorktreeSlice`, `ToolbarNotificationRepositoryGroup` — cached detail
  projections (see file; secondary for this port).

### 2.11 `SidebarSelection` (`Views/SidebarSelection.swift`)

`enum { Worktree(WorktreeId), ArchivedWorktrees, FailedRepository(RepositoryId) }`.
This is the single selection slot (`State.selection: Option<SidebarSelection>`).
Multi-select lives separately in `sidebarSelectedWorktreeIDs: HashSet<WorktreeId>`.

### 2.12 Top-level feature `State` (the big one)

Persisted via `@Shared`: only `sidebar` (sidebar.json) and the AppStorage toggles
(`sidebarNestWorktreesByBranch`, `sidebarGroupPinnedRows`, `sidebarGroupActiveRows`,
each default `true`). Everything else is in-memory. Key fields to reproduce:

- `repositories: IndexMap<RepositoryId, Repository>`, `repository_roots: Vec<PathBuf>`.
- `load_failures_by_id: Map<RepositoryId, String>`, `resolving_remote_repository_ids: HashSet`.
- `selection: Option<SidebarSelection>`, `sidebar_selected_worktree_ids: HashSet<WorktreeId>`.
- `is_open_panel_presented`, `is_initial_load_complete`, `is_refreshing_worktrees`.
- `pending_worktrees: Vec<PendingWorktree>`,
  `pending_creation_customizations: Map<RepositoryId, Map<String /*branch*/, Customization>>`.
- Removal: `removing_repository_ids: Map<RepositoryId, RepositoryRemovalRecord>`,
  `active_removal_batches: Map<BatchId(Uuid), ActiveRemovalBatch>`.
- Settings mirrors: `auto_delete_archived_worktrees_after_days: Option<AutoDeletePeriod>`,
  `merged_worktree_action: Option<MergedWorktreeAction>`, `move_notified_worktree_to_top: bool (default true)`.
- Selection history (in-memory only): `worktree_history_back_stack: Vec<WorktreeId>`,
  `worktree_history_forward_stack: Vec<WorktreeId>` (cap 50).
- Reveal: `next_pending_sidebar_reveal_id: i32`, `pending_sidebar_reveal: Option<{id,worktree_id}>`.
- GitHub: `github_integration_availability (unknown|checking|available|unavailable|disabled)`,
  PR refresh queues/snapshots (secondary; see Remote/PR spec).
- Caches: `sidebar_structure: SidebarStructure`, `selected_worktree_slice: Option<..>`,
  `toolbar_notification_groups_cache: Vec<..>`, `sidebar_items: IndexMap<WorktreeId, SidebarItemFeature.State>`,
  `sidebar_grouping: SidebarGrouping`.

### 2.13 Removal pipeline types (`Reducer/RepositoriesFeature+Removal.swift`)

- `DeleteDisposition = gitWorktreeDelete | gitRepositoryUnlink | folderUnlink | folderTrash`.
  `is_folder` = folderUnlink/folderTrash. `is_repository_level` = everything except
  gitWorktreeDelete.
- `RepositoryRemovalRecord { disposition: DeleteDisposition, batch_id: Uuid }`.
- `ActiveRemovalBatch { id, pending: HashSet<RepositoryId>, succeeded: Vec<RepositoryId>,
  selection_was_removed: bool, failure_messages_by_repository_id: Map<RepositoryId,String>,
  has_silent_failure: bool }`.
- `RemovalOutcome = success | failureSilent | failureWithMessage(String)`.
  (`failureSilent` = caller already set the alert; `failureWithMessage` = aggregator
  owns a consolidated alert.)
- `FolderIncompatibleAction = archive | unarchive`; `alertCopy` = `("<X> not available",
  "<X> only applies to git repositories.")`.

### 2.14 Settings enums consumed here

- `AutoDeletePeriod: i32` raw = `{oneDay=1, threeDays=3, sevenDays=7, fourteenDays=14,
  thirtyDays=30}` (+ DEBUG `immediately=0`). Cutoff math: `now - rawValue*secondsPerDay`.
- `MergedWorktreeAction: String` raw = `archive | delete`. `Option`, nil = no action.
- `OpenWorktreeAction` (workspace open targets — see Workspace client below).

---

## 3. Key Behaviors / Algorithms / Invariants

### 3.1 Boot + load pipeline

`task` → sets `should_restore_last_focused_worktree = (sidebar.focused_worktree_id != nil)`
then sends `loadPersistedRepositories`. (`sidebar` is already hydrated synchronously
from `sidebar.json` when state is constructed.)

`loadPersistedRepositories`:
1. `repositoryPersistence.loadRoots()` → list of path strings, normalize via
   `RepositoryPathNormalizer.normalize` (trim; empty→drop; leading `/` →
   standardized filesystem path; otherwise leave as remote authority verbatim;
   order-preserving dedupe).
2. `loadRepositoriesData(roots)` (parallel, off-main): for each root build a
   `WorktreesFetchResult`:
   - `rootDirectoryExists`? If not → `LoadFailure("Directory not found at <path>. It
     may have been moved or deleted.")`.
   - `isGitRepository(root)`? If git: `gitClient.worktrees(root)`; if it lists a
     **duplicate** working-dir path → `LoadFailure(duplicateWorktreePathMessage)`
     (corrupt repo, refuse). Else build a git `Repository`.
   - If not git but exists → synthesize a **folder Repository**: one synthetic
     worktree (`kind=folder`, id=`folderWorktreeID`, `working_dir == root`,
     `isAttached=false`).
   - Non-git **with** an error message (unreadable) → `LoadFailure`.
   - **Remote repos are NOT resolved here** — async after load.
3. Send `repositoriesLoaded(repositories, failures, roots, animated:false)`.

`reloadRepositories(animated)` / `refreshWorktrees`: same as load but first runs
`gitClient.reconcileSupacodeLocks(root)` per-root in parallel, then re-reads via
`loadRepositoriesData`. Does **not** clear `state.alert` (deliberate — preserves a
just-set terminal alert).

`repositoriesLoaded` handler:
1. Snapshot previous selection.
2. `mergePersistedRemoteRepositories(into:existingState:)` — merge persisted remote
   ids: keep local repos + placeholders for remotes; mark unresolved ones in
   `resolvingIDs`; reuse already-resolved remote from existing state.
3. `applyRepositories(...)` (§3.2). Set `repository_roots`, `is_initial_load_complete=true`,
   `resolving_remote_repository_ids`, `load_failures_by_id` (local only).
4. `dropStaleFailedRepositorySelection()`.
5. Emit `delegate(repositoriesChanged)` if roster changed; `delegate(selectedWorktreeChanged)`
   if selection changed (via `hasSelectionChanged`).
6. If `auto_delete_*` set → send `autoDeleteExpiredArchivedWorktrees`.
7. If any remote repos present → send `resolveRemoteRepositories`.

`openRepositories(urls)` (user adds repos): resolve each via `gitClient.repoRoot`;
on throw, if path is an existing readable **non-git** directory → accept as folder
root, else collect as `invalidRoots`. Merge + normalize + dedupe with existing
roots, `saveRoots`, reload, then `openRepositoriesFinished` (same shape as
`repositoriesLoaded` + an alert listing invalid roots).

### 3.2 `applyRepositories` + sidebar reconcile (the seed invariant)

`applyRepositories(repositories, roots, shouldPruneArchivedWorktreeIDs, animated)`:
1. Prune `pending_worktrees` against the new roster (§3.6 pass 1/2) and transfer
   any pending customizations onto newly-discovered worktrees' bucketed `Item`.
2. Prune removal trackers (`removing_repository_ids`, `active_removal_batches`)
   against live repo ids (symmetric cleanup so a concurrent reload can't dangle a
   batch).
3. Replace `repositories`, `pending_worktrees`, removal trackers.
4. `reconcileSidebarState(roots, pruneLivenessAgainstRoster: is_initial_load_complete)`
   — **always** runs (even on partial-failure loads). **Invariant: every live
   non-main worktree has exactly one bucket entry.** Algorithm:
   - Bail if `roots.isEmpty && repositories.isEmpty` (don't clobber curation).
   - `availableRepoIDs = localRepoIDs ∪ rootIDs`.
   - For each existing section whose repo is available: if repo not yet loaded
     (still loading), preserve section verbatim. Else: compute `mainID` (git only),
     prune `.pinned`/`.unpinned` buckets — drop main, and (only if
     `pruneLivenessAgainstRoster` AND not an unresolved-remote placeholder) drop
     ids not in the live worktree set; `.archived` is never pruned here.
   - **Seed pass**: every live non-main worktree not already in a curated bucket or
     archived → insert into `.unpinned` with a default `Item`.
   - `pruneCollapsedBranchPrefixes` (drop prefixes no longer covered by any live
     branch name; computed from `SidebarBranchNesting.ancestorPrefixes`).
   - Seed an empty `Section` for any live repo with no section yet.
   - `preserveOrphanSections`: for repos no longer available, keep `.archived` +
     `.pinned` buckets and `title`/`color` as **tombstones** appended after live
     repos (drops `.unpinned`, resets `collapsed`). Skip if nothing curated.
   - Equality-gate the write (don't re-encode `sidebar.json` if `sections` unchanged).
   - `pruneLivenessAgainstRoster=false` on the **first** load only — avoids the
     hydration race wiping migrated curation before worktrees are enumerated.
5. `syncSidebar` = `reconcileSidebarItems` + `rebuildSidebarGrouping` (§3.3).
6. If `shouldPruneArchivedWorktreeIDs` → drop archived `Item`s whose worktree id is
   gone.
7. Selection fixups: if not showing archived and selection invalid → clear. Restore
   `sidebar.focused_worktree_id` if `should_restore_last_focused_worktree` and no
   selection. If `should_select_first_after_reload` → select first available.

### 3.3 `syncSidebar` — reconcile rows + grouping (`RepositoriesFeature+Sidebar.swift`)

`reconcileSidebarItems`: rebuild `sidebar_items` from the canonical roster, carrying
forward per-row data (lifecycle, diff stats, PR, running scripts, surfaceIDs) for
surviving ids. Births/kills rows. Order per repo follows
`orderedWorktreesIncludingArchivedWithRunningDeleteScript` (main → pinned → unpinned
→ archived). Seeds `surface_ids` from the persisted terminal layout snapshot (only
until the row's first live projection arrives; gated on `!has_terminal_projection`).
Mirrors `custom_title`/`custom_tint` from the owning bucket's `Item`. Clears PR
query branch when the worktree was renamed. Clears stale running scripts on archived
rows (unless `deletingScript`). Carries forward in-flight rows whose worktree
dropped out mid-archive/delete (so completion handlers can drain them).

`rebuildSidebarGrouping`: per repo, `pinned = [main (if not archived)] + orderedPinned`,
`unpinned = [pending rows] + orderedUnpinned`, `archived = worktrees whose live
lifecycle == deletingScript`. Drives hotkey ordering.

### 3.4 `computeSidebarStructure` — the render plan (`SidebarStructure.swift`)

Pure derivation gated on `groupPinned` / `groupActive` toggles:
1. If `!is_initial_load_complete && repositories.isEmpty` → `[.placeholder]`.
2. **Highlight hoists**: if `groupPinned`, hoist pinned rows across all repos
   (ordered by `SidebarHighlightOrdering`: priority by classification, then
   case-insensitive branch-name tie-break; pinned keeps unclassified at the
   bottom). If `groupActive`, hoist rows that classify into Active (excluding
   archived, terminating, missing, and already-hoisted).
3. **Per-repo sections** (`buildRepositorySections`) in `orderedRepositoryIDs()`
   order: failed repo → `.failedRepository`; folder → `.folder` (unless hoisted);
   git → `.repository` with `SidebarItemGroup.computeSlots`.
4. `computeSlots`: split a repo's bucketed ids into `main / pinnedTail / pending /
   unpinnedTail`, filter against hoisted set, dedupe across slots (priority
   main>pinnedTail>pending>unpinnedTail). If `nestWorktreesByBranch` (toggle ∧ git),
   sort pinned/unpinned tails by case-insensitive branch name. Also surfaces
   `deletingScript` archived rows into `unpinnedTail` (render-only).
5. Hotkey ordering = pinnedHoisted ++ activeHoisted ++ per-repo-visible (minus
   hoisted), index = slot number (⌃1..⌃0).
6. `translateFilteredMove(offsets,destination,visibleIDs,fullIDs)` maps a
   drag against the **visible** (hoist-filtered) list back to **full-bucket**
   indices for the reorder action; returns `None` on inconsistency (drop the move).

### 3.5 `SidebarState` mutation primitives (O(1), full-coordinate)

All take repo + worktree (+ source bucket). Port verbatim:
`move(worktree, repo, from, to, position=0)` (clears `archivedAt` when `to !=
archived`; no-op if not in `from`); `insert(worktree, repo, bucket, item, position)`;
`mergeCustomization` (only fill nil fields — re-seed never clobbers); `setCustomization`
(incoming always wins); `archive(worktree, repo, from, at)` (carry source Item, set
`archivedAt`, append to `.archived`); `unarchive` = `move(.archived → .unpinned,
position:0)`; `remove(worktree, repo, from)`; `removeAnywhere(worktree, repo,
preferring:[..])` (purge from all 3 buckets, return carried Item in `preferring`
order — enforces "exactly one bucket" against corrupt double-bucket states);
`reorder(bucket, repo, to:[ids])` (reorder matching ids in place, keep non-listed
ids' relative tail). `insert` helper clamps `position` to count, append when nil/OOB.

Read helpers: `archivedWorktrees` (fan-out), `currentBucket(of:in:)` (O(3) scan).

### 3.6 Worktree creation flow

Entry points: `createRandomWorktree` (resolves `repositoryForWorktreeCreation`:
selected worktree's git repo, else the sole git repo, else error alert) →
`createRandomWorktreeInRepository`. Guards: must be git (`folder` → "Worktrees are
only supported for git repositories"); not being removed.

- If `settings.global.promptForWorktreeCreation == false`: skip prompt →
  `createWorktreeInRepository(nameSource:.random, baseRefSource:.repositorySetting,
  fetchOrigin: settings.fetchOriginBeforeWorktreeCreation)`.
- Else load **quick picks** async (host-aware git client): `automaticWorktreeBaseRef`
  (default `"HEAD"`), `remoteNames`, `defaultBranch` (local branch matching the
  auto ref). Present `WorktreeCreationPromptFeature.State` immediately;
  then load `branchInventory` in the background and fill `branchMenu`. Drop the
  default-branch quick pick if no local branch of that name exists; fall back the
  persisted base ref to Auto if it's gone.

`WorktreeCreationPromptFeature` (`Reducer/WorktreeCreationPromptFeature.swift`):
state holds `branch_name, selected_base_ref, fetch_origin, worktree_name_override,
worktree_path_override, show_advanced/appearance_options, title, color,
validation_message, is_validating`, plus derived previews
(`resolvedWorktreeLocationPreview` via `SupacodePaths.previewWorktreeDirectory`,
`baseRefMenuLabel`, `isSelectedBaseRefLocal`). `createButtonTapped` validates: branch
required, no spaces, name-leaf valid; emits `delegate.submit(repository_id, branch_name,
base_ref, fetch_origin (forced false if base ref local), placement, title, color)`.

`submit` → stash `(repo, branch) → Customization` in `pending_creation_customizations`
(or drop if empty) → `startPromptedWorktreeCreation` → sync duplicate check (branch
name vs existing worktree names, case-insensitive) → async dup check against
`localBranchNames` → `promptedWorktreeCreationChecked` → `createWorktreeInRepository
(nameSource:.explicit, baseRefSource:.explicit)`.

`createWorktreeInRepository` (`worktreeCreateInRepoReducer`): guards (repo exists,
git, not removing). **Remote** → `remoteCreateWorktree` (ssh `git worktree add` then
reload). **Local**:
1. Mint `pendingID = WorktreeID("pending:<uuid>")`. Resolve worktree base dir
   (`SupacodePaths.worktreeBaseDirectory(root, globalDefaultPath, repoOverridePath)`),
   base ref, copy-ignored/untracked flags (repo override ?? global).
2. Append a `PendingWorktree` (progress: loadingLocalBranches), attach stashed
   customization (and drop the dict entry), `syncSidebar`,
   `setSingleWorktreeSelection(pendingID)`.
3. Async effect: stream stages, sending `pendingWorktreeProgressUpdated`:
   - Resolve name: `.random` → `WorktreeNameGenerator.nextName(excluding: existing∪branches)`
     (adjective-animal; fail "No available worktree names" if exhausted); `.explicit`
     → validate (non-empty, no spaces, `isValidBranchName`, not already existing).
   - Validate placement-name leaf. Resolve `worktreeDirectoryURL` from overrides.
   - `isBareRepository`? → force copy flags false. Resolve base ref: setting/explicit
     else `automaticWorktreeBaseRef`.
   - If `fetch_origin` and base ref matches a known remote prefix → `fetchRemote`
     (failures are non-fatal, appended to progress).
   - Count ignored/untracked files to copy. Build `command_text`. Then
     `createWorktreeStream(name, root, baseDir, copyIgnored, copyUntracked, baseRef,
     dirOverride)`: pump `.outputLine` (throttled) and on `.finished(worktree)` →
     `createRandomWorktreeSucceeded(worktree, repoID, pendingID)`.
   - Errors → `createRandomWorktreeFailed(title, message, pendingID, previousSelection,
     repoID, name, baseDirectory)`.

`createRandomWorktreeSucceeded`: capture pending customization, remove pending row,
if pending was selected → `setSingleWorktreeSelection(worktree.id, recordHistory:false)`
(continuation, not a new nav), `insertWorktree`, merge customization into the bucketed
Item, emit `delegate.worktreeCreated`, run setup script, etc.

### 3.7 Archive / unarchive

`requestArchiveWorktree(worktreeID, repoID)`: reject if repo removing, folder →
`folderIncompatibleAlert(.archive)`, main worktree no-op, busy lifecycle no-op,
already archived no-op. If merged (`pullRequest.state == "MERGED"`) → skip
confirmation. Else build a confirm `AlertState`. `requestArchiveWorktrees(targets)`:
dedupe, filter (not main/busy/archived), 0 → no-op, 1 → single path, else confirm
bulk.

`archiveWorktreeConfirmed` → if a non-empty `archiveScript` and worktree not missing
→ set lifecycle `archiving` + `delegate.runBlockingScript(kind:.archive)`; on
`archiveScriptCompleted(exit 0)` → `archiveWorktreeApply`; nonzero → failure alert.
Else apply directly.

`archiveWorktreeApply`: compute `nextSelection` (if selected) via
`nextWorktreeID(afterRemoving:)`, then `sidebar.archive(worktree, repo, from:
currentBucket ?? .unpinned, at: now)`, fix selection, `syncSidebar`, emit
`repositoriesChanged` (+ `selectedWorktreeChanged` if changed).

`unarchiveWorktree`: guard currently archived, `sidebar.unarchive`, `syncSidebar`,
emit `repositoriesChanged`.

### 3.8 Delete worktree + remove repository/folder (the batch aggregator)

`requestDeleteSidebarItems(targets)`: classify by kind (must be homogeneous — reject
mixed). Main git worktree → reject with "Deleting the main worktree is not allowed."
**Folder targets** → confirm with two destructive choices: "Remove from Supacode"
(`folderUnlink`) vs "Delete from disk" (`folderTrash`). **Git worktree targets** →
confirm "Delete worktree(s)?" (message depends on `deleteBranchOnDeleteWorktree` and
whether all are orphans/missing).

`confirmDeleteSidebarItems(targets, disposition)`: validate disposition matches
kind. For folders: mint a `BatchID`, seed `removing_repository_ids[repo] =
RepositoryRemovalRecord(disposition, batchID)` for each folder repo, seed
`active_removal_batches[batchID] = {pending: folderRepoIDs}`, `syncSidebar`. Then
fan out `deleteSidebarItemConfirmed` per target.

`deleteSidebarItemConfirmed`: lifecycle re-entry guard. Resolve `deleteScript`. If
empty/missing: folder → `folderRemovalEffect` (trash if `folderTrash`); git →
`deleteWorktreeApply`. Else lifecycle `deletingScript` + `runBlockingScript(kind:.delete)`.

`deleteScriptCompleted`: route by **recorded intent** (not live re-classification —
a mid-script `git init` mustn't flip the path). Exit 0: folder → trash/unlink (or
"Folder is now a git repository" abort if it became git); git → `deleteWorktreeApply`.
Cancel(nil)/nonzero → failure alert + `signalFolderRemovalFailure` to drain the batch.

`deleteWorktreeApply`: lifecycle `deleting`, `gitClient(for:worktree).removeWorktree
(worktree, deleteBranchOnDeleteWorktree)`; success → `worktreeDeleted`; throw →
`deleteWorktreeFailed`. `worktreeDeleted`: remove pending, `sidebar.removeAnywhere`,
`removeWorktree`, fix selection (`nextSelection ?? firstAvailable`), `syncSidebar`,
emit `repositoriesChanged` (+ `selectedWorktreeChanged`), then **`reloadRepositories`**
(roster reconcile).

Repository-level removal: `requestDeleteRepository` — remote → `removeRemoteRepository`
(drop persisted id + section, reload); local → confirm. `confirmDeleteRepository` →
**git repo unlink runs no script, never touches disk**: seed batch (size 1, disposition
`gitRepositoryUnlink`), `syncSidebar`, immediately send `repositoryRemovalCompleted(success)`.
`requestRemoveFailedRepository`/`removeFailedRepository` — drops a failed root from
`repository_roots` + section + config, saves, reloads.

`repositoryRemovalCompleted(repoID, outcome, selectionWasRemoved)` — the **aggregator**:
look up record + batch; remove repo from `batch.pending`; OR-in `selection_was_removed`.
`success` → append to `succeeded`; `failureSilent` → clear record, clear folder row
lifecycle, set `has_silent_failure`; `failureWithMessage` → clear record, record
message. When `pending` empty: if any `failureWithMessage` and `has_silent_failure` →
log only (don't clobber caller's alert); else build `consolidatedTrashFailureAlert`
(resolve names NOW before pruning). If `succeeded` non-empty → send
`repositoriesRemoved(succeeded, selectionWasRemoved)`.

`repositoriesRemoved(ids, selectionWasRemoved)` — bulk terminal: clear records, reset
row lifecycles, if `selectionWasRemoved` → clear selection + `should_select_first_after_reload`,
drop sidebar sections for removed repos, compute remaining roster/roots/failures, emit
`selectedWorktreeChanged`, send `repositoriesLoaded(remaining...)`, and persist
(`saveRoots` + `pruneRepositoryConfigs`, cancellable).

`folderRemovalEffect(repoID, selectionWasRemoved, diskDeletionURL?)`: if no disk URL →
report success immediately; else `FileManager.trashItem` (→ Rust: move to XDG Trash),
success or `failureWithMessage(localizedError)`.

### 3.9 Pin / unpin / reorder

`pinWorktree`: git-main no-op (folders ARE pinnable — geometry main but not skipped),
archived no-op; `removeAnywhere(preferring:[unpinned,pinned,archived])`, clear
`archivedAt`, `insert(.pinned, position:0)`, `syncSidebar`. `unpinWorktree`: mirror,
`preferring:[pinned,unpinned,archived]`, `insert(.unpinned, position:0)`.

`repositoriesMoved(offsets,dest)`: reorder `orderedRepositoryIDs()`, rebuild
`sidebar.sections` in the new order (append untouched/loading sections after).
`pinnedWorktreesMoved`/`unpinnedWorktreesMoved(repoID,offsets,dest)`: apply
`move(fromOffsets:toOffset:)` to the ordered bucket id list (no-op if ≤1 item),
`sidebar.reorder(bucket, repo, to:)`, `syncSidebar`.

### 3.10 Selection + history

`selectionChanged(selections, focusTerminal)` (`reduceSelectionChangedEffect`):
archived selection is exclusive → `.archivedWorktrees` + clear multi + emit
`selectedWorktreeChanged(nil)`. Failed-repo selection is exclusive likewise. Else
intersect requested ids with live roster ∪ pending; empty → clear; choose
`nextSelectedWorktreeID` (keep current if still selected, else first in order);
`recordWorktreeHistoryTransition`; if `focusTerminal` and changed → focus terminal;
emit `selectedWorktreeChanged` if `hasSelectionChanged` (compares id +
workingDirectory + repositoryRootURL).

`setSingleWorktreeSelection(id, recordHistory=true)`: set `selection` + reset
multi-select to `{id}`; record history transition.
`recordWorktreeHistoryTransition(from,to)`: only when both non-nil and differ; push
`from` onto back stack, clear forward stack, cap back at 50.
`navigateWorktreeHistoryEffect(direction)`: pop until a still-valid, non-current id;
push current onto the opposite stack; select without recording; focus terminal.
`worktreeID(byOffset:)` drives ⌃1..⌃0 / arrow nav off `sidebarStructure.hotkeySlots`
(with hidden-selection nearest-visible-neighbor fallback for collapsed groups).

### 3.11 Auto-delete expired archived worktrees

`autoDeleteExpiredArchivedWorktrees`: `cutoff = now - period.rawValue*86400`. Purge
stray folder-synthetic archived entries (report issue + remove). For each
`archivedWorktrees` with `archivedAt <= cutoff`, idle lifecycle, found, not main →
`deleteSidebarItemConfirmed`.

### 3.12 Post-reduce cache recompute

Every action declares `cacheInvalidations: {sidebarStructure, selectedWorktreeSlice,
toolbarNotificationGroups}` (exhaustive match — a missing case is a compile error).
A trailing reducer applies `applyCacheRecomputes` with an Equatable diff so a no-op
rebuild doesn't invalidate the UI. Port as: after each command mutation, recompute
the relevant cached projection and only push a new snapshot to Leptos when it
actually changed.

### 3.13 Reducer composition order (matters)

Main `Reduce` → presentation `ifLet`s (prompt / repo customization / rename branch)
→ `forEach(sidebarItems)` → worktree-customization + remote-connection-form
reducers (child-first) → `worktreeArchiveReducer` → `worktreeRemovalReducer` →
`worktreeCreateInRepoReducer` → `worktreeNotificationReducer` → `githubIntegrationReducer`
→ post-reduce cache hook. Child reducers run **before** the parent handles
`.delegate`/`.dismiss` (so a child sees its own action before the parent nils its
state). Preserve this ordering when porting to command handlers.

---

## 4. External Interactions

### 4.1 Files (exact paths)

- `~/.supacode/` — base dir (`SupacodePaths.baseDirectory`, `homeDir/.supacode`).
- `~/.supacode/sidebar.json` — the persisted `SidebarState`; pretty-printed,
  sorted-keys JSON; atomic write. On decode failure: log, rename aside to
  `sidebar.json.corrupt-<ISO8601-with-colons→dashes>`, fall back to empty default.
  (`SidebarPersistenceKey.swift`.)
- `~/.supacode/settings.json` — owns `repositoryRoots`, `remoteRepositoryRoots`,
  `pinnedWorktreeIDs` (legacy), and per-repo `repositories` config dict. The roots
  arrays are read/written via `repositoryPersistence`.
- `~/.supacode/layouts.json` — terminal layout snapshots; read-only here to seed
  `surfaceIDs` onto rows (`@SharedReader(.layouts)`).
- `~/.supacode/repos/<name>` — default worktree base directory
  (`SupacodePaths.repositoryDirectory`; name sanitization for `.bare`/`.git`/empty).
- `<repoRoot>/supacode.json` — per-repo settings (archive/delete scripts, base ref,
  copy flags, worktree base dir override), via `@Shared(.repositorySettings)`.
- Folder trash on delete-from-disk: `FileManager.trashItem` → on Linux use the
  XDG Trash spec (`~/.local/share/Trash`).

### 4.2 Git (via `GitClientDependency`, `Clients/Repositories/GitClientDependency.swift`)

A trait with a **live** impl shelling out to git/`wt`, and an **ssh** flavor
(`GitClientDependency.ssh(host:)`) that runs every git/`wt` over SSH on the host
(but `isGitRepository`/`rootDirectoryExists` stay local probes). Closures to port
as trait methods:

`repoRoot, isGitRepository, rootDirectoryExists, worktrees, reconcileSupacodeLocks,
localBranchNames, renameBranch, isValidBranchName, branchInventory, defaultRemoteBranchRef,
automaticWorktreeBaseRef, ignoredFileCount, untrackedFileCount, createWorktree,
createWorktreeStream (AsyncStream of outputLine/finished), removeWorktree(worktree,
deleteBranch)->URL, isBareRepository, branchName (symbolic HEAD), lineChanges->(added,
removed), remoteNames, fetchRemote(remote, root), remoteInfo->Option<GithubRemoteInfo>`.

The actual subprocesses are `git worktree list/add/remove`, `git for-each-ref`,
`git branch`, `git fetch`, `git symbolic-ref`, etc. — implement with `git2` where
possible, `std::process::Command` for `git worktree`/`fetch` and the `wt` helper.

### 4.3 Workspace open (`Clients/Workspace/WorkspaceClient.swift`) — macOS-specific

`open(action, worktree, onError)` resolves an `OpenWorktreeAction` to a target URL
(working dir, literal URL, or recursive regex `search` with exclude + maxDepth) and
launches it via `NSWorkspace`/`Process` by bundle id. **This is entirely macOS
(`AppKit`, `NSWorkspace`, bundle identifiers) and must be redesigned for Linux** —
see Risks.

### 4.4 Persistence client (`Clients/Repositories/RepositoryPersistenceClient.swift`)

`loadRoots() -> [String]`, `saveRoots([String])`, `pruneRepositoryConfigs([String])`
(drop per-repo `repositories` dict entries for removed repos). Trait + live impl.

### 4.5 Other deps

`AnalyticsClient.capture(event, props)` (PostHog — events: `repository_added`,
`repository_removed{kind}`, `worktree_created/deleted/pinned/unpinned`), `GithubCLIClient`,
`GithubIntegrationClient`, `ShellClient`, `date.now`, `uuid`. Env vars exported into
worktree scripts: `SUPACODE_WORKTREE_PATH`, `SUPACODE_ROOT_PATH`.

---

## 5. Recommended Rust Mapping

**Crate / module layout**
- `supacode-domain` — `Repository`, `Worktree`, `RepositoryId`/`WorktreeId`,
  `RepositoryLocation`/`WorktreeLocation`, `RepositoryKind`, `RemoteHost`,
  `RepositoryColor`, `PendingWorktree`, `WorktreeCreationProgress`,
  `WorktreePlacementOverride`. Pure, no I/O.
- `supacode-sidebar` — `SidebarState` (+ `Section`/`Bucket`/`Item`/`BucketId`) with
  the mutation primitives (§3.5), `SidebarStructure` + `compute_sidebar_structure`,
  `SidebarActiveClassification`, `SidebarItemGroup`, `SidebarHighlightOrdering`. Pure.
- `supacode-repositories` — the orchestration "reducer": a `RepositoriesState`
  struct + command handlers returning effect descriptors; `reconcile_sidebar_state`,
  `apply_repositories`, `sync_sidebar`, selection/history, removal aggregator.
- `supacode-paths` — port `SupacodePaths` (use `dirs`/`directories` crate for home;
  XDG-aware for Linux config dir if you choose to relocate `~/.supacode`).

**Traits (DI, live impl + test impl)**
- `trait GitClient` (async; methods §4.2) with `LiveGitClient` and `SshGitClient`.
- `trait RepositoryPersistence { load_roots, save_roots, prune_repository_configs }`.
- `trait Workspace { open(action, worktree) }` (Linux impl: `xdg-open` / per-app).
- `trait Clock` (`now`), `trait Ids` (`uuid`), `trait Analytics`.

**Persistence**
- `SidebarStore`: load/save `~/.supacode/sidebar.json` with `serde_json` (pretty,
  and **sorted keys** — use a `BTreeMap`-backed encode or `serde_json::to_string_pretty`
  with sorted maps; note `IndexMap` order is the data, so emit `sections`/`items`
  in insertion order but Swift's `.sortedKeys` sorts **object keys** — verify which
  ordering Swift actually emits for an `OrderedDictionary` keyed by string: it
  encodes as a JSON object, and `.sortedKeys` sorts those keys alphabetically, so
  **on-disk key order is alphabetical, not insertion order** — insertion order is
  reconstructed from the data, not the file. IMPORTANT: do not rely on file key
  order; rebuild ordering from a separate source if needed, OR encode `sections`/
  `items` as JSON arrays of `{id, ...}` only if you also bump `schemaVersion` and
  write a migrator). Atomic write + corrupt-file rename.

**Tauri surface**
- Commands: `repos_load`, `repos_open(paths)`, `repos_refresh`, `worktree_create
  (repo, name_source, base_ref_source, fetch_origin, placement)`, `worktree_archive`,
  `worktree_unarchive`, `worktree_delete(targets, disposition)`, `repo_remove`,
  `worktree_pin/unpin`, `sidebar_reorder_*`, `selection_set`, `selection_history_back/
  forward`, `sidebar_reveal`.
- Events: `repositories-changed`, `selected-worktree-changed`, `sidebar-structure`
  (push the recomputed `SidebarStructure` snapshot), `worktree-creation-progress`,
  `status-toast`, `alert`. Map the Swift `Delegate` cases to these events.

**Suggested names**: `RepositoriesState`, `SidebarState`, `reconcile_sidebar_state`,
`apply_repositories`, `sync_sidebar`, `reconcile_sidebar_items`, `rebuild_sidebar_grouping`,
`compute_sidebar_structure`, `RemovalBatch`, `RemovalOutcome`, `next_worktree_id_after_removing`.

**Crates**: `serde`/`serde_json`, `indexmap` (ordered maps), `uuid`, `git2` +
`tokio::process`, `dirs`/`directories`, `trash` (XDG trash), `thiserror`,
`async-trait`, `tokio`.

---

## 6. Risks / Linux-vs-macOS / Redesign

- **`sidebar.json` JSON key ordering.** Swift encodes `OrderedDictionary` as a JSON
  **object** and uses `.sortedKeys`, so the file's object-key order is alphabetical;
  the meaningful insertion order (repo order, row order within a bucket) is **lost
  on disk** and is reconstructed in memory from... actually it is NOT — re-read:
  `OrderedDictionary` decodes object keys in file order, and `.sortedKeys` writes
  them alphabetically. This means the **persisted repo/row order is alphabetical by
  id**, and visible ordering is then re-derived by `orderedRepositoryIDs()` /
  `orderedUnpinnedWorktreeIDs()` which fall back to roster order. **Verify this
  against a real `sidebar.json` before committing** — if Supacode actually relies on
  object insertion order surviving, you must encode sections/items as JSON arrays
  (and bump `schemaVersion`). This is the single highest-risk compatibility item.
- **Date encoding.** Swift `Date` defaults to Apple-reference-epoch seconds (Double,
  not Unix, not ISO8601) for `archivedAt`. A naive `chrono` serialize will diverge.
  Either reproduce the Apple epoch offset (978307200s) or migrate the field with a
  schema bump.
- **Workspace open is fully macOS** (`NSWorkspace`, bundle identifiers, `.app`
  bundles, Finder reveal). The whole `OpenWorktreeAction`/`OpenBehavior`/`OpenTarget`
  model needs a Linux redesign (e.g. `xdg-open`, configured editor command,
  file-manager reveal). Treat as a separate port.
- **libghostty terminal → PTY/xterm.js.** `surfaceIDs`, `WorktreeRowProjection`,
  `terminalProjectionChanged`, agent presence, and the "running scripts" dots assume
  the Ghostty surface model. Re-derive these from the PTY-session model: a row's
  `surface_ids` become PTY session ids; `isProgressBusy` from PTY progress signals;
  layout-seeding reads the PTY layout file instead of `layouts.json`.
- **AppKit animations** (`withAnimation`, `.snappy`) are macOS-only — drop; do
  reorder/archive transitions with CSS/Leptos.
- **SSH remote repositories** rely on a warm ControlMaster multiplex and a
  background-probe ssh profile. On Linux replicate with `ssh -o ControlMaster` or
  `russh`; the timeout/bounded-probe behavior matters so an unreachable host can't
  hang the sidebar.
- **TCA effect cancellation** (`CancelID.load`, `worktreePromptLoad`,
  `resolveRemoteRepositories`, `persistRoots`, per-worktree delayed PR refresh) maps
  to `tokio` task handles / `CancellationToken`s keyed identically; the
  `cancelInFlight: true` semantics (newest wins) must be preserved or you'll get
  racing reloads.
- **`reportIssue` invariant breaches** (orphaned batch, folder missing seeded
  record, kind mismatch, stray folder archive) are debug-fatal in Swift tests. Port
  as `debug_assert!` + warn-log so the same invariant violations surface.
- **Folder-synthetic worktree id == repo id string.** Several code paths round-trip
  between `RepositoryId` and `WorktreeId` via the raw string (e.g. `signalFolderRemovalFailure`,
  orphan cleanup). Keep the newtypes string-convertible but be careful not to lose
  this equivalence.
- **`createWorktreeStream` is an async stream** with throttled progress; the Tauri
  event bridge must stream `worktree-creation-progress` incrementally, not just a
  final result, or the pending-row UX regresses.
- **Standardized-path equality** (`standardizedFileURL`) underpins id derivation,
  `isMainWorktree` (working dir == repo root), and dedupe. Use canonicalized
  absolute paths consistently in Rust (`fs::canonicalize` may resolve symlinks
  differently than Swift's `standardizedFileURL`, which does NOT resolve symlinks —
  prefer a lexical normalization, not `canonicalize`, to match Swift).
