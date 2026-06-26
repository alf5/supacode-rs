# Porting Spec 11 — App Root Wiring & Window / Menu Structure

Source root: `/home/alfred/delme/supacode`
Primary Swift files read for this spec:
- `supacode/App/supacodeApp.swift` (`@main` scene, `SupacodeAppDelegate`)
- `supacode/App/ContentView.swift` (split-view shell)
- `supacode/Features/App/Reducer/AppFeature.swift` (root TCA reducer, ~2150 LOC)
- `supacode/Features/App/Reducer/DeeplinkInputConfirmationFeature.swift`
- `supacode/Features/App/Models/WorktreeMenuSnapshot.swift`
- `supacode/Commands/{Sidebar,Terminal,Worktree,Window,Update}Commands.swift`
- `supacode/App/{WindowID,WindowSurfacing,WindowTabbingDisabler,WindowTitle,CommandKeyObserver,GhosttyColorSchemeSyncView,AppCrashReporting,AppTelemetry}.swift`
- `supacode/App/Models/FocusedAction.swift`
- `supacode/Domain/Deeplink.swift`, `supacode/Domain/SplitDirection.swift`
- `SupacodeSettingsShared/App/{AppShortcuts,AppShortcutOverride}.swift`
- `SupacodeSettingsShared/Domain/{ActionSource,AutomatedActionPolicy,OpenWorktreeAction}.swift`
- `SupacodeSettingsShared/Support/SupacodePaths.swift`
- `supacode/Features/Settings/Views/SettingsOpenBridge.swift`, `supacode/App/DeeplinkReferenceView.swift` (window bridges)

---

## 1. Purpose & responsibilities

This subsystem is the **application shell**: it owns process startup, the root domain state composition (`AppFeature` aggregates every child feature), the four top-level windows, the entire macOS menu-bar command tree, and the cross-cutting "glue" actions (deeplinks, quit confirmation, scene-phase lifecycle, agent-presence persistence triggers, notification dock/sound dispatch). In TCA terms it is the parent reducer whose `body` scopes into `repositories`, `settings`, `updates`, `commandPalette`, `terminals`, `agentPresence`, plus an `@Presents` alert and an `@Presents` deeplink-confirmation child. In the Rust/Tauri/Leptos port it becomes (a) the Tauri `Builder` setup + app-wide `AppState`, (b) the Tauri menu definition + menu-event handler, and (c) the Leptos top-level component that lays out sidebar + detail and hosts dialogs/overlays.

---

## 2. Data types

> Convention: Swift `Worktree.ID` and `Repository.ID` are string newtypes (`WorktreeID(String)`, `Repository.ID == String`-backed). In Rust model them as `WorktreeId(String)` / `RepositoryId(String)`. `UUID` → `uuid::Uuid`. `Int32` socket FDs → `RawFd` (Linux `std::os::fd::RawFd`). `URL` → `url::Url` for `supacode://` deeplinks and a `PathBuf` for file URLs.

### 2.1 `AppFeature.State` (root domain state)

Defined in `AppFeature.swift`. Not directly persisted as a unit, but several fields mirror persisted slices. Fields, in declaration order:

| Swift field | Type | Rust type | Default | Notes |
|---|---|---|---|---|
| `agentPresence` | `AgentPresenceFeature.State` | child state struct | `.init()` | agent badge/liveness substate (separate spec) |
| `repositories` | `RepositoriesFeature.State` | child state | injected | sidebar/worktree substate (separate spec) |
| `settings` | `SettingsFeature.State` | child state | injected | wraps `GlobalSettings` (settings spec) |
| `updates` | `UpdatesFeature.State` | child state | `.init()` | Sparkle/updater substate |
| `commandPalette` | `CommandPaletteFeature.State` | child state | `.init()` | ⌘P palette substate |
| `terminals` | `TerminalsFeature.State` | child state | `.init()` | per-tab terminal feature collection |
| `openActionSelection` | `OpenWorktreeAction` | enum (see 2.13) | `.finder` | which app the "Open" toolbar/menu uses for the selected worktree |
| `repoScripts` | `[ScriptDefinition]` | `Vec<ScriptDefinition>` | `[]` | scripts from the selected worktree's repo `supacode.json` |
| `globalScripts` | `[ScriptDefinition]` | `Vec<ScriptDefinition>` | seeded from settings | user global scripts |
| `notificationIndicatorCount` | `Int` | `u32` | `0` | total unread terminal notifications (drives "Jump to Latest Unread" enable + badge) |
| `hasAnyTerminalSurface` | `Bool` | `bool` | `false` | app-wide "any PTY open" flag; gates "Terminate All Sessions" |
| `lastKnownSystemNotificationsEnabled` | `Bool` | `bool` | from settings | edge-detects OFF→ON to trigger permission request |
| `lastKnownAgentPresenceBadgesEnabled` | `Bool` | `bool` | from settings | edge-detects badge toggle to re-fan-out |
| `pendingDeeplinks` | `[Deeplink]` | `Vec<Deeplink>` | `[]` | deeplinks parsed before initial load completes |
| `isDeeplinkReferenceRequested` | `Bool` | `bool` | `false` | one-shot flag to open the Deeplink Reference window |
| `worktreeMenuSnapshot` | `WorktreeMenuSnapshot` | struct (2.4) | `.init()` then warmed | frozen view of everything the Worktrees menu reads |
| `alert` | `@Presents AlertState<Alert>?` | `Option<AppAlert>` | `nil` | app-level alert dialog |
| `deeplinkInputConfirmation` | `@Presents DeeplinkInputConfirmationFeature.State?` | `Option<DeeplinkInputConfirmation>` | `nil` | the deeplink "run this command?" sheet |

`init(repositories:settings:)` seeds `lastKnown*` from settings, copies `settings.globalScripts` into `globalScripts`, and warms `worktreeMenuSnapshot = computeWorktreeMenuSnapshot()`.

Computed helpers (port as methods on `AppState`):
- `allScripts` → `ScriptDefinition::merged(repo: repoScripts, global: globalScripts)` (repo wins on ID collision).
- `resolveScript(id)` → first in `allScripts` with that id, else `None`.
- `primaryScript` → `allScripts.primaryScript` (the toolbar's default script).
- `runningScriptIDs` → set of running script ids for the **selected** worktree (`repositories.selectedWorktreeSlice?.runningScripts.ids`).
- `hasRunningRunScript` → any `.run`-kind script running in selected worktree.

### 2.2 `AppFeature.Action` (root action surface)

This is the command/event surface. Port each as either a Tauri command (user-initiated) or an internal event. Full list (group → meaning):

Child passthroughs: `agentPresence(_)`, `terminals(_)`, `repositories(_)`, `settings(_)`, `updates(_)`, `commandPalette(_)`.

Lifecycle / scene: `appLaunched`, `scenePhaseChanged(ScenePhase)`.

Worktree/menu intents: `openActionSelectionChanged(OpenWorktreeAction)`, `worktreeSettingsLoaded(RepositorySettings, worktreeID)`, `openSelectedWorktree`, `revealInFinder`, `openWorktree(OpenWorktreeAction)`, `openWorktreeFailed(OpenActionError)`, `newTerminal`, `splitTerminal(TerminalSplitMenuDirection)`, `jumpToLatestUnread`, `runScript`, `runNamedScript(ScriptDefinition)`, `stopScript(ScriptDefinition)`, `stopRunScripts`, `closeTab`, `closeSurface`, `startSearch`, `searchSelection`, `navigateSearchNext`, `navigateSearchPrevious`, `endSearch`.

Quit/terminate: `requestQuit`, `requestTerminateAllTerminalSessions`.

Notifications: `systemNotificationsPermissionFailed(errorMessage: String?)`.

Deeplinks: `deeplinkReceived(URL, source: ActionSource = .urlScheme, responseFD: Int32? = nil)`, `deeplink(Deeplink, source, responseFD)`, `deeplinkReferenceOpened`.

Presentation: `alert(PresentationAction<Alert>)`, `deeplinkInputConfirmation(PresentationAction<DeeplinkInputConfirmationFeature.Action>)`.

Terminal manager events (inbound stream): `terminalEvent(TerminalClient.Event)`.

### 2.3 `AppFeature.Alert` enum
```
enum Alert { dismiss, confirmQuit, confirmQuitAndTerminate, confirmTerminateAllTerminalSessions }
```
Rust: `enum AppAlertButton { Dismiss, ConfirmQuit, ConfirmQuitAndTerminate, ConfirmTerminateAll }`. Not persisted. Model the alert itself as an `AppAlert { title, message, buttons: Vec<AlertButton> }` Leptos-side struct.

### 2.4 `WorktreeMenuSnapshot` (menu re-render gate) — `WorktreeMenuSnapshot.swift`
Frozen, `Equatable` projection of every primitive the Worktrees menu body reads. Fields + defaults:

| Field | Type | Default |
|---|---|---|
| `shortcutOverrides` | `[AppShortcutID: AppShortcutOverride]` | `[:]` |
| `githubIntegrationEnabled` | `Bool` | `true` |
| `canCreateWorktree` | `Bool` | `false` |
| `canNavigateBackward` | `Bool` | `false` |
| `canNavigateForward` | `Bool` | `false` |
| `isInitialLoadComplete` | `Bool` | `false` |
| `selectedPullRequestURL` | `URL?` | `nil` |
| `notificationIndicatorCount` | `Int` | `0` |

`computeWorktreeMenuSnapshot()` builds it from `settings.shortcutOverrides`, `settings.githubIntegrationEnabled`, `repositories.{canCreateWorktree, canNavigateWorktreeHistoryBackward, canNavigateWorktreeHistoryForward, isInitialLoadComplete}`, `repositories.selectedWorktreeSlice?.pullRequest?.url`, and `notificationIndicatorCount`. `recomputeWorktreeMenuSnapshotIfChanged()` diffs against the cached value and only writes on change. **In Rust this is a derived Leptos `Memo`** — the perf hack (`affectsWorktreeMenuSnapshot` gate, see 2.5) is unnecessary because signals already diff; just build a `Memo<WorktreeMenuSnapshot>` from the relevant signals.

### 2.5 `affectsWorktreeMenuSnapshot` gate
`AppFeature.Action.affectsWorktreeMenuSnapshot: Bool` is an exhaustive switch deciding whether to recompute the snapshot. Returns `true` only for: `repositories(inner)` where `inner.cacheInvalidations` is non-empty, any `settings(_)`, and `terminalEvent(.notificationIndicatorChanged)`. Everything else (`agentPresence`, `terminals`, `commandPalette`, `updates`, all lifecycle actions, other terminal events) returns `false`. **Port note:** this is purely a TCA/AppKit optimization to avoid rebuilding `NSMenu` during "agent storms" (#289). Do not replicate; rely on reactive memo diffing.

### 2.6 `FocusedAction<Input>` — `FocusedAction.swift`
Equatable wrapper around a `(Input) -> Void` closure with `isEnabled: Bool` and `token: AnyHashable?`. Equality compares `isEnabled` + `token` only. Purpose: keep SwiftUI `focusedSceneValue`/`focusedValue` stable so AppKit doesn't rebuild the menu on every body run. **Port note:** This is a SwiftUI-menu-identity workaround with no Rust equivalent. In Tauri, menu items are static; their enabled state is set imperatively (`MenuItem::set_enabled`) or recomputed when relevant state changes. The set of focused-value keys (below) maps to **menu-item enable flags** computed from `AppState`:
`toggleLeftSidebarAction`, `revealInSidebarAction`, `newTerminalAction`, `splitTerminalAction(TerminalSplitMenuDirection)`, `closeSurfaceAction`, `closeTabAction`, `terminateAllTerminalSessionsAction`, `startSearchAction`, `searchSelectionAction`, `navigateSearchNextAction`, `navigateSearchPreviousAction`, `endSearchAction`, `openSelectedWorktreeAction`, `revealInFinderAction`, `openActionSelection: OpenWorktreeAction`, `confirmWorktreeAction`, `archiveWorktreeAction`, `deleteWorktreeAction`, `runScriptAction`, `stopRunScriptAction`. (These are "focused" because they depend on which surface/worktree is active — see Risks.)

### 2.7 `WindowID` — `WindowID.swift`
String constants for the four scenes: `main = "main"`, `settings = "settings"`, `deeplinkReference = "deeplink-reference"`, `cliReference = "cli-reference"`. Rust: `const` strings used as Tauri `WebviewWindow` labels.

### 2.8 `DeeplinkInputConfirmationFeature` — `DeeplinkInputConfirmationFeature.swift`
The "are you sure you want to run this?" sheet. `State` (Equatable):

| Field | Type | Notes |
|---|---|---|
| `worktreeID` | `Worktree.ID` | target |
| `worktreeName` | `String` | display |
| `repositoryName` | `String?` | display |
| `message` | `DeeplinkConfirmationMessage` | see below |
| `action` | `Deeplink.WorktreeAction` | the action to run on confirm |
| `alwaysAllow` | `Bool = false` | bound checkbox; on confirm sets policy `.always` |
| `responseFD` | `Int32?` | socket client FD to answer if request came via CLI socket |

`DeeplinkConfirmationMessage`: `enum { command(String), confirmation(String) }` — `.command` is a literal terminal command to be run; `.confirmation` is a destructive-action prompt. `.text` returns the associated string either way. Actions: `binding`, `runTapped` → `delegate(.confirm(worktreeID, action, alwaysAllow))`, `cancelTapped` → `delegate(.cancel)`. Rust: a Leptos modal component + `DeeplinkConfirmation` struct; "run"/"cancel" call Tauri commands that resume the pending deeplink.

### 2.9 `Deeplink` — `Domain/Deeplink.swift` (parsed `supacode://` URL)
This is the protocol contract for the URL scheme and CLI socket. `enum Deeplink`:
- `open`
- `help`
- `worktree(id: Worktree.ID, action: WorktreeAction)`
- `repoOpen(path: URL)`
- `repoWorktreeNew(repositoryID, branch: String?, baseRef: String?, fetchOrigin: Bool, worktreeName: String?, worktreePath: String?)`
- `settings(section: DeeplinkSettingsSection?)`
- `settingsRepo(repositoryID)`
- `settingsRepoScripts(repositoryID)`

`Deeplink.WorktreeAction`:
`select`, `run`, `stop`, `runScript(scriptID: UUID)`, `stopScript(scriptID: UUID)`, `archive`, `unarchive`, `delete`, `pin`, `unpin`, `tab(tabID: UUID)`, `tabNew(input: String?, id: UUID?)`, `tabDestroy(tabID: UUID)`, `surface(tabID: UUID, surfaceID: UUID, input: String?)`, `surfaceSplit(tabID, surfaceID, direction: SplitDirection, input: String?, id: UUID?)`, `surfaceDestroy(tabID, surfaceID)`.

`Deeplink.DeeplinkSettingsSection: String` raw values: `general, notifications, worktrees, developer, shortcuts, scripts, updates, github`.

The actual URL parser is `DeeplinkClient.parse(url)` (a separate Clients spec); this subsystem only consumes the parsed value. Notification-tap deeplinks are *built* here — see `surfaceDeeplinkURL` (3.7).

### 2.10 `ActionSource` — `ActionSource.swift`
`enum ActionSource { urlScheme, socket }`. Carried through `deeplinkReceived`/`deeplink` to decide confirmation bypass.

### 2.11 `AutomatedActionPolicy` — `AutomatedActionPolicy.swift` (**persisted in settings.json**)
`enum: String, Codable, CaseIterable { always, cliOnly, deeplinksOnly, never }`. JSON raw strings exactly as written. `displayName`: Always / CLI Only / Deeplinks Only / Never. `allowsBypass(from source) -> Bool`:
- `always` → true
- `cliOnly` → true iff `source == .socket`
- `deeplinksOnly` → true iff `source == .urlScheme`
- `never` → false

### 2.12 `AppShortcutID` / `AppShortcut` / `AppShortcutOverride` (**override persisted in settings.json**)

**`AppShortcutID`** (`AppShortcuts.swift`) — compile-time shortcut identity. Cases: `commandPalette, openSettings, checkForUpdates, showMainWindow, toggleLeftSidebar, revealInSidebar, newWorktree, refreshWorktrees, archivedWorktrees, archiveWorktree, deleteWorktree, confirmWorktreeAction, selectNextWorktree, selectPreviousWorktree, worktreeHistoryBack, worktreeHistoryForward, selectWorktree(Int), openWorktree, revealInFinder, openRepository, addRemoteRepository, openPullRequest, copyPath, runScript, stopRunScript, jumpToLatestUnread`.
- **Stable JSON key** per id is its camelCase name; the parametric `selectWorktree(n)` serializes as `"selectWorktree\(n)"` (e.g. `selectWorktree1`). Legacy alias: `"openFinder"` decodes to `.openWorktree`. These keys are the dictionary keys of `shortcutOverrides`.
- `displayName` strings are listed in the file; `selectWorktree(index)` shows `"Select Worktree \(index == 0 ? 10 : index)"`.

**`AppShortcut`** (the default binding definition) holds `id`, `keyEquivalent`, `modifiers: EventModifiers`, internal `keyCode: UInt16?`, and `ghosttyKeyName`. Important methods: `effective(from overrides) -> AppShortcut?` (nil when user disabled it), `display`/`displaySymbols` (layout-aware glyphs like `⌘⇧P`), `ghosttyKeybind`, `ghosttyUnbindArgument` (`"--keybind=<chord>=unbind"`).

**Registry `AppShortcuts`** — default bindings (key + modifiers). Reproduce exactly for menu accelerators:

| id | default | id | default |
|---|---|---|---|
| commandPalette | ⌘P | openSettings | ⌘, |
| checkForUpdates | ⌘U | showMainWindow | ⌘⇧0 |
| toggleLeftSidebar | ⌘[ | revealInSidebar | ⌘⇧E |
| newWorktree | ⌘N | refreshWorktrees | ⌘⇧R |
| archivedWorktrees | ⌘⌃A | archiveWorktree | ⌘⌫ (Delete) |
| deleteWorktree | ⌘⇧⌫ | confirmWorktreeAction | ⌘↩ |
| selectNextWorktree | ⌘⌃↓ | selectPreviousWorktree | ⌘⌃↑ |
| worktreeHistoryBack | ⌘⌃← | worktreeHistoryForward | ⌘⌃→ |
| selectWorktree1..9 | ⌃1..⌃9 | openWorktree | ⌘O |
| revealInFinder | ⌘⌥R | openRepository | ⌘⇧O |
| addRemoteRepository | ⌘⇧K | openPullRequest | ⌘⌃G |
| copyPath | ⌘⇧C | runScript | ⌘R |
| stopRunScript | ⌘. | jumpToLatestUnread | ⌘⇧U |

`worktreeSelection` = `[selectWorktree1 … selectWorktree9]` (9 entries; the menu iterates `0..<count`). `groups` partition shortcuts into categories `general/sidebar/worktrees/worktreeSelection/actions` (used by the Settings shortcuts editor, separate spec). Note: there is no `selectWorktree0` default — slot 0 maps to "Select Worktree 10" only via overrides.

**`AppShortcutOverride`** (`AppShortcutOverride.swift`, **persisted**):
```
struct AppShortcutOverride: Codable, Equatable, Hashable {
  keyCode: UInt16
  modifiers: ModifierFlags   // OptionSet<Int>
  isEnabled: Bool = true
}
```
JSON shape (synthesized Codable): `{"keyCode": <u16>, "modifiers": {"rawValue": <int>}, "isEnabled": <bool>}`. `ModifierFlags` bits: command `1<<0`, option `1<<1`, control `1<<2`, shift `1<<3`. `disabled` sentinel = `{keyCode:0, modifiers:[], isEnabled:false}`. `shortcutOverrides` overall = `{ "<stableKey>": {override...}, ... }`.

`ghosttyKeybind` formatting: modifiers joined `ctrl+alt+shift+super` (note the order and `super` for ⌘) then key name. `ghosttyKeyName`: arrows → `arrow_left/right/up/down`, return/escape/backspace/tab/space spelled out, else lowercased layout char or `0x%02x`. Display glyph order for symbols: `⌘ ⇧ ⌥ ⌃` then key.

> **macOS-specific machinery to drop/replace:** `AppShortcutOverride` resolves characters via Carbon `UCKeyTranslate`/TIS input-source APIs and reads `com.apple.symbolichotkeys` for reserved-shortcut conflict detection. On Linux none of this exists. Port `keyCode` to a portable physical-key identifier (e.g. a `KeyCode` enum or W3C `KeyboardEvent.code` string from the web layer) and derive display glyphs from a static table. Keep the persisted JSON field names if you want settings.json cross-compat; otherwise redesign (see Risks).

### 2.13 `OpenWorktreeAction` — `OpenWorktreeAction.swift` (referenced by Open menu)
`enum OpenWorktreeAction: CaseIterable` with ~30 cases (`finder`, `editor`, plus editors/terminals/git-clients: `cursor, zed, zedPreview, vscode, windsurf, vscodeInsiders, vscodium, androidStudio, goland, intellij, webstorm, pycharm, rubymine, rustrover, antigravity, xcode, ghostty, wezterm, alacritty, kitty, warp, terminal, githubDesktop, sourcetree, fork, gitkraken, sublimeMerge, smartgit, gitup`). Key members the menu/app-root use:
- `settingsID: String` (stable id persisted in repo `supacode.json` `openActionID`; e.g. `"finder"`, `"vscode"`, `"sublime-merge"`, `"zed-preview"`). `automaticSettingsID = "auto"`.
- `title` / `labelTitle` (menu shows `"Open in \(labelTitle)"`).
- `isInstalled` (macOS: `NSWorkspace.urlForApplication(withBundleIdentifier:)`).
- `availableSelection(_)`, `preferredDefault()`, `fromSettingsID(_:defaultEditorID:)`, `normalizedDefaultEditorID(_)`.
- `bundleIdentifier`, `openTargets`, `openBehaviors` (how to actually launch — Workspace spec).

This whole type is **deeply macOS-coupled** (bundle ids, `NSWorkspace`, `.app` icons). On Linux it must be redesigned around `.desktop` entries / `xdg-open` / explicit binaries. For the app-root menu the only required behavior is: render "Open in <labelTitle>" and dispatch `openWorktree(action)`. Treat full reimplementation as the Workspace subsystem's job.

### 2.14 `TerminalSplitMenuDirection` & `SplitDirection` — `SplitDirection.swift`
`TerminalSplitMenuDirection: CaseIterable { right, left, down, up }` with `ghosttyBinding` (`"new_split:right"` etc.), `systemImage` (SF Symbol — replace with web icon), `title` (tab-bar short) and `menuBarTitle` (`"Split Terminal Right"` …). The File menu iterates `allCases` (right, left, down, up). `SplitDirection: { horizontal, vertical }` with custom single-value-string Codable (`"horizontal"`/`"vertical"`; also parses `"h"`/`"v"`), used inside deeplink `surfaceSplit`.

### 2.15 `HotkeyWorktreeSlot` — `WorktreeCommands.swift`
`struct { id: Worktree.ID, name: String, repositoryID, repositoryName: String }`, Equatable/Hashable/Identifiable/Sendable. A stable projection used by the sidebar's slot→row resolution (carried for label rendering). Port as a plain struct in the repositories/sidebar crate.

### 2.16 `QuitConfirmationContext` — `AppFeature.swift`
`struct { terminateOnQuit: Bool, hasBlockingScripts: Bool }` deriving the quit-alert `primaryLabel`, optional `destructiveLabel`, and `message` from the 2×2 matrix. Reproduce the exact strings (see 3.4).

### 2.17 Telemetry / crash config — `AppCrashReporting.swift`, `AppTelemetry.swift`
- `AppCrashReporting.Configuration { dsn: String }` from Info.plist `SentryDSN`; enabled iff `settings.crashReportsEnabled && !debug`; starts Sentry with `tracesSampleRate=1.0`, `enableAppHangTracking=false`. Disabled entirely under `#if DEBUG`.
- `AppTelemetry.Configuration { apiKey, host }` from Info.plist `PostHogAPIKey`/`PostHogHost`; enabled iff `settings.analyticsEnabled && !debug`; PostHog `enableSwizzling=false`, `identify(hardwareUUID)`. Disabled under DEBUG.
Both read trimmed, non-empty plist strings. Port: read from a build-time config / env; gate on the same settings flags. `AnalyticsClient.capture(event, props)` is called throughout the reducer (events listed in 3.8) — make it a `trait AnalyticsClient`.

---

## 3. Key behaviors / algorithms / invariants

### 3.1 Launch sequence (`SupacodeApp.init` + `SupacodeAppDelegate`)
Order matters; reproduce as Tauri `setup()` steps:
1. `NSWindow.allowsAutomaticWindowTabbing = false`; set tooltip delays (macOS-only; skip).
2. **Sidebar persistence migration** (idempotent, gated on `sidebar.json` existing AND `schemaVersion >= 1`): `SidebarPersistenceMigrator.backupBeforeRemoteIdentityMigration()` snapshots `settings.json` + `sidebar.json`; `captureLegacyRemoteRoots()` captures retired `global.remoteRepositories`; if not `.unreadable`, run `migrateIfNeeded()` then `migrateRemoteIdentityIfNeeded(capturedLegacy:)`. (Migration logic = sidebar/repositories spec; app-root just sequences it before any state hydration.)
3. Load `@Shared(.settingsFile)`; `initialSettings = settingsFile.global`.
4. `AppCrashReporting.setup` + `AppTelemetry.setup` (see 2.17).
5. Set env `GHOSTTY_RESOURCES_DIR` to bundled `ghostty` resources; build `GhosttyCLI.argv` from `settingsFile.global.shortcutOverrides` via `AppShortcuts.ghosttyCLIKeybindArguments(from:)`; `ghostty_init`. **(Replace: PTY init; no libghostty. The keybind-unbind argv exists so app shortcuts don't get swallowed by the terminal — in xterm.js you instead intercept these chords in the web layer before xterm handles them.)**
6. Construct managers: `GhosttyRuntime`, `GhosttyShortcutManager`, `WorktreeTerminalManager` (with `saveLayoutSnapshot`/`loadLayoutSnapshot` closures bound to `@Shared(.layouts)`), `WorktreeInfoWatcherManager`, `CommandKeyObserver`.
7. Build the `AppFeature` store (`makeStore`) injecting dependencies (TerminalClient, WorktreeInfoWatcherClient, ArchivedWorktreeDatesClient, live `ContinuousClock`). Wire `appDelegate.appStore`/`terminalManager`. Set `terminalManager.currentAgentsBySurface = { appStore.state.agentPresence.agentsBySurface() }`.
8. `configureSocketHandlers`: set `terminalManager.onDeeplinkCommand` → `store.send(.deeplinkReceived(url, source:.socket, responseFD:))`; set `onQuery` → `handleQuery(...)`; **dispatch `store.send(.agentPresence(.start))`** here (not in `.appLaunched`) so unit tests don't spin the liveness timer.

`SupacodeAppDelegate`:
- `applicationDidFinishLaunching`: register `ApplePressAndHoldEnabled=false` (key-repeat in terminal), `NSColorPanel.shared.isRestorable=false`, then **`appStore.send(.appLaunched)`**.
- `appStore` didSet: **replay buffered deeplinks** that arrived pre-store, and install `setSystemNotificationTapHandler { url in appStore.send(.deeplinkReceived(url)) }` so notification taps follow the same path as URL deeplinks.
- `application(_:open:)`: if store not ready, **buffer** URLs; else send `.deeplinkReceived` per URL.
- `applicationDidBecomeActive`: if no visible non-`NSPanel` main window, call `surfaceMainWindow()`.
- `applicationShouldHandleReopen`: surface main window when none visible.
- `applicationShouldTerminateAfterLastWindowClosed` → **false** (closing the window hides it, app stays alive — see `WindowTabbingDisabler.windowShouldClose` which `orderOut`s instead of closing).
- `applicationWillTerminate`: `terminalManager.cancelPendingLayoutSaves()`, then `saveAllLayoutSnapshots(agentsBySurface:)` (embeds agent records so badges survive relaunch), then `rememberSelectedWorktreeZoomOnQuit()`.

### 3.2 `.appLaunched` effect (subscriptions)
Merges: `.send(.repositories(.task))`, `.send(.settings(.task))`, clear dock badge, **subscribe to `terminalClient.events()`** forwarding each to `.terminalEvent`, **subscribe to `worktreeInfoWatcher.events()`** forwarding to `.repositories(.worktreeInfoEvent)`, and an **orphan-reap + agent-restore** step: read `@SharedReader(.layouts)`, compute known surface ids, `AgentPresenceFeature.stageRestore(fromLayouts:)`, `terminalClient.reapOrphanSessions(known)`, then `.agentPresence(.restoreFromSnapshot(staged:))`. Port the two event subscriptions as Tauri event listeners (PTY stream + worktree-info watcher) feeding the central reducer/state.

### 3.3 Scene phase (`scenePhaseChanged`) — port to Tauri window focus/blur + visibility
- `.active`: analytics `app_activated`; refresh worktrees; `settings(.refreshAgentIntegrationStates)`; start a **30s periodic `refreshWorktrees` loop** cancellable id `app.periodicRefresh`.
- `.background`: snapshot `agentsBySurface`, cancel periodic refresh, and **debounced (1s) layout save** (`terminalClient.saveLayoutsWithAgents`) cancellable id `app.backgroundPersist`. Coalesces rapid Cmd+Tab churn.
- `.inactive`/default: cancel periodic refresh.

Also: `agentPresence.delegate.surfacesChanged` triggers a **1s-debounced** layout save (cancel id `app.agentPresencePersist`) plus the agent fan-out (3.6).

### 3.4 Quit flow
`requestQuit`: choose confirmation by `settings.confirmQuitMode` (`never` → no confirm, `always` → confirm, `auto` → confirm iff `hasActiveWorkBlockingQuit`). `hasActiveWorkBlockingQuit` = `terminalClient.hasInflightBlockingScripts()` OR any sidebar item with `lifecycle.isTerminating || lifecycle == .pending`, non-empty `runningScripts`, or any agent whose `activity != .idle`. If confirmation needed, set `alert = quitConfirmationAlert(terminateOnQuit: settings.terminateSessionsOnQuit, hasBlockingScripts:)` and surface the main window (so the alert has an anchor). Else `quitEffect(terminateSessions: settings.terminateSessionsOnQuit)`.

`quitConfirmationAlert` (Cancel is **default/cancel** so mashing Enter never quits). Buttons: Cancel; primary `confirmQuit`; optional destructive `confirmQuitAndTerminate` (only when `!terminateOnQuit`). Labels/messages from `QuitConfirmationContext` 2×2 matrix (`terminateOnQuit`, `hasBlockingScripts`):
- primary labels: `(false,false)` "Quit"; `(false,true)` "Quit and Stop Scripts"; `(true,false)` "Quit and Terminate Sessions"; `(true,true)` "Quit and Stop Everything".
- destructive label (only if `!terminateOnQuit`): `hasBlockingScripts ? "Quit and Stop Everything" : "Quit and Terminate Sessions"`.
- messages: reproduce the four strings verbatim from `QuitConfirmationContext.message`.

`quitEffect`: analytics `app_quit {terminate_sessions}`, drain any pending socket `responseFD` with "Supacode is quitting.", then (if `terminateSessions`) `await terminalClient.terminateAllSessions()` and `appLifecycleClient.terminate()` (must await teardown **inside** process lifetime so the zmx/PTY daemon stops cleanly). Alert handlers: `confirmQuit` → `quitEffect(terminateSessions: settings.terminateSessionsOnQuit)`; `confirmQuitAndTerminate` → `quitEffect(terminateSessions: true)`.

`requestTerminateAllTerminalSessions`: alert "Terminate All Terminal Sessions?" (Cancel + destructive "Terminate Sessions"), surface window; on confirm analytics `terminal_sessions_terminated_via_menu` then `terminalClient.terminateAllSessions()`.

### 3.5 Deeplink dispatch pipeline
`deeplinkReceived(url, source, responseFD)`:
1. `deeplinkClient.parse(url)`. If parse fails: if `responseFD` present → socket error "Invalid deeplink: …"; else if `url.scheme == "supacode"` set an "Invalid deeplink" alert; else ignore.
2. If `!repositories.isInitialLoadComplete`: socket requests get immediate "Supacode is still loading. Try again." error (because `pendingDeeplinks` stores parsed values **without** the FD, so a replayed socket request would hang). Non-socket: append to `pendingDeeplinks`, return.
3. Else `.send(.deeplink(parsed, source, responseFD))`.

`deeplink(deeplink, source, responseFD)`: snapshot `alertBefore`, run `handleDeeplink`. If no FD, return effect. If a confirmation sheet is now pending (`deeplinkInputConfirmation != nil`), return (FD answered when sheet resolves). Else `succeeded = (alert == alertBefore)`; send socket response with `ok=succeeded` and, on failure, `error = extractAlertMessage(alert)`.

Pending deeplinks are **flushed** after initial load from three places: `repositoriesChanged` delegate, and `repositories(.repositoriesLoaded)` / `.openRepositoriesFinished` (covers the zero-repos no-state-change case).

`handleDeeplink` routing:
- `.open` → surface main window.
- `.help` → set `isDeeplinkReferenceRequested = true` (the `OpenDeeplinkReferenceBridge` opens the window then sends `deeplinkReferenceOpened` to clear the flag).
- `.worktree(id, action)` → `handleWorktreeDeeplink`.
- `.repoOpen(path)` → `repositories(.openRepositories([path]))`.
- `.repoWorktreeNew(...)` → validate repo exists (else "Repository not found" alert) and is git (else "Worktrees not available"); if no `branch` → create random worktree in repo; else build `WorktreePlacementOverride(name, path)` (empty→nil) and dispatch `createWorktreeInRepository(...)` with `nameSource: .explicit(branch)`, `baseRefSource: explicit|repositorySetting`, `fetchOrigin`.
- `.settings(section)` → map `DeeplinkSettingsSection` → `SettingsSection` and `settings(.setSelection(...))` (nil → `.general`). Mapping: general→general, notifications→notifications, **worktrees→worktree**, developer→developer, shortcuts→shortcuts, scripts→scripts, updates→updates, github→github.
- `.settingsRepo(id)` → git repo → `.repository(id)` else `.repositoryScripts(id)`.
- `.settingsRepoScripts(id)` → `.repositoryScripts(id)`.

`handleWorktreeDeeplink`: resolve worktree id (`resolveWorktreeID` tries raw then `raw + "/"` because directory ids from `standardizedFileURL` carry a trailing slash). If not found → "Worktree not found" alert. For **folder** repos, `.archive`/`.unarchive` are incompatible → show `FolderIncompatibleAction.alertCopy` alert. Compute `policyBypass = settings.automatedActionPolicy.allowsBypass(from: source)`. Effect = `concatenate(selectWorktree(id, focusTerminal:true), worktreeActionEffect(... bypassConfirmation: bypass || policyBypass, responseFD))`.

`worktreeActionEffect` (the big switch): first compute `spawnsShell` (true for `.run/.runScript/.tabNew/.surfaceSplit`, and `.surface` with non-empty input). If `spawnsShell` and the worktree `isMissing`, show "Working directory missing" alert and stop. Then per action:
- `.select` → none (selection already happened).
- `.run` → `runScript`; `.stop` → `stopRunScripts`.
- `.runScript(id)` → `runScriptDeeplinkEffect` (resolve script across repo+global, repo wins; reject empty command / already-running; confirm if not bypassed showing `.command(definition.command)`; on run: analytics `script_run {kind}`, `terminalClient.runBlockingScript(...)`, and `sidebarItems.runningScriptStarted(id, tint)`).
- `.stopScript(id)` → `stopScriptDeeplinkEffect` (must be running; `terminalClient.stopScript`).
- `.archive` → resolve repo id → `requestArchiveWorktree`. `.unarchive` → `unarchiveWorktree`.
- `.delete` → `deeplinkDeleteWorktreeEffect` (folders always go through 3-button `requestDeleteSidebarItems`; main worktree of a git repo → "Delete not allowed"; otherwise confirm `.confirmation("Delete worktree \"name\"?")` unless bypassed, then `deleteSidebarItemConfirmed`).
- `.pin`/`.unpin` → `pinWorktree`/`unpinWorktree`.
- `.tab(id)` → validate tab exists → `selectTab`.
- `.tabNew(input, id)` → reject duplicate explicit id ("Tab ID already exists"); no input → `createTab(runSetupScriptIfNew:true)`; with input → confirm (unless bypass) `.command(input)` then `createTabWithInput`.
- `.tabDestroy(id)` → validate, confirm `.confirmation("Close tab <8 hex>…?")` unless bypass, then `destroyTab`.
- `.surface(tab, surface, input)` → validate; confirm input if present+not bypass; `focusSurface(... input:)`.
- `.surfaceSplit(...)` → validate; reject duplicate surface id; confirm input; `splitSurface(... direction, input, id)`.
- `.surfaceDestroy(...)` → validate; confirm; `destroySurface`.

Confirmation presentation (`presentDeeplinkConfirmation`) supersedes any previously-pending FD with "Superseded by another command." then sets `deeplinkInputConfirmation`. Confirm delegate re-dispatches the action with `bypassConfirmation:true`, optionally sets policy `.always` if `alwaysAllow`, and answers the FD. Cancel/dismiss answer the FD with an error ("Cancelled by user." / "Dialog dismissed."). `extractAlertMessage` pulls the alert message (or title) string for the CLI error; falls back to "Command failed."

### 3.6 Agent-presence fan-out (kept brief — detail in AgentPresence spec)
`surfacesChanged(surfaces)` maps each surface→row via `repositories.surfaceToItemID`, then for each affected row sends `sidebarItems.agentSnapshotChanged(agents, hasActivity:)` and, for affected tabs, `terminals.terminalTabs.agentSnapshotChanged(agents)`. Badge gate from `settingsFile.global.agentPresenceBadgesEnabled`. Toggling that setting re-broadcasts all rows (`agentPresenceBadgesToggledEffect`). Port as reactive recompute from agent state + settings.

### 3.7 Terminal events → app behaviors (`terminalEvent`)
- `notificationReceived(worktreeID, surfaceID, title, body)` → `repositories(.worktreeNotificationReceived)`; if `systemNotificationsEnabled` build `surfaceDeeplinkURL` and `systemNotificationClient.send(title, body, url)`; if `notificationSoundEnabled && !systemNotificationsEnabled` play `notificationSoundClient.play()`.
- `notificationIndicatorChanged(count)` → set `notificationIndicatorCount`, clear dock badge.
- `terminalHasAnySurfaceChanged(hasAny)` → set `hasAnyTerminalSurface`.
- `commandPaletteToggleRequested(worktreeID)` → toggle palette; when opening, also select the worktree.
- `setupScriptConsumed`, `blockingScriptCompleted(kind→script/archive/delete)`, `worktreeProjectionChanged`, `tabProjectionChanged`, `tabRemoved`, `worktreeStateTornDown`, `tabProgressDisplayChanged`, `surfacesClosed(ids)` (→ agentPresence), `agentHookEventReceived` (→ agentPresence). Each forwards to the appropriate child.

`surfaceDeeplinkURL(worktreeID, surfaceID)`: percent-encode worktree id (path-allowed minus `/`); if `terminalClient.tabID(worktreeID, surfaceID)` resolves, build `supacode://worktree/<wt>/tab/<tabUUID>/surface/<surfaceUUID>`, else degrade to `supacode://worktree/<wt>`.

### 3.8 Reducer composition order & analytics
`body` = `core` reducer **then** `Scope(terminals)`, `Scope(agentPresence)`, `Scope(repositories)`, `Scope(settings)`, `Scope(updates)`, `Scope(commandPalette)`, `.ifLet(deeplinkInputConfirmation)`, **then** the post-reduce snapshot-recompute reducer (gated by `affectsWorktreeMenuSnapshot`). Cancel IDs: `app.periodicRefresh`, `app.backgroundPersist`, `app.agentPresencePersist`. Analytics events emitted by this reducer: `app_activated`, `app_quit`, `terminal_sessions_terminated_via_menu`, `terminal_tab_created`, `terminal_tab_closed`, `notifications_jump_to_latest_unread`, `script_run`, `worktree_opened`.

### 3.9 Settings → app glue (`settings.delegate.settingsChanged`)
Edge-detect `systemNotificationsEnabled` OFF→ON to request OS notification permission (status authorized/notDetermined→request/denied→fail). Edge-detect `agentPresenceBadgesEnabled` flip → re-fan-out. Recompute `openActionSelection` for the selected worktree from its `openActionID` + `defaultEditorID`. Forward to children: `repositories.setGithubIntegrationEnabled / setMergedWorktreeAction / setMoveNotifiedWorktreeToTop / setAutoDeleteArchivedWorktreesAfterDays`, `updates.applySettings(updateChannel, automaticallyChecks, automaticallyDownloads)`, `terminalClient.setNotificationsEnabled / refreshTabBarVisibility`, `worktreeInfoWatcher.setPullRequestTrackingEnabled`. Prune command-palette recency when the set of global-script ids changes.

### 3.10 Window surfacing & title
`surfaceMainWindow()` (`WindowSurfacing.swift`): pick the window labeled `main`, else any non-panel non-settings window, else any non-panel; deminiaturize + makeKeyAndOrderFront + activate; returns whether a window surfaced (else just `activate()`). `WindowTabbingDisabler`: forces `tabbingMode=.disallowed`, sets identifier/autosave to `main`, and on close `orderOut`s instead of closing (window hides, app persists). `WindowTitle.compute`: returns `Archive` for archived selection, `Supacode` for no selection, `"<repo> · <tab>"` for a worktree (tab dropped if empty; `sanitize` strips control chars incl. embedded newline and trims), and `"<repo> · Unavailable"` for a failed repository. The hosting window scene title stays "Supacode".

**Port:** Tauri main window with label `"main"`; intercept the close event and hide (`window.hide()`) instead of closing; keep the app running (no auto-quit on last window). Window title set via `window.set_title(...)` computed from a Leptos memo. The four windows (main/settings/deeplink-reference/cli-reference) become four Tauri `WebviewWindow`s (or routes), opened lazily; settings/reference windows are non-restorable, fixed default sizes (settings 800×600, references 720×640/720×640).

---

## 4. External interactions

### Persisted JSON files (compatibility contracts) — `SupacodePaths.swift`
Base dir = `~/.supacode/` (`SupacodePaths.baseDirectory`). The app-root subsystem reads/writes via `@Shared` keys:
- `~/.supacode/settings.json` (`settingsURL`) — holds `global` settings incl. `shortcutOverrides`, `automatedActionPolicy`, notification/quit flags, `globalScripts`, `defaultEditorID`, etc.
- `~/.supacode/sidebar.json` (`sidebarURL`) — sidebar/archived-worktree state; read by `ArchivedWorktreeDatesClient` and migrated at launch.
- `~/.supacode/layouts.json` (`layoutsURL`) — `[String(worktreeID.rawValue): TerminalLayoutSnapshot]`; read on launch for orphan reaping + agent restore, written debounced on presence change / background / quit (embeds agent records). Writes are atomic temp+rename under a writer lock (last-writer-wins across instances accepted).
- per-repo `…/supacode.json` (`repositorySettingsURL(for:)`) — repo scripts + `openActionID`.
Other path helpers here: `reposDirectory = ~/.supacode/repos/`, worktree placement helpers (Repositories spec).

### Env vars
- Reads `GHOSTTY_RESOURCES_DIR` (set from the bundle). **Drop** for PTY port.
- Telemetry/crash config from Info.plist keys `SentryDSN`, `PostHogAPIKey`, `PostHogHost` (port to build config/env). Hardware UUID via `HardwareInfo.uuid` for PostHog identify.

### Sockets / IPC (`configureSocketHandlers` + `handleQuery`)
A Unix-domain socket (`AgentHookSocketServer`, path stored in `socketPath`, `unlink`ed on teardown) delivers CLI deeplink commands (`onDeeplinkCommand(url, clientFD)` → `deeplinkReceived(.., source:.socket, responseFD:clientFD)`) and **query** requests (`onQuery(resource, params, clientFD)`). `handleQuery` answers (via `AgentHookSocketServer.sendQueryResponse` / `sendCommandResponse`):
- `repos` → list of `{id: <pct-encoded>}`.
- `worktrees` → `{id, focused?}` across all repos (`focused="1"` for selected).
- `tabs` (needs `worktreeID`) → `terminalManager.listTabs`; 404 if worktree missing.
- `surfaces` (needs `worktreeID`,`tabID`) → `listSurfaces`.
- `scripts` (needs `worktreeID`) → merged repo+global scripts each `{id, kind, name, displayName, running}` (`running="1"` if in the row's running set). Worktree id matched against both `decoded` and `decoded + "/"`.
- unknown → error "Unknown resource: …".
Percent-encoding set = `urlPathAllowed` minus `/`. **Port:** keep the socket (Rust `UnixListener` under `~/.supacode/`) as the CLI bridge; reuse the same JSON command/query protocol; FDs become a connection handle. The socket lifecycle belongs to the Terminal/AgentHook subsystem but is *wired* here.

### OS/Workspace calls (replace on Linux)
- `NSWorkspace.shared.open(url)` for "Open Pull Request" and "Submit GitHub Issue" (`https://github.com/supabitapp/supacode/issues/new`) → `open`/`xdg-open`.
- `NSApplication.shared.dockTile.badgeLabel` (cleared on notification change/launch) → no dock on Linux; drop or map to a tray badge.
- System notifications via `SystemNotificationClient` (`authorizationStatus`, `requestAuthorization`, `send`) → libnotify / `notify-rust`. Notification **tap** routing back into deeplinks must be preserved.
- `notification.wav` (bundled, `NotificationSoundClient.play()`) → play via an audio crate; ship the wav.
- No git commands run *directly* in this subsystem (worktree/git ops are dispatched to children).

---

## 5. Recommended Rust mapping

Crate/module layout (workspace):
- `supacode-core` (lib): domain types — `Deeplink`, `Deeplink::WorktreeAction`, `DeeplinkSettingsSection`, `ActionSource`, `AutomatedActionPolicy`, `SplitDirection`, `TerminalSplitMenuDirection`, `WorktreeId`/`RepositoryId`, `HotkeyWorktreeSlot`, `QuitConfirmationContext`, `WorktreeMenuSnapshot`. Pure, serde-derive, no platform deps.
- `supacode-settings` (lib): `AppShortcutId`, `AppShortcut`, `AppShortcutOverride` (+`ModifierFlags`), `AppShortcuts` registry, `OpenWorktreeAction`, `SupacodePaths` (re-expressed for XDG/`$HOME/.supacode`). Keep serde field names matching settings.json.
- `supacode-app` (Tauri bin): the shell. Suggested items:
  - `struct AppState { repositories, settings, updates, command_palette, terminals, agent_presence, open_action_selection, repo_scripts, global_scripts, notification_indicator_count, has_any_terminal_surface, pending_deeplinks, … }` behind `tokio::sync::Mutex`/`RwLock` or per-subsystem actors. Emits Tauri events to the Leptos frontend.
  - Tauri commands (one per user intent action): `request_quit`, `request_terminate_all_sessions`, `open_selected_worktree`, `reveal_in_finder`, `open_worktree`, `new_terminal`, `split_terminal`, `jump_to_latest_unread`, `run_script`, `run_named_script`, `stop_script`, `stop_run_scripts`, `close_tab`, `close_surface`, `start_search`/`search_selection`/`navigate_search_next`/`navigate_search_previous`/`end_search`, `deeplink_received`, `confirm_deeplink`/`cancel_deeplink`, `set_open_action_selection`.
  - `mod menu`: build the Tauri `Menu` mirroring 3.11; `on_menu_event` dispatches the same commands. Helper `fn accelerator(id: AppShortcutId, overrides) -> Option<Accelerator>`.
  - `mod deeplink`: `parse_deeplink(&Url) -> Option<Deeplink>` (DeeplinkClient), `handle_deeplink`, the confirmation/FD plumbing, `surface_deeplink_url`.
  - `mod ipc`: `UnixListener` server replicating `handleQuery` + command/query JSON.
  - `mod lifecycle`: launch sequence (migration → settings load → telemetry → managers → subscriptions → socket → agent presence start), `surface_main_window`, hide-on-close handler, scene-phase analogues (focus/blur + 30s refresh loop), quit/terminate.
- Frontend (`supacode-ui`, Leptos CSR): top-level `App` component = `NavigationSplitView` analogue — a CSS grid/flex sidebar (min 220 / ideal 260 / max 320 px) + detail pane; bottom card (`SidebarBottomCardView`), command-palette overlay host, alert + deeplink-confirmation + worktree-creation/customization/rename sheets, file-import (folder picker) handler, and `WorktreeMenuSnapshot`/window-title `Memo`s. `disabled` until `repositories.isInitialLoadComplete`. `CommandKeyObserver` → listen for `keydown`/`keyup` of Ctrl/Meta to drive shortcut-hint display (replaces the AppKit flags-changed monitor).

Relevant crates: `tauri` v2 (+ `tauri-plugin-*`), `leptos`, `serde`/`serde_json`, `url`, `uuid`, `tokio`, `notify-rust` (notifications), an audio crate (e.g. `rodio`) for the sound, `portable-pty` (terminal subsystem), `rig-core` (AI, elsewhere). Analytics/crash → `posthog`-style HTTP client + `sentry` crate (gate on settings flags, off in debug).

### Menu tree (3.11) to reproduce in Tauri
Top-level groups (SwiftUI `CommandGroup`/`CommandMenu` → Tauri submenus). Each item: label, accelerator (default from 2.12, override-aware), enable predicate, dispatched command.
- **App menu**: after appInfo → "Check for Updates..." (⌘U → `updates.checkForUpdates`); replacing appSettings → "Settings..." (⌘, opens settings window + `settings.setSelection(.general)`); replacing appTermination → "Quit Supacode" (⌘Q → `requestQuit`).
- **File menu** (replacing newItem): "Add Local Repository or Folder..." (⌘O), "Add Remote Repository or Folder..." (⌘⇧K → `requestAddRemoteRepository`), "Confirm Action" (⌘↩, enabled when `confirmWorktreeAction` focused). After newItem (from TerminalCommands): "New Terminal Tab" (ghostty `new_tab`), then the four `TerminalSplitMenuDirection` "Split Terminal …" items (ghostty `new_split:*`).
- **Edit menu** (after textEditing): "Command Palette" (⌘P → `commandPalette.togglePresented`); plus search items "Find..." (`start_search`), "Find Next"/"Find Previous" (`navigate_search:next/previous`), "Hide Find Bar" (`end_search`), "Use Selection for Find" (`search_selection`).
- **Window/Save group** (replacing saveItem, WindowCommands): "Close Terminal" (`close_surface`, claims ⌘W only when enabled), "Close Terminal Tab" (`close_tab`), "Terminate All Terminal Sessions…" (enabled iff `hasAnyTerminalSurface`), "Close Window" (⌘W when not overlapping). Replacing singleWindowList → "Supacode" (⌘⇧0 → surface main window).
- **Sidebar group** (replacing sidebar, SidebarCommands): "Toggle Left Sidebar" (⌘[), "Reveal in Sidebar" (⌘⇧E), then a section with submenu "Group Relevant Sidebar Rows" (toggles "Group Pinned Rows"/"Group Active Rows"), "Nest Worktrees by Branch", "Hide Worktree Name on Match". These toggles bind to `@Shared` flags (`sidebarGroupPinnedRows`, `sidebarGroupActiveRows`, `sidebarNestWorktreesByBranch`, appStorage `worktreeRowHideSubtitleOnMatch`) and carry onboarding-permadismiss side effects (`nestedWorktreesOnboardingDismissedAt`, `highlightRelevantOnboardingDismissedAt` set to now on the relevant OFF transitions).
- **Worktrees menu** (CommandMenu, WorktreeCommands): "New Worktree…" (⌘N, enabled iff `canCreateWorktree`); "Open in <labelTitle>"/"Open" (⌘O); "Reveal in Finder" (⌘⌥R); "Open Pull Request" (⌘⌃G, enabled iff `selectedPullRequestURL != nil && githubIntegrationEnabled` → opens URL); "Refresh Worktrees" (⌘⇧R, enabled iff loaded); "Archived Worktrees" (⌘⌃A); "Archive Worktree…" (⌘⌫); "Delete Worktree…" (⌘⇧⌫); "Run Script" (⌘R); "Stop Script" (⌘.); "Jump to Latest Unread" (⌘⇧U, enabled iff `notificationIndicatorCount>0`); "Select Next"/"Select Previous" (⌘⌃↓/↑, always enabled — reducer beeps if none); "Back/Forward in Worktree History" (⌘⌃←/→, enabled by `canNavigate*`); submenu "Select Worktree" with 10 static items "Select Worktree N" (⌃1..⌃9 for slots 1-9; slot index 0..9 → `selectWorktreeAtHotkeySlot(index)`; out-of-range beeps at fire time).
- **Help menu** (replacing help): "Submit GitHub Issue" (opens the issues URL).

---

## 6. Risks / Linux-vs-macOS differences / redesign notes

1. **SwiftUI menu/focused-value machinery has no Tauri analogue.** `FocusedAction`, `WorktreeMenuSnapshot`, and `affectsWorktreeMenuSnapshot` exist only to keep AppKit's `NSMenu` from rebuilding and losing hover/arrangement state (#289). In Tauri, menus are static structures with imperative enable/label updates — skip the snapshot gate; recompute item enable-state reactively. But: Tauri menus are less dynamic than `NSMenu`; the "Open in <editor>" label that changes with selection and the per-worktree "Select Worktree N" submenu may need menu rebuilds or a move into the web UI command palette.
2. **Keyboard-shortcut model is Carbon-bound.** `AppShortcutOverride.keyCode` is a macOS virtual key code resolved via `UCKeyTranslate`/TIS; conflict detection reads `com.apple.symbolichotkeys`. None exist on Linux. Decide: keep the JSON shape (`keyCode`/`modifiers.rawValue`/`isEnabled`) for settings.json cross-compat but reinterpret `keyCode` as a portable scancode, OR redesign overrides around web `KeyboardEvent.code`. Either way, accelerator strings for the Tauri menu and the chord interception in xterm.js must be regenerated. The `ghosttyKeybind`/`--keybind=…=unbind` argv (used so app chords aren't eaten by the terminal) becomes "intercept these chords in the web layer before xterm.js."
3. **libghostty → PTY/xterm.js.** All `ghostty_init`, `GHOSTTY_RESOURCES_DIR`, `GhosttyRuntime`, `GhosttyShortcutManager`, color-scheme sync (`GhosttyColorSchemeSyncView`, `reloadAppConfig`) drop. Terminal "surfaces"/"tabs" become PTY sessions; `TerminalClient.Command`/`Event` map to Tauri commands/events streamed to xterm.js. Split directions still apply (panes in the web UI).
4. **`OpenWorktreeAction` is macOS app-launch logic.** Bundle identifiers, `NSWorkspace`, `.app` icons, AppKit appearance — all macOS. On Linux reimplement around `xdg-open`, `.desktop` files, and explicit binaries; `isInstalled` via `which`/`$PATH`. This is large; defer to the Workspace subsystem but the menu only needs `labelTitle` + dispatch.
5. **Window lifecycle differs.** macOS keeps the app alive with no windows (`applicationShouldTerminateAfterLastWindowClosed=false`, hide-on-close, `surfaceMainWindow`, reopen handling, `NSColorPanel` opt-out). On Linux there's no dock/reopen; decide whether closing the window quits or hides to a tray. Replicate the hide-on-close + explicit-quit model via Tauri's close-requested event and a tray icon if a background-running UX is wanted.
6. **No dock badge.** `dockTile.badgeLabel` clears are no-ops on Linux; route unread counts to a tray badge or window title if desired.
7. **Notification permission flow** (`authorizationStatus`/`requestAuthorization`) is macOS UNUserNotificationCenter; libnotify has no permission gate. The OFF→ON edge-detect that requests permission becomes a no-op or a capability check. Preserve notification-tap → deeplink routing (libnotify actions).
8. **Crash/telemetry init** read Info.plist + hardware UUID and are disabled in DEBUG. Port to build config/env; ensure debug builds stay opt-out; respect `crashReportsEnabled`/`analyticsEnabled`.
9. **Concurrency model.** TCA's serialized reducer + cancellable effects (debounced saves, 30s refresh loop, in-flight cancellation by id) must be reimplemented with `tokio` tasks + cancellation tokens. The launch-time race between orphan-reap/agent-restore and `repositories.task` (`.merge`) is intentional and handled by re-draining in `repositoriesChanged`; preserve that ordering or make restore idempotent.
10. **Layouts file is a real compatibility contract** (`layouts.json` keyed by raw worktree id, embedding agent records so badges survive relaunch; atomic temp+rename, last-writer-wins). Keep the same on-disk shape and atomic-write discipline if you want to interop with existing data; otherwise version it explicitly. Same for `settings.json` shortcutOverrides/automatedActionPolicy and `sidebar.json` (schemaVersion-gated migration runs **before** any state hydration — order is load-bearing).
11. **Trailing-slash worktree-id ambiguity** (`resolveWorktreeID`, and the `decoded`/`decoded + "/"` matching in `handleQuery`/script resolution) stems from `standardizedFileURL` adding a slash to directories. Reproduce this tolerant matching in Rust path normalization or it will silently break deeplinks/CLI queries.
