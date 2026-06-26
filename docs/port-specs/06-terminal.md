# Porting Spec 06 — Terminal manager, tabs, splits, layout persistence

Status: authoritative port spec. Written from the Swift sources so a Rust engineer can
reimplement without re-reading Swift. Cites Swift symbol names for traceability.

Source root (Swift): `/home/alfred/delme/supacode/supacode`

Primary Swift files covered:
- `Features/Terminal/BusinessLogic/WorktreeTerminalManager.swift`
- `Features/Terminal/Models/WorktreeTerminalState.swift` (the core engine, 2571 lines)
- `Features/Terminal/Models/TerminalTabManager.swift`
- `Features/Terminal/Models/SplitTree.swift`
- `Features/Terminal/Models/TerminalLayoutSnapshot.swift`
- `Features/Terminal/Models/TerminalTabItem.swift`, `TerminalTabID.swift`
- `Features/Terminal/Models/WorktreeSurfaceState.swift`, `WorktreeTerminalNotification.swift`, `NotificationLocation.swift`, `BlockingScriptKind.swift`
- `Features/Terminal/Reducer/TerminalsFeature.swift`, `TerminalTabFeature.swift`
- `Features/Terminal/BusinessLogic/BlockingScriptRunner.swift`, `LayoutsIncrementalWriter.swift`, `LayoutsPersistenceKey.swift`
- `Infrastructure/Ghostty/GhosttySurfaceState.swift`, `GhosttyRuntime.swift`, `GhosttyCommand.swift`, `GhosttySplitAction.swift`
- Supporting: `Domain/SplitDirection.swift`, `SupacodeSettingsShared/Models/RepositoryColor.swift`, `SupacodeSettingsShared/Support/SupacodePaths.swift`, `Clients/Zmx/ZmxClient.swift` (`ZmxSessionID`, `ZmxSocketBudget`, `ZmxAttach`).

---

## 1. Purpose & responsibilities

This subsystem owns every interactive terminal in the app. A **worktree** (a git worktree row
in the sidebar) maps to one `WorktreeTerminalState`; that state owns a set of **tabs**, and each
tab owns a **binary split tree** of **surfaces** (panes). Each surface in Swift is a libghostty
terminal view backed by a real child shell; in the Rust port each surface is a **PTY session
(`portable-pty` `PtyPair` + child process) streamed to an xterm.js instance** over Tauri events.
The `WorktreeTerminalManager` is the singleton coordinator across all worktrees: it routes
commands, fans out a coalesced event stream to the UI, and persists per-worktree layouts to
`layouts.json` so tabs/splits/titles/tints/cwds survive relaunch. It also handles bell/desktop
notifications, OSC progress, blocking-script tabs (archive/delete/user scripts), and (on the Swift
side) `zmx`-based session survival across app quit.

---

## 2. Data types (exhaustive, with Rust mapping + serde notes)

> Convention for this spec: Rust crate suggestion is `supacode-terminal` (library crate). Persisted
> shapes are **file-format contracts** — match the Swift JSON byte-for-byte where another build
> could read it.

### 2.1 Identifiers

**`TerminalTabID`** (`TerminalTabID.swift`) — newtype over `UUID`.
- Swift: `struct TerminalTabID: Hashable, Identifiable, Codable, Sendable { let rawValue: UUID }`.
- Codable: transparent — encodes as the bare UUID string (single-value), because... actually it has
  no custom `Codable`, so synthesized Codable wraps it as `{"rawValue":"<uuid>"}`. **BUT** in the
  persisted layout snapshot the tab id is stored as a raw `UUID?` (see `TabSnapshot.id`), not as a
  `TerminalTabID`, so the wrapper shape never reaches disk. Treat `TerminalTabID` as an in-memory
  newtype only.
- Rust: `#[derive(Clone, Copy, PartialEq, Eq, Hash)] struct TerminalTabId(Uuid);`

**Surface ID** — a bare `Uuid` (`UUID`) everywhere; no newtype in Swift. Rust: keep `Uuid`.

**`Worktree.ID`** — a string newtype (`WorktreeID(String)`). Used as the **dictionary key** in
`layouts.json`. `worktreeID.rawValue` is a `String`. Rust: `WorktreeId(String)`.

### 2.2 Persisted layout snapshot (`TerminalLayoutSnapshot.swift`) — FILE CONTRACT

On-disk file: `~/.supacode/layouts.json` (see `SupacodePaths.layoutsURL` →
`baseDirectory.appending("layouts.json")`, `baseDirectory = $HOME/.supacode`). The top-level JSON is
a **dictionary** `{ "<worktreeID-string>": TerminalLayoutSnapshot, ... }`, encoded with
`JSONEncoder` flags `[.prettyPrinted, .sortedKeys]`.

**`TerminalLayoutSnapshot`** `Codable, Equatable, Sendable`:
| field | Swift type | JSON key | optional | notes |
|---|---|---|---|---|
| `tabs` | `[TabSnapshot]` | `tabs` | no | array, order = tab order |
| `selectedTabIndex` | `Int` | `selectedTabIndex` | no | clamped on restore |

**`TabSnapshot`** `Codable, Equatable, Sendable` (has a **custom `init(from:)`**):
| field | Swift type | JSON key | optional | notes |
|---|---|---|---|---|
| `id` | `UUID?` | `id` | **yes** (`decodeIfPresent`) | the tab UUID. Nil on legacy. |
| `title` | `String` | `title` | no (`decode`) | live shell title at capture |
| `customTitle` | `String?` | `customTitle` | yes (`decodeIfPresent`) | user override |
| `icon` | `String?` | `icon` | yes (`decodeIfPresent`) | SF-symbol name string |
| `tintColor` | `RepositoryColor?` | `tintColor` | yes, decoded with **`try?`** | an unrecognized value **drops the field, not the tab** |
| `layout` | `LayoutNode` | `layout` | no (`decode`) | the split tree |
| `focusedLeafIndex` | `Int` | `focusedLeafIndex` | no (`decode`) | index into leaves in tree order |

`CodingKeys` are exactly: `id, title, customTitle, icon, tintColor, layout, focusedLeafIndex`.

**`LayoutNode`** — `indirect enum Codable { case leaf(SurfaceSnapshot); case split(SplitSnapshot) }`.
This uses **Swift's auto-synthesized enum Codable**, which is the trickiest part of the contract:
```json
{ "leaf": { "_0": { ...SurfaceSnapshot... } } }
{ "split": { "_0": { ...SplitSnapshot... } } }
```
i.e. an outer object keyed by the lowercase case name (`leaf`/`split`), whose value is an object
with a single key `_0` holding the associated value. **The `_0` wrapper is mandatory.** A naive
serde externally-tagged enum produces `{"leaf": {...}}` WITHOUT `_0` and will NOT round-trip with a
Swift build. See §6 Risks for the recommended serde approach.

**`SplitSnapshot`** `Codable, Equatable, Sendable`:
| field | Swift type | JSON key | notes |
|---|---|---|---|
| `direction` | `SplitDirection` | `direction` | string `"horizontal"` / `"vertical"` (single-value enum, see below) |
| `ratio` | `Double` | `ratio` | 0..1 split position; `left` gets `ratio`, `right` gets `1-ratio` |
| `left` | `LayoutNode` | `left` | recursive |
| `right` | `LayoutNode` | `right` | recursive |

**`SurfaceSnapshot`** `Codable, Equatable, Sendable` (custom `init(from:)`):
| field | Swift type | JSON key | optional | notes |
|---|---|---|---|---|
| `id` | `UUID?` | `id` | yes (`decodeIfPresent`) | the surface UUID |
| `workingDirectory` | `String?` | `workingDirectory` | yes (`decodeIfPresent`) | absolute cwd path string |
| `agents` | `[SurfaceAgentRecord]?` | `agents` | yes, decoded with **`try?`** | agent presence captured at quit; nil on legacy/fresh |

**`SurfaceAgentRecord`** `Codable, Equatable, Sendable` (synthesized):
| field | Swift type | JSON key | notes |
|---|---|---|---|
| `agent` | `String` | `agent` | agent rawValue (stored as string so an enum rename can't break decode) |
| `pids` | `[Int32]` | `pids` | OS pids captured at quit, used by a launch-time liveness check |
| `activity` | `String` | `activity` | activity rawValue string |

**`SplitDirection`** (`Domain/SplitDirection.swift`) — `enum { horizontal, vertical }` with **custom
`Codable`** encoding a **single string** value. Accepts on decode: `"horizontal"`/`"h"` and
`"vertical"`/`"v"`; encodes canonical `"horizontal"`/`"vertical"`. Rust: serde `#[serde(rename_all
="lowercase")]` is close but you must also accept `"h"`/`"v"` aliases — use a custom
`Deserialize`/`Serialize` or `#[serde(alias = "h")]`.

**`RepositoryColor`** (`SupacodeSettingsShared/Models/RepositoryColor.swift`) — `enum Hashable,
Sendable, Codable`. **Single-value string** wire format. Cases:
`red, orange, yellow, green, teal, blue, purple, custom(String)`. Encoding: predefined cases encode
their lowercase name; `.custom(hex)` encodes the hex string (`#RRGGBB` or `#RRGGBBAA`, stored
**uppercased**). Decode: lowercased name → predefined; else must start with `#` and be valid 6/8-char
hex → `.custom(UPPERCASED)`; else throws (but at the `TabSnapshot` layer it's wrapped in `try?`, so an
unknown value just nils out the tint). Rust: enum with `Predefined(...)` variants plus `Custom(String)`
and a custom string (de)serializer mirroring `parse()`.

> **UUID string casing**: Swift `UUID` Codable emits **UPPERCASE** (`"DEADBEEF-...".uuidString`). The
> Rust port must serialize UUIDs uppercase in `layouts.json` for cross-build compatibility. (Note: the
> `zmx` session id `ZmxSessionID.make` lowercases the UUID, but that never hits the JSON.)

### 2.3 In-memory tab model

**`TerminalTabItem`** (`TerminalTabItem.swift`) `Identifiable, Equatable, Sendable`:
| field | type | default | notes |
|---|---|---|---|
| `id` | `TerminalTabID` | new UUID | |
| `title` | `String` | — | live shell title |
| `customTitle` | `String?` | nil | user override; `displayTitle = customTitle ?? title` |
| `icon` | `String?` | nil | SF-symbol name |
| `isDirty` | `Bool` | false | "busy" shimmer marker |
| `isTitleLocked` | `Bool` | false | blocks title edits (used by blocking-script tabs) |
| `tintColor` | `RepositoryColor?` | nil | tab dot tint |
| `isBlockingScript` | `Bool` | false | sticky marker for archive/delete/user-script tabs |
| `isBlockingScriptCompleted` | `Bool` | false | flips true after script completes (shows freeze/lock indicator) |

**`TerminalTabManager`** (`TerminalTabManager.swift`) — `@MainActor @Observable`. Holds the ordered
tab list + selection + which tab is being inline-renamed. Pure in-memory; no persistence. Fields:
`tabs: [TerminalTabItem]`, `selectedTabId: TerminalTabID?`, `editingTabID: TerminalTabID?` (private
set). On any `tabs` mutation, if `editingTabID` no longer exists it is cleared (didSet hook).
Key methods, behavior in §3.3.

### 2.4 Notifications

**`WorktreeTerminalNotification`** (`WorktreeTerminalNotification.swift`) `Identifiable, Equatable,
Sendable`:
| field | type | default | notes |
|---|---|---|---|
| `id` | `UUID` | new | |
| `surfaceID` | `UUID` | — | owning surface |
| `title` | `String` | — | |
| `body` | `String` | — | |
| `createdAt` | `Date` | — | sort key (newest first) |
| `isRead` | `Bool` | false | |

`content` computed: `[title, body].filter { !$0.isEmpty }.joined(separator: " - ")`.

**`NotificationLocation`** (`NotificationLocation.swift`) `Equatable, Sendable`: `{ worktreeID:
Worktree.ID, tabID: TerminalTabID, surfaceID: UUID, notificationID: UUID }`. Returned by
`latestUnreadNotificationLocation()` to drive "jump to newest unread".

**`WorktreeSurfaceState`** (`WorktreeSurfaceState.swift`) — `@MainActor @Observable`, one per
surface, single field `var hasUnseenNotification: Bool = false`. Mirror of
`WorktreeTerminalState.hasUnseenNotification(forSurfaceID:)`; kept off the ghostty bridge so per-dot
churn doesn't invalidate every leaf. Rust: a per-surface reactive signal in Leptos OR a tiny struct
in backend state mirrored via event.

### 2.5 Split tree (`SplitTree.swift`) — generic binary tree

`SplitTree<ViewType: NSView & Identifiable>` — a **persistent (immutable, value-type) binary tree**;
every mutating op returns a new tree. In Swift `ViewType == GhosttySurfaceView`. In Rust the leaf
payload is a **surface id (`Uuid`)** (you don't need the view object in the tree — keep a side map
`surfaces: HashMap<Uuid, SurfaceHandle>`).

Types:
- `Node` = `indirect enum { leaf(view: ViewType) | split(Split) }`.
- `Split` = `{ direction: Direction, ratio: Double, left: Node, right: Node }`.
- `Direction` = `{ horizontal, vertical }`.
- `Path` = `[PathComponent]` where `PathComponent = { left | right }` — a route from root to a node.
- `Spatial` / `SpatialSlot { node, bounds: CGRect }` / `SpatialDirection { left, right, top, down }` —
  used for geometry-aware focus navigation and resize.
- `NewDirection { left, right, down, top }`, `FocusDirection { previous, next, spatial(SpatialDirection) }`.
- Tree top-level holds `root: Node?` and `zoomed: Node?` (zoom = one pane fills the tab).

Important: leaf equality in Swift is by **object identity** (`===` on the view), and the tree carries
`StructuralIdentity` for diffing (compares shape + leaf identity, ignores ratios). In Rust use leaf
`Uuid` equality; `StructuralIdentity` becomes "same shape + same leaf ids" (ratios excluded) — only
needed if you mirror the SwiftUI view-rebuild optimization.

Computed/queries (all pure): `isEmpty`, `isSplit`, `visibleNode = zoomed ?? root`, `contains(view)`,
`contains(node)`, `find(id:)`, `leaves()` (in-order left→right), `visibleLeaves()`,
`leftmostLeaf()`, `rightmostLeaf()`, `viewBounds()`.

Mutations (return new tree) — algorithms in §3.5:
`inserting(view:at:direction:ratio=0.5)`, `removing(node)`, `replacing(node:with:)`,
`resizing(node:by:in:with:)`, `equalized()`, `settingZoomed(node)`.

Focus selection: `focusTarget(for:from:)`, `focusTargetAfterClosing(node)`.

### 2.6 Ghostty surface mirror (`GhosttySurfaceState.swift`)

`GhosttySurfaceState` — `@MainActor @Observable`, a **pure mirror of `ghostty_action_*` payloads**.
For the Rust/PTY port most of these are irrelevant (Metal/mouse/clipboard). The ones that matter:
- `title: String?` — OSC 0/2 title. Drives tab title.
- `pwd: String?` — OSC 7 cwd. Captured into layout `workingDirectory`.
- `progressState` (`ghostty_action_progress_report_state_e`) + `progressValue: Int?` — OSC 9;4
  ConEmu progress. States: SET, INDETERMINATE, PAUSE, ERROR, REMOVE. Drives tab stripe + busy.
- `commandExitCode`, `commandDuration`, `childExitCode`, `childExitTimeMs` — OSC 133 command-finished
  / child-exit. Drive blocking-script completion.
- `bellCount: Int` (default 0) — incremented on BEL / `GHOSTTY_ACTION_RING_BELL`.
- `readOnly` — set when a surface is frozen (blocking-script completed).
- Search fields (`searchNeedle/Total/Selected/FocusCount`) — terminal find.
- The rest (mouse shape/visibility, renderer health, color change, size limits, key tables, secure
  input, float window, config-change/open-config/present counters) are macOS-ghostty plumbing; skip
  in the PTY port or model only if the corresponding xterm.js feature exists.

Rust: replace with a per-surface struct populated by parsing the PTY byte stream (xterm.js / a server-
side parser). See §4 for which OSC sequences must be parsed.

### 2.7 TCA reducer state → Leptos signals

`TerminalsFeature` (collection) + `TerminalTabFeature` (per tab) are TCA reducers. Port as **Leptos
view state** driven by Tauri events; no need to reproduce TCA's effect system.

`TerminalsFeature.State`: `terminalTabs: IdentifiedArray<TerminalTabFeature.State>` keyed by
`TerminalTabID`, plus `recentlyRemovedTabIDs: [RecentlyRemovedTab]` (FIFO, cap **128**). The
recently-removed FIFO exists to drop a late `tabProjectionChanged` that arrives after `tabRemoved`
(would otherwise resurrect a phantom tab). `RecentlyRemovedTab = { worktreeID, tabID }`.

`TerminalTabFeature.State` (`Identifiable, Equatable, Sendable`) — the per-tab view model the tab-bar
leaf observes:
| field | type | default | notes |
|---|---|---|---|
| `id` | `TerminalTabID` | — | |
| `worktreeID` | `Worktree.ID` | — | |
| `surfaceIDs` | `[UUID]` | `[]` | leaves in split-tree order |
| `activeSurfaceID` | `UUID?` | nil | focused pane |
| `unseenNotificationCount` | `Int` | 0 | scoped to this tab's surfaces |
| `isSplitZoomed` | `Bool` | false | swaps close button for dismiss-zoom |
| `surfaceGeneration` | `Int` | 0 | monotonic; bumped on same-UUID surface replacement to force a view rebuild |
| `agents` | `[AgentInstance]` | `[]` | pushed by agent-presence subsystem (separate spec) |
| `progressDisplay` | `TerminalTabProgressDisplay?` | nil | stripe summary |

`WorktreeTabProjection` (`WorktreeTerminalState.swift` top) — the payload pushed from the engine to
the per-tab state: `{ tabID, surfaceIDs: [UUID], activeSurfaceID: UUID?, unseenNotificationCount: Int,
isSplitZoomed: Bool=false, surfaceGeneration: Int=0 }`.

`TerminalTabProgressDisplay` (`TerminalTabFeature.swift`):
- `style: enum { error, paused, indeterminate, determinate(percent: Int) }`.
- `accessibilityValue` → "Errored"/"Paused"/"Busy"/"N percent complete".
- `severity` (worst-of priority): error=4, paused=3, determinate=2, indeterminate=1.
- `make(progressState, progressValue)`: nil for REMOVE state or nil input; ERROR→error,
  PAUSE→paused, INDETERMINATE→indeterminate; else if a percent is present →
  `determinate(bucketedPercent)` else indeterminate.
- `bucketedPercent(p)`: `p<=0 → 0`; `p>=100 → 100`; else `min(95, (p+2)/5*5)` (snap to 5% steps so a
  0→100 sweep yields ~20 distinct states, not 100). Reimplement exactly.

### 2.8 Blocking-script kind (`BlockingScriptKind.swift`)

`enum BlockingScriptKind: Hashable, Sendable { case script(ScriptDefinition); case archive; case
delete }`. **Equality/hash for `.script` uses only `definition.id`** (so renaming a script keeps dict
keys stable). Provides:
- `tabTitle`: script→`displayName`, archive→`"Archive Script"`, delete→`"Delete Script"`.
- `tabIcon`: script→`resolvedSystemImage`, archive→`"archivebox.fill"`, delete→`"trash.fill"`.
- `tabColor`: script→`resolvedTintColor`, archive→`.orange`, delete→`.red`.
- `scriptDefinitionID`: the script UUID, else nil.
- `isRunKind`: true only for `.script` with `definition.kind == .run` (the only kind Cmd+. stops).
- `surfaceEnvironmentVariables(scope:)` → `["SUPACODE_BLOCKING_SCRIPT":"1"]` plus, for `.script`:
  `SUPACODE_SCRIPT_ID=<uuid>`, `SUPACODE_SCRIPT_KIND=<kind.rawValue>`, optional
  `SUPACODE_SCRIPT_SCOPE=<scope.rawValue>`; for `.archive`/`.delete`:
  `SUPACODE_SCRIPT_KIND="archive"`/`"delete"`.

`.archive` and `.delete` are "block worktree state transitions until done"; `.script` can run
concurrently.

---

## 3. Behaviors, algorithms, invariants

### 3.1 Object graph

```
WorktreeTerminalManager (singleton)
  states: HashMap<WorktreeId, WorktreeTerminalState>
  selectedWorktreeID
  event stream (coalesced) -> UI
  layout persistence (debounced incremental writer)
WorktreeTerminalState (per worktree)
  tabManager: TerminalTabManager            // ordered tabs + selection
  trees: HashMap<TerminalTabId, SplitTree>  // per-tab split layout
  surfaces: HashMap<Uuid, Surface>          // pane id -> PTY/view
  focusedSurfaceIdByTab: HashMap<TabId, Uuid>
  surfaceStates: HashMap<Uuid, WorktreeSurfaceState>
  notifications: [WorktreeTerminalNotification]
  blockingScripts: HashMap<TabId, BlockingScriptKind>
  pendingLayoutSnapshot (staged restore)
  callbacks (onTab*, onFocus*, onNotification*, onTaskStatus*, ...) -> manager
```

A surface (pane) ↔ exactly one PTY child. A tab = one split tree of surfaces. A worktree = ordered
tabs. The manager aggregates across worktrees.

### 3.2 Manager command routing (`WorktreeTerminalManager.handleCommand`)

`TerminalClient.Command` is dispatched through 4 handlers tried in order
(`handleTabCommand` → `handleBindingActionCommand` → `handleSearchCommand` → `handleManagementCommand`).
Port as a Rust enum `TerminalCommand` matched in one function, OR individual Tauri commands. Cases:

- **Tab/surface lifecycle**: `createTab(worktree, runSetupScriptIfNew, id?)`,
  `createTabWithInput(worktree, input, runSetupScriptIfNew, id?)`,
  `ensureInitialTab(worktree, runSetupScriptIfNew, focusing)`,
  `selectTab(worktree, tabID)`, `destroyTab(worktree, tabID)`,
  `focusSurface(worktree, tabID, surfaceID, input?)` (selects tab, focuses pane, optionally types
  `input + "\r"`), `splitSurface(worktree, tabID, surfaceID, direction, input?, id?)`
  (`.vertical`→ghostty `.down`, else `.right`; input wrapped via `BlockingScriptRunner.makeCommandInput`),
  `destroySurface(worktree, tabID, surfaceID)`, `closeFocusedTab(worktree)`,
  `closeFocusedSurface(worktree)`, `beginTabRename(worktree, explicitTabID?)`.
- **Scripts**: `runBlockingScript(worktree, kind, script)`, `stopRunScript(worktree)`,
  `stopScript(worktree, definitionID)`.
- **Binding/search passthrough**: `performBindingAction(worktree, action)`,
  `performBindingActionOnSurface(worktree, surfaceID, action)`, `startSearch`, `searchSelection`,
  `navigateSearchNext/Previous`, `endSearch`. `action` is a ghostty binding string (e.g.
  `"close_surface"`, `"start_search"`, `"new_split:right"`). In the PTY port these map to direct PTY
  operations / xterm.js addon calls.
- **Management**: `prune(ids, protectedRepositoryIDs)` (tear down worktree states not in keep-set),
  `setNotificationsEnabled(enabled)`, `refreshTabBarVisibility`,
  `setSelectedWorktreeID(id)` (on switch: remember focused zoom + occlude all surfaces of the previous
  worktree + mark its layout dirty).

CLI query helpers (used by the socket server): `listTabs(worktreeID) -> [{id, focused?}]`,
`listSurfaces(worktreeID, tabID) -> [{id, focused?}]`. `worktreeID` may be percent-encoded.

### 3.3 `TerminalTabManager` operations (exact semantics)

- `createTab(title, icon, isTitleLocked, tintColor, isBlockingScript, id?) -> TerminalTabID`:
  if `id` given and **already exists**, log a warning and **generate a fresh UUID** (never duplicate).
  Insert the new tab **right after the currently selected tab** (`selectedIndex + 1`); if no
  selection, append. Select the new tab.
- `selectTab(id)`: no-op if id absent.
- `updateTitle(id, title)`: skip if not found, if `isTitleLocked`, or if title unchanged
  (TUIs rewrite titles constantly — drop no-op writes).
- `setCustomTitle(id, title)`: skip if locked; trim whitespace/newlines; empty → set `customTitle = nil`.
- `markBlockingScriptCompleted(id)`: clear `tintColor`, clear `isDirty`, set
  `isBlockingScriptCompleted = true` (title/icon/lock survive).
- `updateDirty(id, isDirty)`: skip no-op.
- `reorderTabs(orderedIds)`: only applies if the id-set is identical (no add/drop).
- `closeTab(id)`: remove; if it was selected, select the **left neighbor** (`index-1`) else the first
  tab else nil.
- `closeOthers(keeping:)`, `closeToRight(of:)`, `closeAll()` — see code; straightforward.
- `beginTabRename(id)`: only if exists and not locked. `endTabRename()` clears.

### 3.4 Tab/surface lifecycle in `WorktreeTerminalState`

**Creating a worktree state** (`WorktreeTerminalManager.state(for:)`): lazily create
`WorktreeTerminalState`, wire all callbacks, set `socketPath`, and stage `pendingLayoutSnapshot =
loadLayoutSnapshot(worktree.id)` UNLESS a setup script is pending. If a state already exists but has
no tabs and no pending snapshot and doesn't need a setup script, re-stage the snapshot (handles "tabs
were closed, reselect should restore").

**`ensureInitialTab(focusing:)`**: guarded by sticky `hasAttemptedInitialTab` (set true on first call,
**never reset** — intentional so a reselect after `closeAllTabs` doesn't auto-recreate). If a pending
snapshot exists → `restoreFromSnapshot`. Else create one tab (running the setup script if pending).

**`createTab(...)`** (the rich overload): the first tab in a worktree uses
`GHOSTTY_SURFACE_CONTEXT_WINDOW`, later tabs `GHOSTTY_SURFACE_CONTEXT_TAB` (context only affects
ghostty inheritance; in the PTY port it can be dropped or kept as an enum for cwd/font inheritance
rules). Title defaults to `"<worktree.name> <nextTabIndex()>"`. `nextTabIndex()` scans existing tab
titles with that prefix, parses the numeric suffix, returns max+1. Resolves the initial input by
concatenating the optional **setup-script input** then the optional **command input** (each produced
by `BlockingScriptRunner.makeCommandInput`, which trims and appends `"\n"`). Builds one surface, wraps
it in `SplitTree(view:)`, sets it focused, fires `onTabCreated`.

**`runBlockingScript(kind, script)`** → a dedicated, locked, tinted tab that **dies with the app**
(bypasses zmx): see §3.6.

**Closing a tab** (`closeTab`): remove from `blockingScripts`, cleanup its blocking-script temp dir,
clear lingering tracking, `removeTree(for:)` (closes every surface, kills their zmx sessions, fires
`onTabRemoved`), `tabManager.closeTab`, refresh tab-bar visibility, focus the newly-selected tab, emit
task-status, and if the closed tab was a blocking script fire `onBlockingScriptCompleted(kind, nil,
nil)` (cancellation), then `onTabClosed`.

**Closing a surface** (`closeSurfaceAndUpdateTabs`): find the node; if it was the focused pane compute
the next focus target via `focusTargetAfterClosing`; `removing(node)`; close the surface + kill its
zmx session. If the tab is now empty → drop the tree, close the tab, complete any blocking script. Else
update the tree, transfer focus, and enforce the invariant **"a tab with visible leaves always has a
live focused surface"** (fallback to first visible leaf).

**`closeAllSurfaces()`**: close every surface, clear all per-tab maps, fire `onSurfacesClosed(allIDs)`,
complete pending blocking scripts, `tabManager.closeAll()`, and fire `onTabRemoved` for every drained
tab projection. (Used by prune + quit.)

### 3.5 SplitTree algorithms (reimplement exactly)

- **insert** (`Node.inserting(view:at:direction:ratio)`): find the `Path` to the anchor leaf; map
  `NewDirection` → (`splitDirection`, `newViewOnLeft`): left→(horizontal,true), right→(horizontal,
  false), top→(vertical,true), down→(vertical,false). Replace the anchor leaf node with a `split`
  whose children are `(new, anchor)` or `(anchor, new)` per `newViewOnLeft`, ratio default 0.5.
- **remove** (`Node.remove(target)`): post-order; when a split loses one child, it **collapses** to
  the surviving child (promote it). Removing the root entirely yields an empty tree. `removing` also
  clears `zoomed` if the zoomed node was removed.
- **replace** (`replacingNode(at:with:)` via `path(to:)`): structural replace; `replacing(node:with:)`
  also re-points `zoomed` if it equaled the replaced node.
- **resize** (`resizing(node:by pixels:in direction:with bounds:)`): walk up from the node's path to
  the nearest ancestor split **matching the target axis** (top/down→vertical, left/right→horizontal);
  compute the split's pixel bounds via `spatial(within: bounds)`; adjust `ratio` by `±pixels/dimension`
  per `(split.direction, direction)`; **clamp ratio to [0.1, 0.9]**; replace that split; clear zoom.
- **equalize** (`equalize()`): recompute every split's ratio from subtree leaf-weights along its own
  axis: `ratio = leftWeight / (leftWeight + rightWeight)` where weight = leaf count summed only across
  splits of the same direction (cross-axis subtrees count as weight 1).
- **focus navigation**:
  - `.previous`/`.next`: linearize leaves (`leaves()` left→right), find current
    (`leftmostLeaf`/`rightmostLeaf` of the from-node), step with **wraparound**
    (`indexWrapping(before/after:)`).
  - `.spatial(dir)`: compute `spatial()` slots (rectangles), filter slots strictly on the requested
    side (`maxX<=minX` for left, etc.), sort by Euclidean distance between rect origins, pick nearest
    leaf (or descend into nearest split's leftmost/rightmost leaf).
  - `focusTargetAfterClosing(node)`: if the closing node is the leftmost leaf → `.next`, else
    `.previous` (matches Ghostty's macOS controller).
- **zoom**: `settingZoomed(node?)`; `visibleNode = zoomed ?? root`; `visibleLeaves()` = leaves of the
  visible node. Zoom toggling forces the tab bar visible (so the dismiss-zoom button has a home).
- **spatial geometry**: a horizontal split places `left` at `[x, ratio*w]` and `right` at the
  remainder; vertical splits y. (`spatialSlots`). Coordinates are top-left origin in this codebase's
  usage; reproduce the same comparisons so spatial focus matches.

### 3.6 Blocking scripts (`BlockingScriptRunner.swift` + state methods)

A blocking-script tab runs a generated wrapper that emits **OSC 133** framing so the app can detect
command-start and command-finished-with-exit-code, then `exec tail -f /dev/null` to keep a read-only
shell alive for inspection.

**Local launch** (`makeLaunch(script, shellPath, baseDirectoryURL=tmp)`): creates a temp dir
`supacode-blocking-script-<uuid-lowercased>/` (perms **0700**) containing:
- `script` (the trimmed user script + `"\n"`, perms **0600**),
- `shell-path` (the shell path + `"\n"`, perms **0600**),
- `run` (the generated runner, perms **0700**).

The surface's `command` is the **default shell path** and the `initialInput` is
`shellSingleQuoted(runnerURL.path) + "\n"` (it types the runner path into the shell). The runner
(`runnerScript`) is a `/bin/sh` script that:
1. `set -u`; `SUPACODE_EXIT=127`.
2. Installs `trap 'printf "\033]133;D;%d\007" "$SUPACODE_EXIT"' EXIT` and `trap 'exit 127' INT TERM HUP
   QUIT PIPE` (signals route through `exit 127` so the EXIT trap fires exactly once with the right code).
3. `printf '\033]133;C\007'` (command start).
4. Reads the shell path from `shell-path` file; aborts read-only if missing.
5. Runs `"$SHELL" -l <script>`; captures `$?` into `SUPACODE_EXIT`; clears the trap; emits the final
   `\033]133;D;<code>\007`.
6. If interactive (`[ -t 0 ]`), prints a dim "Script finished (exit code: N). Tab is read-only." banner
   and `exec tail -f /dev/null`; else `exit "$SUPACODE_EXIT"`.

`shellSingleQuoted(v)` = POSIX single-quote escaping: `'` → `'"'"'`.

**Remote launch** (`remoteCommand` / `remoteRunnerScript`): for a worktree on a `RemoteHost`, the
surface command is an `ssh -tt <host> …` line built by `SSHCommand.commandLine`, running the same OSC
133 framing on the host (no local temp files; user script rides as `$1`; no zmx wrap so it dies with
the app). The remote runner `cd`s into the remote worktree (aborting if `cd` fails), prints a beta
banner, runs `"$SHELL" -l -c "$1"`.

**State machine** (`WorktreeTerminalState`):
- `runBlockingScript`: resolve command/input/launchDir per host; close any previous tab of the same
  kind first (clearing tracking so no premature completion fires); `createTab(... isBlockingScript:true,
  blockingScriptKind: kind, bypassZmx: true ...)`; record launch dir; mark dirty; emit task status.
- `handleBlockingScriptCommandFinished(tabId, exitCode)` — fired by OSC 133 `D` (command done): remove
  from `blockingScripts`, complete with the exit code.
- `handleBlockingScriptChildExited(tabId, exitCode)` — fired when the shell process exits before the
  command finished (user typed `exit`/Ctrl-D): treat as cancellation (exit code nil). No-op if the
  command already completed (key already removed).
- `completeBlockingScript`: `tabManager.markBlockingScriptCompleted`, **freeze every surface in the
  tab** (`enableReadOnly()`), emit task status, then async fire `onBlockingScriptCompleted(kind,
  exitCode, reportedTabId)` UNLESS a new script of the same kind already started (superseded).
- Stop semantics: `stopRunScripts()` closes all `.run`-kind script tabs (Cmd+.). `stopScript
  (definitionID)` closes one. Closing the tab fires cancellation.

### 3.7 Notifications (bell + desktop + rich OSC 3008)

Surfaces emit notifications three ways; all flow into `notifications: [WorktreeTerminalNotification]`
(newest first, `insert(at: 0)`):
- **Desktop notification** (OSC 9 / OSC 777 → `onDesktopNotification(title, body)` →
  `handleAgentOSCNotification`).
- **Rich/custom notification** (Supacode OSC **3008** "notify" context signal →
  `handleNotifySignal` → `appendHookNotification`).
- (Bell is OSC BEL → `state.bellCount += 1` only; not turned into a `WorktreeTerminalNotification` in
  this subsystem.)

**Dedup window** between an agent's own OSC-9 desktop notification and the richer OSC-3008 one (they
describe the same event, arriving on different channels):
- `oscSuppressionAfterCustom = 0.5s`, `oscHoldWindow = 0.5s` (monotonic clock).
- `appendHookNotification`: record `lastCustomNotificationAt[surface] = now`; cancel any held OSC-9 for
  that surface (custom supersedes it); append.
- `handleAgentOSCNotification`: if a custom notification committed within 0.5s → **drop** (hook-first).
  Else **hold** the OSC-9 for 0.5s via a cancellable task; if a custom one arrives during the hold it
  cancels this; else show it (OSC-9-first).
- `appendNotification`: trim title/body; drop if both empty; if notifications enabled, insert with
  `isRead = isSelected() && isFocusedSurface(surfaceID)` (auto-read when you're already looking at it),
  refresh the surface unseen flag, emit the tab projection, emit notification-state-changed. Always
  fire `onNotificationReceived`.

**Sanitization** (`sanitizeNotificationText(text, max)`): cap length in unicode scalars (title max
**200**, body max **1000**); newline/tab/CR → space; other C0 controls + DEL dropped; trim. Defends
against escape-sequence injection from arbitrary terminal output. Rich notifications gated by
`settingsFile.global.richAgentNotificationsEnabled` (checked AFTER parse so the setting can't be probed
via drop-rate).

Read/dismiss ops: `markAllNotificationsRead`, `markNotificationsRead(forSurfaceID:)`,
`markNotificationRead(id:)`, `dismissNotification(id:)`, `dismissAllNotifications()`. Each updates
per-surface unseen flags, re-emits affected tab projections, and fires `onNotificationIndicatorChanged`.
Focusing a pane (`recordActiveSurface`) auto-marks its surface's notifications read.

`latestUnreadNotificationLocation()` (manager): newest-first across worktrees, **skipping unread whose
surface was closed** (falls through to the next-newest focusable unread).

### 3.8 Focus & occlusion (`applySurfaceActivity`)

`syncFocus(windowIsKey, windowIsVisible)` records window state then `applySurfaceActivity`: for every
surface compute `surfaceActivity(isSurfaceVisibleInTree, isSelectedTab, windowIsVisible, windowIsKey,
focusedSurfaceID, surfaceID)`:
- `isVisible = isSurfaceVisibleInTree && isSelectedTab && windowIsVisible`.
- `isFocused = isVisible && windowIsKey && focusedSurfaceID == surfaceID`.
Then `surface.setOcclusion(isVisible)` (pause rendering when hidden) and
`surface.focusDidChange(isFocused)`. In the Rust/PTY port "occluded" → pause forwarding PTY output to a
hidden xterm.js, and "focused" → route keyboard input. `recordActiveSurface` is the single choke point
for the active pane: sets focus, marks notifications read, updates the tab title from the surface
title, emits focus-changed (deduped).

### 3.9 Per-tab projection + progress (the hot path)

The engine recomputes a `WorktreeTabProjection` on every structural/focus/notification change and only
fires `onTabProjectionChanged` when it differs from the cached value (`lastTabProjections`). Similarly
`onTabProgressDisplayChanged` only on diff (`lastTabProgressDisplays`). `surfaceGeneration` is bumped
when a surface is replaced in place (same UUID, new PTY) so the view rebuilds. Progress source:
**selected tab → focused surface's progress; unselected tab → worst-of-all surfaces** (by `severity`).
`taskStatus` = `.running` if any tab has any surface in a running progress state (SET / INDETERMINATE /
PAUSE / ERROR), else `.idle`.

### 3.10 Restore from snapshot (`restoreFromSnapshot`)

For each `TabSnapshot` (in order): create the tab (context WINDOW for index 0 else TAB), reusing the
persisted tab UUID; apply `customTitle`; create the first surface using `layout.firstLeaf.id` and
`firstLeaf.workingDirectory`; build a `SplitTree(view:)`; then **recursively restore splits**
(`restoreLayoutNode`): a `split` node is rebuilt by splitting the anchor toward `.right` (horizontal)
or `.down` (vertical) at `split.ratio`, restoring the right child's cwd + surface id, then recursing
into both subtrees. Clamp `focusedLeafIndex` and `selectedTabIndex` to valid ranges. Re-derive
per-surface unseen flags (notifications outlive surfaces). Skip the setup script when restoring.

---

## 4. External interactions

### 4.1 Files
- **`~/.supacode/layouts.json`** — read on launch, written incrementally (debounced 1s) and
  synchronously on quit. Encoder: pretty-printed + sorted keys. Reader rotates a corrupt file aside to
  `layouts.json.corrupt-<ISO8601-with-':'→'-'>` and starts fresh; an absent file = fresh start; a
  present-but-unreadable file **aborts** the write (never clobber sibling worktrees). See
  `LayoutsIncrementalWriter` + `LayoutsKey` (the `@Shared(.layouts)` load is read-only; the writer is
  the sole disk writer; `LayoutsKey.save` is a deliberate no-op).
- **Blocking-script temp dirs**: `<TMPDIR>/supacode-blocking-script-<uuid>/{run,script,shell-path}`
  with perms 0700/0600/0600 (dir 0700). Removed on tab close / completion / app teardown.
- `GhosttyRuntime` writes `supacode-defaults.conf` / `supacode-theme.conf` to TMPDIR (ghostty config
  overlay) — macOS/ghostty-only; **not needed** in the PTY port.

### 4.2 Processes / sockets
- Each surface spawns a **child shell** (interactive) or a **command** (script). In Swift this goes
  through libghostty's exec; in Rust it's `portable-pty` spawning a `CommandBuilder`.
- **zmx**: interactive surfaces are wrapped with a `command-wrapper` argv `[zmxExe, "attach",
  "supa-<uuid-lower>"]` (`ZmxAttach.buildWrapperArgv`) so the underlying shell **survives app quit** and
  reattaches on relaunch. Session id = `ZmxSessionID.make` = `"supa-" + uuid.lowercased()`. zmx socket
  dir resolution (`ZmxSocketBudget.socketDir`): `ZMX_DIR` → `$XDG_RUNTIME_DIR/zmx` → `$TMPDIR/zmx-<uid>`
  → `/tmp/zmx-<uid>`. Blocking-script and remote surfaces **bypass zmx**. Orphan zmx sessions are reaped
  at launch/quit (attach-aware: spare sessions with clients>0 or unknown count).
- **Agent hook socket** (`AgentHookSocketServer`): a unix socket the CLI/agents connect to;
  `socketPath` is injected into each surface env as `SUPACODE_SOCKET_PATH`. Delivers CLI deeplinks
  (`onDeeplinkCommand(url, fd)`) and queries (`onQuery(resource, params, fd)`).

### 4.3 Surface launch config (per-surface PTY contract)

`GhosttySurfaceView.init` params (the PTY config to replicate):
`{ id: Uuid, workingDirectory: URL?, command: String?, initialInput: String?,
environmentVariables: [String:String], commandWrapper: [String], disableShellIntegration: Bool,
fontSize: Float32?, context }`.
- `command == nil` → interactive: resolve the user's shell; prepend `commandWrapper` (zmx attach argv).
- `command` set → run that command string (scripts); `disableShellIntegration = bypassZmx`.
- `workingDirectory`: explicit override → inherited-from-source → `worktree.workingDirectory`; **nil for
  remote** (cwd lives on the host).
- `initialInput`: typed into the PTY after spawn (setup-script input + command input, each `trim + "\n"`).

`surfaceEnvironment(tabId, surfaceID)` env keys (merge onto `worktree.scriptEnvironment`):
`SUPACODE_REPO_ID` (percent-encoded repo path), `SUPACODE_WORKTREE_ID` (percent-encoded), `SUPACODE_TAB_ID`
(UUID), `SUPACODE_SURFACE_ID` (UUID), `SUPACODE_SOCKET_PATH` (if set), `ZMX_DIR` (locked to the probed
value), and `PATH` prepended with the bundled CLI `bin` dir. Blocking-script tabs also merge the
`BlockingScriptKind.surfaceEnvironmentVariables` markers.

### 4.4 OSC sequences the PTY port must parse

The Swift side gets these from libghostty actions; the Rust/xterm.js port must parse them itself (xterm.js
addons or a server-side parser on the PTY byte stream):
| OSC | meaning | drives |
|---|---|---|
| 0 / 2 | window/icon title | tab title (`updateTitle`) |
| 7 | cwd report | `pwd` → persisted `workingDirectory` |
| 9;4 | ConEmu progress (state + percent) | tab stripe + busy/task-status |
| 133 ; C / D;code | command start / done+exit | blocking-script completion |
| 9 / 777 | desktop notification (title;body) | `handleAgentOSCNotification` |
| BEL (0x07) | bell | `bellCount` |
| **3008** | Supacode custom: agent presence + rich "notify" | `onContextSignal` → presence/notify (see agent-presence spec) |
| child-exit | shell exited | `handleBlockingScriptChildExited` / surface close |

---

## 5. Recommended Rust mapping

Crate: **`supacode-terminal`** (library), exposed to the UI via Tauri commands + events. Suggested
modules/types:

- `split_tree.rs`: `pub struct SplitTree { root: Option<Node>, zoomed: Option<NodeRef> }`,
  `enum Node { Leaf(Uuid), Split(Box<Split>) }`, `struct Split { direction: Direction, ratio: f64,
  left: Node, right: Node }`, `enum Direction { Horizontal, Vertical }`. Mirror the pure ops:
  `insert`, `remove`, `replace`, `resize`, `equalize`, `set_zoomed`, `focus_target`,
  `focus_target_after_closing`, `leaves`, `visible_leaves`. Keep it a value type (Clone) like Swift.
- `layout_snapshot.rs`: serde types `TerminalLayoutSnapshot`, `TabSnapshot`, `LayoutNode`,
  `SplitSnapshot`, `SurfaceSnapshot`, `SurfaceAgentRecord`, plus `SplitDirection`, `RepositoryColor`.
  **Match the Swift JSON exactly** (the `_0` enum wrapping, optional fields, UUID uppercase, single-value
  enum strings). Recommended: model `LayoutNode` with a manual `Serialize`/`Deserialize` (or an
  intermediate `{"leaf":{"_0":...}}` representation) — serde's default externally-tagged enum does NOT
  produce the `_0` wrapper.
- `tab_manager.rs`: `TerminalTabId(Uuid)`, `TerminalTabItem`, `TerminalTabManager` (ordered `Vec`,
  selection, editing id). Pure, unit-testable.
- `worktree_terminal_state.rs`: `WorktreeTerminalState` owning `trees: HashMap<TerminalTabId, SplitTree>`,
  `surfaces: HashMap<Uuid, Surface>`, focus maps, notifications, blocking scripts, projections. Emits
  domain events (see below) instead of TCA effects.
- `manager.rs`: `WorktreeTerminalManager` (the singleton; behind a Tauri `State`/`Mutex` or an actor
  task). Owns the coalesced event channel and the layout persistence.
- `layout_writer.rs`: `LayoutsIncrementalWriter` — port the read-modify-write-merge actor as a
  `tokio::sync::Mutex`-guarded struct doing atomic temp+rename writes (the `tempfile` crate or write-to-
  `.tmp`-then-`rename`). Per-key merge; `.delete` tombstones; abort on undecodable file; rotate-aside on
  corrupt. Debounce 1s per worktree.
- `blocking_script.rs`: port `makeLaunch` / `runnerScript` / `shellSingleQuoted` / `remoteCommand`. On
  Linux write the temp dir with `std::os::unix::fs::PermissionsExt` (0700/0600). The runner script text
  is shell-portable as-is.
- Surfaces: `surface.rs` — `Surface` owns a `portable_pty::PtyPair`, the child `Box<dyn Child>`, a
  writer handle, and a reader task that pumps bytes to the frontend via Tauri `emit` (e.g. event
  `terminal://surface/<id>/data`) and parses the OSC sequences in §4.4. Input from xterm.js arrives via
  a Tauri command `pty_write(surface_id, bytes)`; resize via `pty_resize(surface_id, cols, rows)`.

Domain events (replace the `TerminalClient.Event` stream — port the **coalescing** semantics): a
latest-wins channel keyed by `CoalesceKey` (worktreeProjection / tabProjection / tabProgress / taskStatus
/ focus / notificationIndicator / hasAnySurface) where an identical repeat is dropped; lifecycle events
(tabCreated/closed/removed, notificationReceived, blockingScriptCompleted, worktreeStateTornDown, …) are
never dropped. Keep the pre-subscriber buffer (cap 1024) + live buffer (cap 2048) bounds, the teardown
key-invalidation, and the on-subscribe replay (seed projections + progress for existing tabs). These are
correctness-bearing (they prevent phantom-tab resurrection), not just perf.

Crates: `portable-pty` (PTY), `serde`/`serde_json` (persistence), `uuid` (uppercase via
`Uuid::to_string().to_uppercase()` or a custom serializer), `tokio` (async tasks/debounce),
`tempfile` (atomic writes), `notify-rust`/native or Tauri notification plugin (desktop notifications),
`vte` or xterm.js addons (OSC parsing). LLM/agent work uses `rig` (separate spec).

---

## 6. Risks / Linux-vs-macOS differences / redesign notes

1. **`LayoutNode` JSON `_0` wrapping is a silent trap.** Swift's synthesized enum Codable emits
   `{"leaf":{"_0":{…}}}` / `{"split":{"_0":{…}}}`. serde's default enum reprs do NOT match. You MUST
   hand-roll (de)serialization or use an intermediate representation, and round-trip-test against a real
   Swift-produced `layouts.json`. Same applies to UUID **uppercase** casing and `SplitDirection`/
   `RepositoryColor` single-string encodings. If cross-build compatibility isn't required (pure-Rust
   app), you may pick any stable shape — but document the break.
2. **libghostty is gone.** Everything in `GhosttyRuntime`/`GhosttySurfaceState`/`GhosttySurfaceBridge`
   that is rendering/config/clipboard/key-table/Metal is dropped. The **logical** surface model survives,
   but you now own OSC parsing (title/cwd/progress/133/bell/notification/3008) yourself. Budget real work
   for OSC 133 command tracking and the custom OSC 3008 presence/notify protocol (agent-presence spec).
3. **zmx session survival.** zmx is a Linux/Unix tool, so the "shell survives app quit + reattach"
   feature CAN be kept, but it's optional complexity. Decide early: (a) drop persistence-across-quit
   (simplest — surfaces die with the app, layouts still restore the tree shape + cwd), or (b) port the
   full zmx wrapper + orphan reaper + unexpected-exit-reattach logic (`handleUnexpectedZmxClose`,
   `replaceUnexpectedZmxSurface`, `reapOrphanSessions`, `terminateAllSessions`). The socket-path budget
   (`ZmxSocketBudget`, `sun_path` 104) is identical on Linux. If you drop zmx, `usesZmx` is always false
   and the reattach path is dead code you can omit.
4. **`@MainActor` everywhere.** The Swift engine assumes single-threaded main-actor execution. In Rust,
   put `WorktreeTerminalManager`/`WorktreeTerminalState` behind a single owner (an actor task or a
   `Mutex`), and run PTY reader pumps on separate tasks that send messages in — do not share the state
   across threads with fine-grained locks, or the careful coalescing/dedup invariants will race.
5. **File permissions / atomic writes.** `setAttributes(.posixPermissions)` → Rust
   `std::os::unix::fs::PermissionsExt`. Swift's `Data.write(.atomic)` and the layout writer's temp+rename
   must be reproduced (write to a sibling temp file, fsync, `rename`) to keep the on-quit write tear-free.
6. **Inherited cwd/font from a source surface** (`ghostty_surface_inherited_config`) has no PTY
   equivalent. Approximate: inherit cwd by tracking each surface's last OSC-7 `pwd`; drop font
   inheritance (or store a per-window remembered font size in settings, mirroring `rememberedZoomFontSize`
   in `appStorage` key `terminalRememberedFontSize`).
7. **OSC 3008 is a Supacode-proprietary protocol** (`AgentPresenceOSC`), not standard. It carries agent
   presence + rich notifications and feeds the badge/notification systems. It is detailed in the
   agent-presence porting spec; this subsystem only routes it (`handleContextSignal` →
   presence/notify) and enforces the OSC-9-vs-custom dedup window.
8. **Coalescing buffers are correctness, not perf.** The `recentlyRemovedTabIDs` FIFO (cap 128), the
   `invalidatedCoalesceKeys` teardown purge, and the on-resubscribe replay all prevent phantom-tab
   resurrection when a snapshot restore reuses persisted tab UUIDs. Port them faithfully; dropping them
   reintroduces ghost tabs.
9. **Remote (ssh) worktrees** change the launch shape (no local cwd, ssh command line, no zmx wrap for
   blocking scripts). If the Rust port targets local-only first, gate the `worktree.host` branches behind
   a feature and stub `RemoteHost`/`SSHCommand`.
