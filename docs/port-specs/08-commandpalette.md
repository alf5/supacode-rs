# Porting Spec 08 — Command Palette

Source (Swift):
- `supacode/Features/CommandPalette/CommandPaletteItem.swift`
- `supacode/Features/CommandPalette/Reducer/CommandPaletteFeature.swift`
- `supacode/Features/CommandPalette/Views/CommandPaletteOverlayView.swift`

Closely related types pulled in by the catalog (documented here only as far as the palette needs them):
- `SupacodeSettingsShared/Models/ScriptDefinition.swift`, `ScriptKind.swift`
- `supacode/Infrastructure/Ghostty/GhosttyCommand.swift`
- `SupacodeSettingsShared/App/AppShortcuts.swift` (`AppShortcut`, `AppShortcutID`, `AppShortcuts`)
- `supacode/Clients/Github/PullRequestMergeReadiness.swift`, `GithubPullRequestStatusCheck.swift` (`PullRequestCheckBreakdown`)
- `supacode/Features/App/Reducer/AppFeature.swift` and `supacode/App/ContentView.swift` (integration / item assembly site)

---

## 1. Purpose & responsibilities

The Command Palette is a Spotlight/VS-Code-style modal overlay (toggled with ⌘P) that lets the user search and invoke actions: global app commands, the current PR's GitHub actions, repo scripts, terminal ("ghostty") commands, and switching to any worktree. It is responsible for (a) **building the catalog** of available `CommandPaletteItem`s from current app state, (b) **fuzzy-searching and ranking** those items against the typed query (with a recency boost), (c) **dispatching** the chosen item as a `Delegate` action consumed by the parent feature, and (d) **persisting per-item recency** so frequently/recently used commands float up. The palette holds no business logic for the actions themselves — it only emits delegate actions; the parent (`AppFeature`) performs the work.

---

## 2. Data types

### 2.1 `CommandPaletteItem`

`Identifiable, Equatable` value object describing one row.

| Swift field | Type | Rust type | Notes |
|---|---|---|---|
| `id` | `String` | `String` | Stable identity used as the recency-map key. Format is structured (see §2.3). |
| `title` | `String` | `String` | Primary label, fuzzy-matched. |
| `subtitle` | `String?` | `Option<String>` | Secondary label, also fuzzy-matched (descriptions). |
| `kind` | `Kind` | `CommandKind` enum | Drives icon/badge/delegate. |
| `priorityTier` | `Int` | `i32` | Lower = higher priority. Default `100`. |

Constant: `static let defaultPriorityTier = 100`.

This type is **not persisted** — it is rebuilt from live state on every render. Only `id` participates in persistence (it keys the recency map). `Equatable` is derived; it matters because the view diffs `items`/`recencyByItemID` to recompute the filtered list.

Derived/computed members on `CommandPaletteItem` (port as methods):
- `isGlobal: bool` — true for: all root globals (checkForUpdates, openRepository, addRemoteRepository, openSettings, newWorktree, viewArchivedWorktrees, refreshWorktrees), every PR action, renameBranch, runScript, stopScript, debugTestToast(DEBUG). **False** for `ghosttyCommand`, `worktreeSelect`, `removeWorktree`, `archiveWorktree`.
- `isRootAction: bool` — true **only** for the seven root globals listed above. False for everything else (PR actions, renameBranch, scripts, worktreeSelect, ghosttyCommand, removeWorktree, archiveWorktree, debugTestToast).
- `appShortcut: Option<AppShortcut>` — maps certain kinds to a registered shortcut (used only for display): checkForUpdates→`checkForUpdates`, openRepository→`openRepository`, openSettings→`openSettings`, newWorktree→`newWorktree`, viewArchivedWorktrees→`archivedWorktrees`, refreshWorktrees→`refreshWorktrees`, openPullRequest→`openPullRequest`, `runScript` → `runScript` **only when** the script's `kind == .run` else `nil`. All others → `nil`.
- `appShortcutLabel`/`appShortcutSymbols` — derived from `effectiveAppShortcut`, which resolves the shortcut against `settingsFile.global.shortcutOverrides` (a user override map; may disable a shortcut → returns `nil`). On Linux this is purely a display string; see §6.

### 2.2 `CommandPaletteItem.Kind` (the command catalog)

`Equatable` enum. Each variant carries its routing payload. Port as a Rust enum `CommandKind` (associated data shown). `Worktree.ID` and `Repository.ID` are UUID-backed string IDs in this app; treat as `String`/`Uuid` consistently with the worktree/repository specs.

| Variant | Associated data | Purpose |
|---|---|---|
| `checkForUpdates` | — | App auto-update check |
| `openRepository` | — | Open repo/folder picker |
| `addRemoteRepository` | — | Add remote repo |
| `worktreeSelect` | `Worktree.ID` | Switch selection to worktree |
| `openSettings` | — | Open settings window |
| `newWorktree` | — | Create worktree |
| `removeWorktree` | `(Worktree.ID, Repository.ID)` | (badge "Remove"); not currently emitted by catalog builder but routed |
| `archiveWorktree` | `(Worktree.ID, Repository.ID)` | (badge "Archive"); routed |
| `renameBranch` | `(Worktree.ID, Repository.ID)` | Rename local branch (badge "Rename") |
| `viewArchivedWorktrees` | — | Show archived |
| `refreshWorktrees` | — | Refresh |
| `ghosttyCommand` | `String` (action) | Run a terminal/ghostty command by action string |
| `openPullRequest` | `Worktree.ID` | Open PR on GitHub |
| `markPullRequestReady` | `Worktree.ID` | Mark draft PR ready |
| `mergePullRequest` | `Worktree.ID` | Merge PR |
| `closePullRequest` | `Worktree.ID` | Close PR |
| `copyFailingJobURL` | `Worktree.ID` | Copy failing CI job URL |
| `copyCiFailureLogs` | `Worktree.ID` | Copy CI logs |
| `rerunFailedJobs` | `Worktree.ID` | Re-run failed CI |
| `openFailingCheckDetails` | `Worktree.ID` | Open failing check details |
| `runScript` | `ScriptDefinition` | Run/configure a script (badge "Script") |
| `stopScript` | `(UUID, name: String)` | Stop a running script (badge "Script") |
| `debugTestToast` *(DEBUG only)* | `RepositoriesFeature.StatusToast` | Dev-only toast simulation |

**Per-kind view metadata** (port to small match functions; needed for parity with the Leptos rows):

- **leadingIcon** (SF Symbol names → map to your icon set): checkForUpdates `arrow.down.circle`, openRepository `folder`, addRemoteRepository `wifi`, openSettings `gearshape`, newWorktree `plus`, viewArchivedWorktrees `archivebox`, refreshWorktrees `arrow.clockwise`, ghosttyCommand `terminal`, openPullRequest `arrow.up.right.square`, markPullRequestReady `checkmark.seal`, mergePullRequest `arrow.merge`, closePullRequest `xmark.circle`, copyFailingJobURL `link`, copyCiFailureLogs `doc.on.doc`, rerunFailedJobs `arrow.counterclockwise`, openFailingCheckDetails `exclamationmark.triangle`, worktreeSelect `nil`, removeWorktree `trash`, archiveWorktree `archivebox`, renameBranch `pencil`, runScript → `definition.resolvedSystemImage` (see ScriptKind defaults §2.6), stopScript `stop.fill`, debugTestToast `ladybug`.
- **badge** (small capsule text): removeWorktree "Remove", archiveWorktree "Archive", renameBranch "Rename", runScript "Script", stopScript "Script", debugTestToast "Debug"; everything else `nil`.
- **emphasis** (bold/primary styling): true for all globals, all PR actions, renameBranch, runScript, stopScript, debugTestToast; false for worktreeSelect, removeWorktree, archiveWorktree.
- **helpText** (tooltip): per-kind strings, several interpolate the title, e.g. worktreeSelect → `"Switch to {title}"`, removeWorktree → `"Remove {title}"`, archiveWorktree → `"Archive {title}"`, runScript → `"Run {definition.name}"`, stopScript → `"Stop {name}"`; static strings for the rest (see Swift `helpText` for exact wording). Suffix ` ({shortcutLabel})` when an app shortcut or a 1..5 quick-pick (⌘1–⌘5) applies.

### 2.3 `CommandPaletteItemID` — ID string contract (file/compat-relevant)

IDs are **the persisted recency keys**, so their exact string format is a compatibility contract with the recency file. Reproduce verbatim. Defined in private enum `CommandPaletteItemID`:

```
ghostty prefix             = "ghostty."
global.check-for-updates
global.open-settings
global.open-repository
global.add-remote-repository
global.new-worktree
global.refresh-worktrees
global.view-archived-worktrees

worktreeSelect(wt)         = "worktree.{wt}.select"
renameBranch(wt)           = "worktree.{wt}.rename-branch"
ghosttyCommand(cmd)        = "ghostty.{cmd.action}|{cmd.title}"   // note the literal '|' separator

pr.{repoID}.open
pr.{repoID}.ready
pr.{repoID}.copy-failing-job-url
pr.{repoID}.copy-ci-logs
pr.{repoID}.rerun-failed-jobs
pr.{repoID}.open-failing-check
pr.{repoID}.merge
pr.{repoID}.close

script.{scriptUUID}.run
script.{scriptUUID}.stop

debug.toast.inProgress  / debug.toast.success   (DEBUG only)
```

Note: PR item IDs are keyed by **repository ID**, not worktree ID, while the routed `Kind` payload carries the **worktree ID**. `globalIDs` and `pullRequestIDs(repositoryID:)` enumerate the stable IDs for recency pruning (§3.6).

### 2.4 `CommandPaletteFeature.State`

| Field | Type | Default | Notes |
|---|---|---|---|
| `isPresented` | `Bool` | `false` | Overlay visible. |
| `query` | `String` | `""` | Raw search text. |
| `selectedIndex` | `Int?` | `nil` | Index into the **filtered** list; `nil` = no explicit selection. |
| `recencyByItemID` | `[String: TimeInterval]` | `[:]` | In-memory copy of the persisted recency map; values are Unix epoch seconds (`Double`). |

Port as a Rust struct mirrored into a Leptos store/signals (`is_presented`, `query`, `selected_index: Option<usize>`, `recency_by_item_id: HashMap<String, f64>`).

### 2.5 Actions / Delegate

`Action` (port to Tauri commands or internal store reducers):
- `binding` (query two-way binding) — n/a in Rust; query is a signal.
- `setPresented(Bool)`, `togglePresented`
- `activateItem(CommandPaletteItem)`
- `updateSelection(itemsCount: Int)`, `resetSelection(itemsCount: Int)`, `moveSelection(SelectionMove, itemsCount: Int)` where `SelectionMove ∈ {upSelection, downSelection}`
- `pruneRecency([String])`
- `delegate(Delegate)`

`Delegate` (the outbound action set the parent consumes — port to a Rust enum `CommandPaletteOutcome` or emit a Tauri event/command per case). One delegate per kind, 1:1 mapping (see §3.5): `selectWorktree(Worktree.ID)`, `checkForUpdates`, `openSettings`, `newWorktree`, `openRepository`, `addRemoteRepository`, `removeWorktree(wt, repo)`, `archiveWorktree(wt, repo)`, `renameBranch(wt, repo)`, `viewArchivedWorktrees`, `refreshWorktrees`, `ghosttyCommand(String)`, `openPullRequest(wt)`, `markPullRequestReady(wt)`, `mergePullRequest(wt)`, `closePullRequest(wt)`, `copyFailingJobURL(wt)`, `copyCiFailureLogs(wt)`, `rerunFailedJobs(wt)`, `openFailingCheckDetails(wt)`, `runScript(ScriptDefinition)`, `stopScript(UUID, name: String)`, `debugTestToast(StatusToast)` (DEBUG).

### 2.6 Supporting types needed by the catalog builder

**`GhosttyCommand`** (`Equatable, Sendable`): fields `title: String`, `description: String`, `action: String`, `actionKey: String`. On macOS these are read from libghostty's command table. **Linux port:** replace with the static list of terminal/pane commands your PTY+xterm.js layer supports (e.g. split pane, new tab, clear, copy, paste, search). Provide a `fn command_palette_entries() -> Vec<TerminalCommand>` returning `{title, description, action}`. The `action` string is what gets dispatched back via the `ghosttyCommand` delegate.

**`ScriptDefinition`** (`Codable`, persisted in repo/global settings — see settings spec; reproduced here because the catalog reads it):
| Field | Type | JSON key | Notes |
|---|---|---|---|
| `id` | `UUID` | `id` | required |
| `kind` | `ScriptKind` | `kind` | required; rawValue string enum |
| `name` | `String` | `name` | required |
| `command` | `String` | `command` | required (may be empty) |
| `systemImage` | `String?` | `systemImage` | optional; decoded with `try?` (malformed → dropped) |
| `tintColor` | `RepositoryColor?` | `tintColor` | optional; decoded with `try?` |

Computed: `displayName = kind == .custom ? name : kind.defaultName`; `resolvedSystemImage = kind == .custom ? (systemImage ?? kind.defaultSystemImage) : kind.defaultSystemImage`.

**`ScriptKind`** = `enum { run, test, deploy, lint, format, custom }` (rawValue = lowercase case name). `defaultName`: Run/Test/Deploy/Lint/Format/Custom. `defaultSystemImage`: run `play`, test `play.diamond`, deploy `arrowshape.turn.up.forward`, lint `exclamationmark.triangle`, format `circle.dotted.circle`, custom `text.alignleft`.

**`AppShortcut` / `AppShortcuts`**: display-only here. Each shortcut has a `key` + `modifiers`. The seven referenced by the palette: `checkForUpdates` ⌘U, `openRepository` ⇧⌘O, `openSettings` ⌘,, `newWorktree` ⌘N, `archivedWorktrees` ⌃⌘A, `refreshWorktrees` ⇧⌘R, `openPullRequest` ⌃⌘G, `runScript` ⌘R. The palette itself is opened by `commandPalette` = ⌘P. **Linux/Tauri:** remap ⌘→Ctrl (or Super) per your global keybinding spec; these are labels for the rows plus the real keyboard handlers in §3.7.

**`PullRequestCheckBreakdown(checks:)`** computes `passed/failed/inProgress/expected/skipped` counts by bucketing each check's `checkState ∈ {success, failure, inProgress, expected, skipped}`. The palette uses only `.failed` and `.passed`. **`PullRequestMergeReadiness(pullRequest:)`** yields `isBlocking` (true if merge conflicts / changes requested / failed checks / not "MERGEABLE"). Both belong to the GitHub spec; the palette consumes their booleans/counts.

---

## 3. Key behaviors / algorithms

### 3.1 Presentation lifecycle

- `setPresented(true)` / `togglePresented`→true: load recency from disk into `state.recencyByItemID` (§3.6), set `selectedIndex = nil`. (Query is left as-is on `setPresented(true)`; `togglePresented`→true also leaves query untouched.)
- `setPresented(false)` / toggle→false: clear `query = ""`, `selectedIndex = nil`.
- The overlay is toggled externally via the terminal event `commandPaletteToggleRequested(worktreeID)` handled in `AppFeature`: if already presented → `setPresented(false)`; else select that worktree **and** present. Also opened from a global ⌘P shortcut. Port: a Tauri command `toggle_command_palette(worktree_id)`.
- View positioning: card pinned near the top third of the window (`height*0.3 - fieldHeight/2 - padding`), max width 500, list height 200, blur/material background. Cosmetic — reimplement in CSS.

### 3.2 Catalog assembly — `commandPaletteItems(from repositories, ghosttyCommands, scripts, runningScriptIDs)`

Runs on every render in `CommandPaletteOverlayHost` (so it is cheap and pure). Order of appended items (this order is the stable tie-break "index"; preserve it):

1. `globalActionItems()` — always, in this exact order: Check for Updates, Open Settings, Open Repository or Folder, Add Remote Repository, New Worktree, Refresh Worktrees, View Archived Worktrees. (All `priorityTier = 100`.)
2. **If a worktree is selected** (`repositories.selectedWorktreeID != nil`): append `ghosttyCommandItems(ghosttyCommands)` then `scriptItems(scripts, runningScriptIDs)`.
3. **If selected worktree has an open PR** (`pullRequest.number > 0` AND `state.uppercased() != "CLOSED"`): append `pullRequestItems(...)` (§3.3).
4. (DEBUG) append `debugToastItems()` — two fixed entries.
5. If the selected worktree is renamable, append the single `renameBranchItem` (§3.4).
6. For every sidebar row in `repositories.orderedSidebarItems()` whose `lifecycle == .idle`: append a `worktreeSelect` item. Title = for folder rows just the repository display name; otherwise `"{repoName} / {worktreeName}"`. Display names resolve custom overrides → fallback (`Repository.sidebarDisplayName`, `SidebarDisplayName.resolved`). `subtitle = nil`.

**`scriptItems(scripts, runningScriptIDs)`** per script (trim `command` of whitespace/newlines):
- If `runningScriptIDs.contains(script.id)` → **Stop** item: title `"Stop: {displayName}"`, kind `stopScript(id, name: displayName)`, `priorityTier = 0`.
- Else if trimmed command is empty → **Configure** item: title `"Configure: {displayName}"`, subtitle `"No command — opens Settings."`, kind `runScript(script)`, `priorityTier = 150` (`default + 50`).
- Else → **Run** item: title `"Run: {displayName}"`, subtitle nil, kind `runScript(script)`, `priorityTier = 100` (default).

**`ghosttyCommandItems(commands)`**: title = `command.title`, subtitle = trimmed `command.description` (nil if empty), kind `ghosttyCommand(command.action)`, `priorityTier = 200` (`default + 100`).

### 3.3 PR action items — `pullRequestItems(pullRequest, worktreeID, repositoryID)`

Compute: `state = uppercased PR state`, `isOpen = state == "OPEN"`, `isDraft = pullRequest.isDraft`, `mergeReadiness = PullRequestMergeReadiness(pr)`, `checks = pr.statusCheckRollup?.checks ?? []`, `breakdown = PullRequestCheckBreakdown(checks)`, `hasFailingChecks = breakdown.failed > 0`, `canMerge = isOpen && !isDraft && !mergeReadiness.isBlocking`.

Items appended in this order (subtitle defaults to `pullRequest.title` unless noted):
1. **Open PR on GitHub** — always — kind `openPullRequest`, tier `2`.
2. **Mark PR Ready for Review** — only if `isOpen && isDraft` — kind `markPullRequestReady`, tier `0`.
3. **Failing-check items** — only if `isOpen && hasFailingChecks`. Let `leadingTier = isDraft ? 1 : 0`, `followupTier = leadingTier + 1`, `hasFailingCheckWithDetails = any check where checkState==.failure && detailsUrl != nil`.
   - if `hasFailingCheckWithDetails`: **Copy failing job URL** (`copyFailingJobURL`, tier `leadingTier`).
   - **Copy CI Failure Logs** (`copyCiFailureLogs`, tier `hasFailingCheckWithDetails ? followupTier : leadingTier`).
   - **Re-run Failed Jobs** (`rerunFailedJobs`, tier `followupTier`).
   - if `hasFailingCheckWithDetails`: **Open Failing Check Details** (`openFailingCheckDetails`, tier `followupTier`).
4. **Merge PR** — only if `canMerge` — subtitle `"Merge Ready - {N} successful check(s)"` (singular/plural on `breakdown.passed`), kind `mergePullRequest`, tier `0`.
5. **Close PR** — only if `isOpen` — kind `closePullRequest`, tier `1`.

### 3.4 Rename-branch gating — `renameBranchItem(from:)`

Returns the item **only if**: there is a selected worktree; its sidebar row exists and is **not** a folder, has non-empty name, `lifecycle == .idle`; and the underlying worktree `isAttached && !isMissing`. Title `"Rename Branch"`, subtitle `"{repoName} · {worktreeName}"`, kind `renameBranch(worktreeID, repositoryID)`. Otherwise `nil`.

### 3.5 Activation — `activateItem(item)`

1. Set `isPresented=false`, `query=""`, `selectedIndex=nil`.
2. `recencyByItemID[item.id] = now (epoch seconds)`; **persist** the whole map (§3.6).
3. Emit `delegate(delegateAction(for: item.kind))`. The mapping is a total 1:1 switch (`delegateAction`): each kind → the same-named `Delegate` case, carrying the same payload. (PR kinds routed via `pullRequestDelegateAction`, script kinds via `scriptDelegateAction`; both are exhaustive.)

### 3.6 Recency persistence

- Stored under app storage key **`"commandPaletteItemRecency"`** as a `[String: Double]` map (itemID → Unix epoch seconds of last activation). On macOS this is `@Shared(.appStorage(...))` (UserDefaults). **Linux port:** persist to a JSON file under the Supacode config dir, e.g. `~/.config/supacode/command_palette_recency.json`, shape `{ "<itemID>": <f64 epoch seconds>, ... }`. `loadRecency` reads it into state on present; `saveRecency` writes the whole map on every activation and on prune.
- `pruneRecency(ids)`: keep only entries whose key ∈ `ids`; if changed, write back. The retention ID set is built by `recencyRetentionIDs(from repositories, scripts)` = all `globalIDs` + for each repository all `pullRequestIDs(repoID)` + for each worktree `worktreeSelect(wt)` and `renameBranch(wt)` + for each script `runScript(id)` and `stopScript(id)`. `AppFeature` calls prune when repositories change and when scripts change. Note ghostty-command IDs and debug IDs are intentionally **not** retained → their recency is dropped on prune.
- **Recency score** `commandPaletteRecencyScore(item, recencyByID, now)`: if no entry → `0`. Else `ageSeconds = max(0, now - lastActivated)`, `ageDays = ageSeconds/86400`, `cappedAgeDays = min(ageDays, 30)`, **score = `0.5^(cappedAgeDays/7)`** (i.e. 7-day half-life, capped at 30 days → floor ≈ `0.5^(30/7) ≈ 0.0509`). Just-activated → `1.0`.

### 3.7 Filtering & ranking — `filterItems(items, query, recencyByID, now)`

1. `trimmed = query.trim(whitespace/newlines)`.
2. **Empty query branch:** `globalItems = items.filter(isGlobal)`, then `visibleItems = globalItems.filter(!isRootAction)`, then `prioritizeItems(visibleItems, recencyByID, now)`. Net effect: when the box is empty the palette shows the **contextual** actions only — PR actions, rename-branch, scripts, debug toasts — and **hides** the seven root globals, worktree-selects, and ghostty commands. They reappear once the user types.
3. **Non-empty query:** build `CommandPaletteFuzzyScorer(query, recencyByID, now)` and `rankedItems(from: items)` over the **full** catalog (root globals, worktree selects and ghostty commands are now searchable).

**`prioritizeItems`** (empty-query sort, stable): for each item compute recency score, then sort by:
1. `priorityTier` ascending.
2. if `priorityTier < 100` (i.e. only "boosted" items) and recency differs → higher recency first.
3. else original index ascending (stable).

### 3.8 Fuzzy scorer — `CommandPaletteFuzzyScorer`

This is a port of VS Code's fuzzy scorer. Reproduce faithfully; constants matter for ordering parity.

**Constants:** `labelPrefixScoreThreshold = 1<<17 = 131072`, `labelScoreThreshold = 1<<16 = 65536`.

**Query preparation `prepareQuery(original)`** →
- `expectContiguousMatch` (a.k.a. exact) = original starts and ends with `"` (a double-quote).
- `normalizeQuery`: replace `\` → `/`; then strip every char that is `*`, `…`, `"`, or whitespace; if length>1 and ends with `#`, drop the trailing `#`. Returns `(normalized, normalized.lowercased())`.
- `piece` = the normalized whole query with its `expectContiguousMatch` flag.
- `values` = if `original.split(separator: " ")` yields >1 piece, prepare each non-empty piece the same way (each with its own exact flag); else `nil`. (Multi-word AND search.)

**`scoreItem(item)`**: if normalized query empty → score 0. If `values` present → `scoreItemMultiple` (every piece must match; AND): score 0 if any piece scores 0, else sum of piece scores; concatenate & `normalizeMatches` the highlight ranges. Else `scoreItemSingle(label=title, description=subtitle, piece)`.

**`scoreItemSingle(label, description, query)`**:
1. `scoreFuzzy(target=label, query, allowNonContiguous = allowNonContiguousMatches && !query.expectContiguousMatch)`.
2. If label score > 0:
   - If label **lowercased** has the query lowercase as a **prefix** (`matchesPrefix`): `baseScore = labelPrefixScoreThreshold + round(queryLen/labelLen*100)`; return `baseScore + labelScore`, label highlight = `[0..queryLen]`.
   - Else `baseScore = labelScoreThreshold`; return `baseScore + labelScore` with highlight ranges from the matched positions.
3. Else, if `description` present: fuzzy-score against `description + label` (concatenated, description first). If >0, split the matched ranges back into description vs label ranges by the `descriptionPrefixLength = description.count` boundary (a range spanning the boundary is split; ranges fully in label are shifted left by `descriptionPrefixLength`). Score = that raw fuzzy score (no threshold boost → always below `labelScoreThreshold`, so description-only matches always rank below any label match).
4. Else score 0.

**`scoreFuzzy(target, query, allowNonContiguous)`** → `doScoreFuzzy`: classic DP over a `queryLen × targetLen` score/matches matrix.
- For each (queryIndex, targetIndex): `leftScore` = score at (q, t-1); `diagScore` = score at (q-1, t-1); `matchesSequenceLength` = consecutive-match count carried on the diagonal.
- Per-char score via `computeCharScore`:
  - 0 if chars not equal under `considerAsEqual` (case-insensitive on the lowercased arrays; additionally `/` and `\` are treated as equal to each other).
  - else start at `1`; if in a run (`matchesSequenceLength>0`): `+= min(seq,3)*6` and `+= max(0, seq-3)*3` (consecutive bonus); `+1` if the original-case chars match exactly; if `targetIndex==0` `+8` (start of string); else if prev char is a **separator** (`/`,`\`→`+5`; `_ - . space ' " :` → `+4`) add that, else if current char is uppercase and `seq==0` add `+2` (camelCase boundary).
  - DP gating: a cell is taken (extends the match) when `score>0 && diagScore+score >= leftScore` **and** (`allowNonContiguous || queryIndex>0 || target startsWith query at this index`); else it inherits `leftScore` with match-run reset to 0. (The first query char is anchored to a contiguous prefix when non-contiguous matching is disallowed.)
- Backtrack from the bottom-right cell following nonzero `matches` to recover matched target positions (ascending), and read `finalScore` from the last cell. `createMatches` coalesces adjacent positions into `[start,end)` ranges.

**Sorting `rankedItems`**: keep items with score>0; sort by `compare(a,b)` (returns -1/0/1):
1. If either score > `labelScoreThreshold`:
   - higher score first;
   - if scores equal and both < `labelPrefixScoreThreshold`: shorter match span first (`compareByMatchLength` — smaller `lastEnd - firstStart` wins);
   - if still tied: shorter `title.count` first.
2. Else higher score first.
3. Items **with** label matches rank before items with only description matches.
4. Smaller `matchDistance` first (distance = lastMatchEnd − firstMatchStart spanning label+description; nil if no matches).
5. Lower `priorityTier` first.
6. Higher recency score first.
7. `fallbackCompare`: shorter `(title.len + subtitle.len)`; then `localizedStandardCompare` of titles; then of subtitles.
8. Original index ascending (stable).

`localizedStandardCompare` = locale-aware, numeric-aware comparison (e.g. "item2" < "item10"). In Rust use a natural-sort comparator; exact ICU collation parity is not required for correctness, only for tie-break stability.

### 3.9 Selection movement

Operates on `itemsCount` of the **filtered** list (the view passes it in):
- `updateSelection(count)`: count 0 → nil; if current ≥ count → clamp to `count-1`; if nil → 0.
- `resetSelection(count)`: `count==0 ? nil : 0` (fires when query changes).
- `moveSelection(dir, count)`: count 0 → nil. Up: nil→`count-1`, 0→`count-1` (wrap), else `-1`. Down: nil→0, `count-1`→0 (wrap), else `+1`.
- The view recomputes the filtered list on changes to `isPresented`, `query`, `items`, or `recencyByItemID`, then calls update/reset accordingly.

### 3.10 Submit / quick-pick

- **Submit** (Enter): if filtered list empty → no-op. If `selectedIndex==nil`: if trimmed query empty → no-op (do nothing on Enter with no selection and no text), else activate `rows[0]`. If selectedIndex in range → activate it; else activate last row.
- **Quick-pick ⌘1…⌘5**: the first five filtered rows get a ⌘N badge/shortcut; pressing it activates that row directly (`CommandPaletteShortcutHandler`, `commandPaletteShortcutSymbols` → `["⌘","N"]`).
- **Navigation keys:** ↑/↓ and **Ctrl+P / Ctrl+N** move selection up/down. Esc (`onExitCommand`) or losing focus dismisses.

---

## 4. External interactions

- **Persistence:** reads/writes the recency map (key `commandPaletteItemRecency`). macOS: UserDefaults via `@Shared(.appStorage)`. **Port:** a JSON file in the Supacode config dir (see §3.6). No other files.
- **Settings read:** `settingsFile.global.shortcutOverrides` (read-only, for display labels) via `@Shared(.settingsFile)` — owned by the settings subsystem.
- **No** direct git/network/process spawning, sockets, or env vars in this subsystem. All side effects are delegated to `AppFeature` as `Delegate` actions. The actual git/GitHub/script/terminal work happens in those other subsystems when they receive the delegate.
- **Input catalog sources** (read at assembly time, not owned here): `RepositoriesFeature.State` (selected worktree, sidebar items, PR snapshot, worktree lifecycle/attachment), `ghosttyShortcuts.commandPaletteEntries` (terminal command list), merged `scripts`, and `runningScriptIDs`.

---

## 5. Recommended Rust mapping

- **Crate/module:** put the pure logic in a backend library crate, e.g. `supacode-core::command_palette` (no Tauri/UI deps so it stays unit-testable, matching the existing `CommandPaletteFeatureTests`). The overlay UI goes in the Leptos frontend crate as `components/command_palette.rs`.
- **Types:** `CommandPaletteItem { id: String, title: String, subtitle: Option<String>, kind: CommandKind, priority_tier: i32 }`; `enum CommandKind { ... }` (mirror §2.2); `struct CommandPaletteState`; `enum CommandPaletteOutcome` (the Delegate). Keep `DEFAULT_PRIORITY_TIER: i32 = 100`.
- **ID builders:** a module `item_id` with `fn worktree_select(&WorktreeId) -> String`, `fn rename_branch`, `fn ghostty_command(&TerminalCommand)`, `fn pr_*`, `fn run_script(Uuid)`, `fn stop_script(Uuid)`, plus `GLOBAL_*` consts and `fn global_ids()`, `fn pull_request_ids(&RepoId)`. Reproduce the exact format strings (§2.3).
- **Builder fns:** `fn command_palette_items(repos: &RepositoriesState, terminal_commands: &[TerminalCommand], scripts: &[ScriptDefinition], running_script_ids: &HashSet<Uuid>) -> Vec<CommandPaletteItem>`; helpers `global_action_items`, `script_items`, `terminal_command_items`, `pull_request_items`, `rename_branch_item`, `recency_retention_ids`.
- **Fuzzy scorer:** `struct FuzzyScorer` with `fn new(query, &recency, now)` and `fn ranked_items(items) -> Vec<CommandPaletteItem>`; private `score_fuzzy`/`do_score_fuzzy`/`compute_char_score`/`prepare_query`/`normalize_query`. Operate on `Vec<char>` (not bytes) to match Swift's `Character` semantics — important for the `count` math and separator/uppercase checks. **Recommended:** instead of hand-porting, evaluate the `nucleo`/`nucleo-matcher` or `fuzzy-matcher` (`SkimMatcherV2`) crates — but note neither reproduces these exact scores/tie-breaks, so empty-query ordering and ⌘1–5 quick-pick selection could differ from Swift. Given the existing test suite asserts exact ordering, a faithful hand-port of `doScoreFuzzy` is the safer choice; wrap it so tests can pin behavior.
- **Recency:** `struct RecencyStore { path: PathBuf, map: HashMap<String, f64> }` with `load`, `save`, `record(id, now)`, `prune(retain: &HashSet<String>)`, and a free `fn recency_score(id, &map, now_epoch) -> f64`.
- **Persistence:** `serde_json` for the recency file; `directories`/`dirs` crate (or a shared `config_dir()` helper) for the config path; `chrono`/`std::time::SystemTime` for epoch seconds.
- **Wiring:** expose `toggle_command_palette`, and on activation emit the outcome to the frontend (Tauri event) or call the relevant command directly. The Leptos overlay holds `query`/`selected_index` signals, recomputes the filtered list with a `Memo` on `(items, query, recency)`, and handles ↑/↓/Ctrl+P/Ctrl+N/Enter/Esc/Ctrl/Cmd+1–5 keybindings.

---

## 6. Risks / Linux-vs-macOS differences

- **Ghostty commands → PTY/xterm.js.** `GhosttyCommand` comes from libghostty's command table; there is no libghostty on the Linux target. Replace with a curated `TerminalCommand` list backed by the PTY/xterm.js feature set. The `ghostty.{action}|{title}` ID format and the `ghosttyCommand(action)` routing string should be preserved conceptually, but the actual action set will differ — re-derive it from the terminal spec. Recency for these IDs is dropped on prune anyway, so no persistence concern.
- **Recency store medium.** macOS UserDefaults → a JSON file. Pick a stable path and document it as a compat contract. Values are `f64` epoch seconds; keep that to avoid precision drift in the half-life math.
- **Fuzzy parity.** The ranking is intricate (VS Code algorithm with specific thresholds, separator/camel bonuses, prefix boost, and a 7-stage tie-break). Off-by-one or `char` vs byte handling will reorder results and break the ⌘1–5 quick-pick determinism and the existing tests. Port `doScoreFuzzy` literally over `Vec<char>`; unit-test against the Swift `CommandPaletteFeatureTests` cases. `localizedStandardCompare` (ICU) is a tie-break only — natural-sort approximation is acceptable.
- **Keyboard shortcuts.** ⌘ → Ctrl/Super on Linux; the ⌘1–5 quick-pick and Ctrl+P/Ctrl+N navigation must be wired in JS/Leptos and must not collide with xterm.js / browser defaults. The displayed `appShortcutLabel`/symbols (`⌘`, `⇧`, etc.) need a Linux symbol mapping; these are display-only and read user overrides from settings.
- **SF Symbols.** All `leadingIcon` names are Apple SF Symbols; map each to your icon library (Lucide/Phosphor/etc.). `ScriptDefinition.resolvedSystemImage` likewise.
- **Empty-query UX is non-obvious.** The empty box deliberately hides root globals and shows only contextual items; preserve this exactly or users lose muscle memory. It is easy to "fix" accidentally.
- **PR/merge gating depends on the GitHub subsystem.** `PullRequestMergeReadiness` and `PullRequestCheckBreakdown` must be ported first (or stubbed) so the PR item gating (canMerge, hasFailingChecks, hasFailingCheckWithDetails, tiers) matches. The palette only reads their booleans/counts.
- **Render cost / reactivity.** Swift rebuilds the full catalog on every host re-render and re-filters on 4 distinct change triggers. In Leptos, derive items with a memo keyed on the relevant signals to avoid recomputing on unrelated state changes (the Swift code went out of its way to isolate this via `CommandPaletteOverlayHost`).
- **DEBUG-only items.** Two debug toast entries exist under `#if DEBUG`. Gate behind a Rust `cfg!(debug_assertions)` or a feature flag; their IDs (`debug.toast.*`) are not in the retention set.
