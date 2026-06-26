# Porting Spec 02 — Settings & Persistence Models

Source module: `SupacodeSettingsShared` (Models / Support / BusinessLogic / App / Domain).
Target Rust crate: **`supacode-settings`** (library crate in the workspace), exposed to the
Leptos UI through Tauri commands + events.

---

## 1. Purpose & responsibilities

This subsystem defines all user-facing **persisted configuration** for Supacode and the code
that loads/saves/migrates it. It owns three on-disk JSON contracts: the global settings file
(`~/.supacode/settings.json`, holding app-wide preferences plus a map of per-repository
settings keyed by repository id, plus tracked repository roots and pinned worktrees), and an
optional **per-repository** override file (`<repoRoot>/supacode.json`). Because these files are
read and written by past/future app versions (and may be hand-edited or checked into a dotfiles
repo via symlink), the exact JSON field names, defaults, optionality, legacy-key migrations, and
"lossy" decoding rules are **compatibility contracts** that the Rust port must reproduce byte-for-
semantics. It also centralizes filesystem path computation (`SupacodePaths`) and the atomic,
symlink-preserving write strategy.

---

## 2. Disk layout — `SupacodePaths`

All paths are under a single base directory. `homeDirectoryForCurrentUser` ⇒ Rust `dirs::home_dir()`
/ `$HOME`.

| Accessor | Path | Notes |
|---|---|---|
| `baseDirectory` | `~/.supacode/` | root config dir |
| `reposDirectory` | `~/.supacode/repos/` | default worktree base parent |
| `layoutsURL` | `~/.supacode/layouts.json` | (other subsystem) |
| `settingsURL` | `~/.supacode/settings.json` | **the global SettingsFile** |
| `sidebarURL` | `~/.supacode/sidebar.json` | (other subsystem) |
| `repositorySettingsURL(rootURL)` | `<rootURL>/supacode.json` | per-repo override file, lives **inside** the repo working tree |
| `repositoryDirectory(rootURL)` | `~/.supacode/repos/<dirName>` | per-repo default worktree dir |

`repositoryDirectoryName(for rootURL)` (private): use `rootURL.lastPathComponent`. If that is empty
or equals `".bare"` or `".git"`, instead take the full standardized path, trim leading/trailing `/`,
and replace remaining `/` with `_`; if the result is empty return `"_"`.

### Worktree-path helper functions (pure path math; port faithfully if worktree creation is in scope)

- `normalizedWorktreeBaseDirectoryPath(rawPath, repositoryRootURL?) -> String?`
  - `nil`/empty/whitespace-only ⇒ `nil`.
  - Trim, then tilde-expand (`~` ⇒ home).
  - If expanded path starts with `/` ⇒ absolute, standardize.
  - Else if a `repositoryRootURL` is given ⇒ resolve relative to it.
  - Else ⇒ resolve relative to home.
  - Return the standardized absolute path (no percent-encoding).
- `worktreeBaseDirectory(for repositoryRootURL, globalDefaultPath, repositoryOverridePath) -> URL`
  - repository override wins; else global default joined with `repositoryDirectoryName`; else
    `repositoryDirectory(for:)`.
- `resolvedWorktreeDirectory(...) -> URL?` returns `nil` when both name & path overrides are
  empty (caller keeps `wt`'s default `base/<branch>`); otherwise joins base + leaf via
  `worktreePlacement`.
- `previewWorktreeDirectory(...) -> URL` always-concrete variant for the dialog preview.
- `worktreePlacement(...)` (private): base = normalized path override or `defaultBaseDirectory`;
  leaf = trimmed name override or trimmed branch name; if leaf empty return base, else base/leaf.
- `exampleWorktreePath(... branchName: "swift-otter")` for UI sample text.

> Linux note: these are macOS `URL.standardizedFileURL` semantics (symlink-aware path
> cleanup, no resolution of `..` across symlinks). In Rust use `std::path` + manual `.`/`..`
> collapsing; do **not** use `canonicalize()` (it resolves symlinks and requires the path to
> exist, changing behavior). `path(percentEncoded: false)` ⇒ plain OS string.

---

## 3. Data types (exhaustive — JSON contracts)

> **Global encoder settings** (both files): `JSONEncoder` with `[.prettyPrinted, .sortedKeys]`
> (2-space indent, all object keys sorted alphabetically). `JSONDecoder` is the plain default.
> In Rust: `serde_json` pretty (2-space) is compatible; to match Swift's `.sortedKeys` exactly
> (stable diffs / dotfiles), serialize through a key-sorted representation (e.g. serialize to
> `serde_json::Value` and emit sorted, or use `BTreeMap` for maps + a canonicalizing writer).
> Key order is **not** required for round-trip correctness, only for matching output bytes.

> **Swift auto-synthesized `encode`**: for any type that does NOT define a custom `encode(to:)`,
> Swift emits every stored property using its property name as the JSON key, and uses
> `encodeIfPresent` for `Optional` properties (i.e. **`nil` optionals are omitted**, not written
> as `null`). Replicate with `#[serde(skip_serializing_if = "Option::is_none")]` on those fields.

### 3.1 `GlobalSettings`  (JSON object; keys = property names; **no** custom CodingKeys, so key == field)

Custom `init(from:)` with per-field `decodeIfPresent ?? default`, plus three legacy migrations.
**No custom `encode`** ⇒ encodes all fields by name; the three `Optional` fields are omitted when nil.

| JSON key | Rust type | Default (`GlobalSettings::default`) | Decode rule | Notes |
|---|---|---|---|---|
| `appearanceMode` | `AppearanceMode` | `Dark` | **required** (`decode`, not `decodeIfPresent`) | string enum |
| `defaultEditorID` | `String` | `"auto"` | decodeIfPresent ?? default | sentinel `"auto"` = `OpenWorktreeAction.automaticSettingsID` |
| `updateChannel` | `UpdateChannel` | `Stable` | decodeIfPresent ?? default | |
| `updatesAutomaticallyCheckForUpdates` | `bool` | `true` | **required** (`decode`) | |
| `updatesAutomaticallyDownloadUpdates` | `bool` | `false` | **required** (`decode`) | |
| `inAppNotificationsEnabled` | `bool` | `true` | decodeIfPresent ?? default | |
| `notificationSoundEnabled` | `bool` | `true` | decodeIfPresent ?? default | |
| `systemNotificationsEnabled` | `bool` | `false` | decodeIfPresent ?? default | |
| `moveNotifiedWorktreeToTop` | `bool` | `true` | decodeIfPresent ?? default | |
| `analyticsEnabled` | `bool` | `true` | decodeIfPresent ?? default | |
| `crashReportsEnabled` | `bool` | `true` | decodeIfPresent ?? default | |
| `githubIntegrationEnabled` | `bool` | `true` | decodeIfPresent ?? default | |
| `deleteBranchOnDeleteWorktree` | `bool` | `true` | decodeIfPresent ?? default | |
| `mergedWorktreeAction` | `Option<MergedWorktreeAction>` | `None` | see migration ▼ | **omitted when None** |
| `promptForWorktreeCreation` | `bool` | `true` | decodeIfPresent ?? default | |
| `fetchOriginBeforeWorktreeCreation` | `bool` | `true` | decodeIfPresent ?? default | |
| `defaultWorktreeBaseDirectoryPath` | `Option<String>` | `None` | decodeIfPresent ?? default | **omitted when None** |
| `copyIgnoredOnWorktreeCreate` | `bool` | `false` | decodeIfPresent ?? default | |
| `copyUntrackedOnWorktreeCreate` | `bool` | `false` | decodeIfPresent ?? default | |
| `pullRequestMergeStrategy` | `PullRequestMergeStrategy` | `Merge` | decodeIfPresent ?? default | non-optional here |
| `terminalThemeSyncEnabled` | `bool` | `true` | decodeIfPresent **?? `false`** | ⚠ default-when-missing is **false**, NOT the struct default `true` — existing files predate the key and stay opted-out; only fresh installs get `true`. |
| `hideSingleTabBar` | `bool` | `false` | decodeIfPresent ?? default | |
| `automatedActionPolicy` | `AutomatedActionPolicy` | `CliOnly` | see migration ▼ | |
| `autoDeleteArchivedWorktreesAfterDays` | `Option<AutoDeletePeriod>` | `None` | decode **Int**, map via rawValue; unrecognized ⇒ `None` | stored as integer; **omitted when None** |
| `shortcutOverrides` | `Map<AppShortcutID, AppShortcutOverride>` | `{}` (empty) | decodeIfPresent ?? default | JSON object keyed by stable string |
| `globalScripts` | `Vec<ScriptDefinition>` | `[]` | **lossy array** (see §3.10); each entry forced `kind=custom`, empty name ⇒ `"Custom"` | missing key AND corrupt array both ⇒ `[]` |
| `richAgentNotificationsEnabled` | `bool` | `true` | decodeIfPresent ?? default | |
| `agentPresenceBadgesEnabled` | `bool` | `true` | decodeIfPresent ?? default | |
| `autoUpdateAgentIntegrationsEnabled` | `bool` | `true` | decodeIfPresent ?? default | |
| `confirmQuitMode` | `ConfirmQuitMode` | `Auto` | see migration ▼ | decoded as raw String |
| `terminateSessionsOnQuit` | `bool` | `false` | decodeIfPresent ?? default | |

**Legacy migrations** (read old keys when the new key is absent; these keys are NOT written back):

1. `mergedWorktreeAction`: try decode the enum (using `try?`, so an unrecognized future raw value is
   swallowed and falls through). If absent/failed, read legacy **bool** `automaticallyArchiveMergedWorktrees`:
   `true ⇒ archive`, `false ⇒ None`. Else `None`.
2. `automatedActionPolicy`: if absent, read legacy **bool** `allowArbitraryDeeplinkInput`:
   `true ⇒ always`, `false ⇒ never`. Else `cliOnly`.
3. `confirmQuitMode`: decode raw String ⇒ `ConfirmQuitMode(rawValue:)`. If absent/unrecognized, read
   legacy **bool** `confirmBeforeQuit`: `true ⇒ always`, `false ⇒ never`. Else `auto`.

`LegacyCodingKey` is just a free-form string `CodingKey`; in Rust read these from the raw
`serde_json::Map`/`Value` before/while deserializing, since serde does not have a "second keyspace."
Practical approach: deserialize into an intermediate `serde_json::Value`, then build `GlobalSettings`
field-by-field (mirroring the Swift `init(from:)`) so all the `decodeIfPresent ?? default`, special-
case `terminalThemeSyncEnabled`, AutoDeletePeriod int-mapping, and the three legacy fallbacks are
reproduced. A plain `#[derive(Deserialize)]` with `#[serde(default)]` will **not** reproduce the
`terminalThemeSyncEnabled` quirk nor the legacy migrations.

### 3.2 `AutoDeletePeriod`  (Int rawValue enum)

```
immediately = 0   // DEBUG builds only
oneDay      = 1
threeDays   = 3
sevenDays   = 7
fourteenDays= 14
thirtyDays  = 30
```
Comparable by rawValue. Wire form: a JSON **integer**. Decoding an unrecognized int ⇒ treat as `None`
(GlobalSettings rejects it). Port as a Rust enum (or `u8` newtype) with custom int (de)serialization;
exclude `immediately`/0 from release builds (or just always accept 0 and gate the UI).

### 3.3 `AppearanceMode`  `enum AppearanceMode: String`
Cases / raw: `system`, `light`, `dark`. `id == rawValue`. UI: `title` Auto/Light/Dark,
`imageName` AppearanceAuto/AppearanceLight/AppearanceDark, `colorScheme` (system⇒None). Default `dark`.

### 3.4 `UpdateChannel`  `enum: String` — `stable`, `tip`.

### 3.5 `ConfirmQuitMode`  `enum: String` — `auto`, `always`, `never`. UI `label`/`subtitle` strings
(carry over for the settings view). Default `auto`.

### 3.6 `PullRequestMergeStrategy`  `enum: String` — `merge`, `squash`, `rebase`.
`id == rawValue`; `ghArgument == rawValue` (passed to `gh pr merge --<strategy>`); `title`
Merge/Squash/Rebase.

### 3.7 `MergedWorktreeAction`  `enum: String` — `archive`, `delete`. Used as `Option<...>`
(`None` = no auto action). `delete`'s branch-deletion depends on `deleteBranchOnDeleteWorktree`.

### 3.8 `AutomatedActionPolicy`  `enum: String` — `always`, `cliOnly`, `deeplinksOnly`, `never`.
⚠ camelCase raw values: serde must rename `cliOnly`, `deeplinksOnly`. Default `cliOnly`.
Behavior `allowsBypass(from: ActionSource)`:
- `always` ⇒ true; `never` ⇒ false.
- `cliOnly` ⇒ true only for `.socket` source; false for `.urlScheme`.
- `deeplinksOnly` ⇒ true only for `.urlScheme`; false for `.socket`.
(`ActionSource` is `{ socket, urlScheme }` — defined elsewhere; reproduce as needed.)

### 3.9 `ScriptKind`  `enum: String` — `run`, `test`, `deploy`, `lint`, `format`, `custom`.
Per-kind defaults (used by `ScriptDefinition` resolution):

| kind | defaultName | defaultSystemImage (SF Symbol) | defaultTintColor |
|---|---|---|---|
| run | Run | `play` | green |
| test | Test | `play.diamond` | yellow |
| deploy | Deploy | `arrowshape.turn.up.forward` | red |
| lint | Lint | `exclamationmark.triangle` | blue |
| format | Format | `circle.dotted.circle` | teal |
| custom | Custom | `text.alignleft` | purple |

> SF Symbol names are macOS-specific. On Linux/xterm.js, map these to your own icon set (Lucide/
> custom SVG). Keep `defaultName`/`defaultTintColor` and the symbol **string** persisted as-is for
> compatibility, but resolve to a real icon in the UI layer.

### 3.10 `ScriptDefinition`  (CodingKeys: `id, kind, name, command, systemImage, tintColor`)

| JSON key | Rust type | Decode | Encode |
|---|---|---|---|
| `id` | `Uuid` | **required** | UUID string — **Swift emits UPPERCASE** (e.g. `E621E1F8-...`). Match this. |
| `kind` | `ScriptKind` | required | |
| `name` | `String` | required | |
| `command` | `String` | required | |
| `systemImage` | `Option<String>` | `try?` ⇒ malformed drops to `None` (keeps the entry) | omitted when None |
| `tintColor` | `Option<RepositoryColor>` | `try?` ⇒ malformed drops to `None` | omitted when None |

`init` defaults: `id = new UUID`, `name = name ?? kind.defaultName`, `command = ""`.
Computed (not persisted): `displayName` (= `name` if custom else `kind.defaultName`),
`resolvedSystemImage` (= `systemImage ?? kind.defaultSystemImage` if custom, else kind default),
`resolvedTintColor` (analogous). Conformances: `Identifiable, Codable, Equatable, Hashable`.

`ScriptScope` `enum: String` — `repo`, `global` (script ownership; not persisted in these files).

`[ScriptDefinition]` collection helpers (port as free functions / impl on `&[ScriptDefinition]`):
- `primaryScript` = first where `kind == run`.
- `hasRunningRunScript(in runningIDs: Set<Uuid>)` = any `kind == run && id ∈ runningIDs`.
- `merged(repo, global)` = `repo` followed by `global` entries whose `id` is not already in `repo`
  (repo wins on id collision).

### 3.11 `RepositoryColor`  (single JSON **string**, custom Codable)

Cases: `red, orange, yellow, green, teal, blue, purple, custom(String)`.
- `rawValue`: predefined ⇒ the lowercase name; `custom(hex)` ⇒ the stored hex string.
- `parse(raw)`: lowercase match to a predefined name; else if `raw` starts with `#` AND is valid hex
  (6 or 8 hex digits after `#`) ⇒ `.custom(raw.uppercased())`; else `nil`.
- Decode: decode String ⇒ `parse`; **throws `dataCorrupted`** if `nil` (note: inside
  `ScriptDefinition` this throw is caught by the field-level `try?` and the override is dropped).
- Encode: single string = `rawValue`.
- `predefined` order for swatches: red, orange, yellow, green, teal, blue, purple.
- Color resolution (`color`/`nsColor`) is macOS AppKit/SwiftUI; on Linux resolve predefined names to
  your palette and `custom` by parsing `#RRGGBB`/`#RRGGBBAA` (alpha = last 2 digits; 6-digit ⇒ alpha
  1). The hex→RGB math: 8-digit = `0xRRGGBBAA`, 6-digit = `0xRRGGBB`.
- `custom(from: Color)` formats `#%02X%02X%02X` (uppercase, no alpha) — a UI helper.

Port as a Rust enum with manual `Serialize`/`Deserialize` to/from a single string via `parse`/`rawValue`.

### 3.12 `RepositorySettings`  (explicit CodingKeys; **custom** decode AND encode)

CodingKeys (all = property name): `setupScript, archiveScript, deleteScript, runScript, scripts,
openActionID, worktreeBaseRef, worktreeBaseDirectoryPath, copyIgnoredOnWorktreeCreate,
copyUntrackedOnWorktreeCreate, pullRequestMergeStrategy`.

| JSON key | Rust type | Default | Decode | Encode |
|---|---|---|---|---|
| `setupScript` | `String` | `""` | decodeIfPresent ?? "" | always |
| `archiveScript` | `String` | `""` | decodeIfPresent ?? "" | always |
| `deleteScript` | `String` | `""` | decodeIfPresent ?? "" | always |
| `runScript` | `String` (legacy, read-only) | `""` | decodeIfPresent ?? "" | always — **derived** (see ▼), NOT the stored value |
| `scripts` | `Vec<ScriptDefinition>` | `[]` | lossy array w/ migration ▼ | always |
| `openActionID` | `String` | `"auto"` | decodeIfPresent ?? "auto" | always |
| `worktreeBaseRef` | `Option<String>` | `None` | decodeIfPresent (no `??`) | omitted when None |
| `worktreeBaseDirectoryPath` | `Option<String>` | `None` | decodeIfPresent | omitted when None |
| `copyIgnoredOnWorktreeCreate` | `Option<bool>` | `None` | decodeIfPresent ?? None | omitted when None |
| `copyUntrackedOnWorktreeCreate` | `Option<bool>` | `None` | decodeIfPresent ?? None | omitted when None |
| `pullRequestMergeStrategy` | `Option<PullRequestMergeStrategy>` | `None` | decodeIfPresent ?? None | omitted when None |

**`scripts` decode (legacy migration):** Use lossy-array decode (§3.13):
- key **absent** (returns `nil`): if legacy `runScript` non-empty ⇒ `scripts = [ScriptDefinition(kind:
  run, command: runScript)]`; else `[]`.
- key **present but corrupt** (returns `[]`): `scripts = []`.
- key present & valid ⇒ the decoded array (element failures dropped).

**`runScript` encode (legacy bridge):** write
`derivedRunScript = scripts.first(where kind == run)?.command ?? ""`. ⚠ Deliberately falls back to
empty string (NOT the stored legacy `runScript`) so removing all run scripts signals removal to
older clients. Note `copy*OnWorktreeCreate` and `pullRequestMergeStrategy` are `Option` here so a
repo can **inherit** the global value when `None` (3-state) vs. the non-optional global versions.

### 3.13 `Lossy<T>` + `decodeLossyArrayIfPresent`

`Lossy<T>` wraps a decode: on element decode error, capture `None` and log a generic warning
(must NOT include the raw value/error text — it can contain user script names/commands; keep logs
sanitized). `decodeLossyArrayIfPresent(forKey:)` semantics:
- key **absent** ⇒ `None` (lets caller run legacy migration).
- key **present but not decodable as an array** ⇒ `Some(vec![])` (empty) + warning.
- key present & array ⇒ `Some(values)` with element failures dropped (compactMap).

Rust: a helper over `serde_json::Value` — `fn decode_lossy_array<T: DeserializeOwned>(obj: &Map,
key: &str) -> Option<Vec<T>>` returning `None` if key missing, `Some(vec![])` if present-but-not-array
or array-undecodable, else per-element `from_value` dropping `Err`.

### 3.14 `SettingsFile`  (top-level of `settings.json`; explicit CodingKeys; custom decode+encode)

| JSON key | Rust type | Default | Decode |
|---|---|---|---|
| `global` | `GlobalSettings` | `GlobalSettings::default` | decodeIfPresent ?? default |
| `repositories` | `Map<String, RepositorySettings>` | `{}` | decodeIfPresent ?? {} |
| `repositoryRoots` | `Vec<String>` | `[]` | decodeIfPresent ?? [] |
| `remoteRepositoryRoots` | `Vec<String>` | `[]` | decodeIfPresent ?? [] |
| `pinnedWorktreeIDs` | `Vec<String>` | `[]` | decodeIfPresent ?? [] |

`repositories` keys are **repository ids**: a local repo's standardized absolute path (e.g.
`/Users/x/proj`), or for a remote repo `host.authority + path` (see §3.16). JSON object keys may
contain `/` and `@` — fine for JSON. Use `BTreeMap<String, RepositorySettings>` to match `.sortedKeys`.
Encode writes all five keys (always).

### 3.15 `AppShortcutOverride` (+ `ModifierFlags`)  — value type of `shortcutOverrides`

JSON object `{ keyCode, modifiers, isEnabled }`:
- `keyCode`: `u16` — **macOS Carbon virtual key code** (`kVK_*`). ⚠ Not portable to Linux/X11/Wayland
  evdev codes (see Risks).
- `modifiers`: integer **bit set** (`OptionSet` rawValue Int). Bits: `command = 1<<0`, `option = 1<<1`,
  `control = 1<<2`, `shift = 1<<3`. Use the `bitflags` crate; serialize as the integer rawValue.
- `isEnabled`: `bool` (default `true`). Sentinel `disabled = {keyCode:0, modifiers:0, isEnabled:false}`.

Everything else in `AppShortcutOverride.swift` (UCKeyTranslate layout lookup, SF-symbol display
strings, Ghostty keybind strings, system symbolic-hotkey reading) is macOS UI/keyboard plumbing —
**out of scope** for persistence; only the 3 persisted fields are a contract.

### 3.16 `AppShortcutID`  — key type of `shortcutOverrides` (CodingKeyRepresentable)

A closed enum serialized as a **stable string** used as a JSON object key. Stable keys:
`commandPalette, openSettings, checkForUpdates, showMainWindow, toggleLeftSidebar, revealInSidebar,
newWorktree, refreshWorktrees, archivedWorktrees, archiveWorktree, deleteWorktree,
confirmWorktreeAction, selectNextWorktree, selectPreviousWorktree, worktreeHistoryBack,
worktreeHistoryForward, openWorktree, revealInFinder, openRepository, addRemoteRepository,
openPullRequest, copyPath, runScript, stopRunScript, jumpToLatestUnread`, plus the **parametric**
`selectWorktree(Int)` ⇒ key `"selectWorktree<n>"` (e.g. `selectWorktree0`).
Decode of a key: if it starts with `selectWorktree` and the remainder parses as `Int` ⇒
`selectWorktree(n)`; else look up the map. ⚠ **Legacy alias:** the key `"openFinder"` also decodes to
`openWorktree` (old name). Unknown keys ⇒ the override entry is dropped (the `init?` returns nil).
Rust: model as an enum with a `stable_key()`/`from_stable_key()` and implement map (de)serialization;
or, simplest, persist `shortcutOverrides` as `HashMap<String, AppShortcutOverride>` at the wire layer
and convert to/from the enum in domain logic.

### 3.17 `JSONValue`  (general-purpose dynamic JSON, used by hook-settings code)

Recursive enum: `null | bool(bool) | int(i64) | double(f64) | string(String) | array(Vec<Self>) |
object(Map<String,Self>)`. Decode probe order is significant: nil → Bool → **Int → Double** → String →
array → object (so `1` decodes to `int`, `1.5` to `double`). Has literal conveniences and an
`init<T:Encodable>` bridge (encode any value then re-decode into `JSONValue`). Rust: just use
`serde_json::Value` (it already distinguishes int/float in `Number`); provide `from`/`accessor`
helpers (`as_array`, `as_object`, `as_str`) if needed.

### 3.18 `RemoteHost`  (referenced by RepositorySettingsKey; persisted elsewhere as part of remote ids)

JSON object `{ alias, username?, port? }` (`Codable` auto-synth; optionals omitted when nil):
- `alias`: `String` (ssh host or `~/.ssh/config` alias).
- `username`: `Option<String>`.
- `port`: `Option<i32>`.
Key derived strings (pure functions, reproduce exactly — they brand repository ids/keys):
- `sshDestination` = `username@alias` (or bare `alias`) — host left bare even for IPv6.
- `bracketedDestination` = like above but IPv6 host (contains `:`) wrapped in `[...]`.
- `authority` = `bracketedDestination` + `:port` **always when port set** (used for ids/keys).
- `displayAuthority` = `bracketedDestination` + `:port` **only when port set and ≠ 22**.
- `sshOptionArguments` = `["-p", port]` when port set, else `[]`.
- `init?(authority:)` parses `[user@]host[:port]`, IPv6-bracket aware (round-trips `authority`).

### 3.19 `SkillAgent`  `enum: String` — `claude, codex, copilot, kiro, opencode, pi`.
Per-case: `configDirectoryName` (`.claude`, `.codex`, `.copilot`, `.kiro`, `.config/opencode`,
`.pi/agent`), `displayName` (Claude Code / Codex / Copilot CLI / Kiro / OpenCode / Pi), `assetName`
(`*-mark`). These are used by the agent-integration installers (separate subsystem); the enum itself
is a small string contract.

---

## 4. Persistence behavior, algorithms & invariants

### 4.1 Storage seams (DI traits)

Swift defines `swift-dependencies` clients; port each to a Rust **trait + live impl** (plus an
in-memory impl for tests):

- `SettingsFileStorage` = `{ load(path) -> Result<Vec<u8>>, save(bytes, path) -> Result<()> }`.
  Live `load` = read file; live `save` = `SymlinkPreservingFileWriter::write` (§4.4).
  Suggested: `trait SettingsFileStorage { fn load(&self, p: &Path) -> io::Result<Vec<u8>>; fn
  save(&self, data: &[u8], p: &Path) -> io::Result<()>; }`.
- `RepositoryLocalSettingsStorage` = same shape, for `<repoRoot>/supacode.json`. Live `save`:
  create parent dir (`create_dir_all`), then **plain atomic write that does NOT follow symlinks**
  (temp + rename in the same dir) — security: the repo is potentially untrusted; a symlink at
  `supacode.json` must be replaced, not written through (avoid arbitrary-file overwrite).
- File-absent contract: live `load` of a missing file must surface a "not found" error so callers
  can distinguish "fresh start" from a real read error (the in-memory test doubles throw
  `fileReadNoSuchFile` / `.missing` accordingly).

### 4.2 Global `SettingsFile` load/save (was `SettingsFileKey: SharedKey`)

Port the Swift `@Shared(.settingsFile)` reactive store as a Rust **in-memory cached document**
guarded by a `Mutex`/`RwLock` inside the settings service, persisted to `settingsURL`.

- **Load:** read `settingsURL`; if read **and** decode both succeed ⇒ use it. On **any** failure
  (missing file, unreadable, or invalid JSON — e.g. `"{"`), fall back to `initialValue ?? SettingsFile::default`,
  **write that default to disk**, and use it. (Confirmed by tests `loadWritesDefaultsWhenMissing`
  and `invalidJSONResetsToDefaults` — corrupt JSON is silently reset to defaults and rewritten.)
- **Save:** encode (pretty + sorted) ⇒ `storage.save(bytes, settingsURL)`.
- The Tauri layer should expose commands like `settings_get() -> SettingsFile`,
  `settings_update(patch)` / typed setters, and emit a `settings-changed` event so Leptos signals
  refresh. Writes should be debounced/serialized through the lock.

### 4.3 Per-repository settings load/save (was `RepositorySettingsKey: SharedKey`)

Key identity: `rootURL` (standardized) + optional `RemoteHost`. `repositoryID` =
`host.authority + standardizedPath` when remote, else `standardizedPath`.

- **Load** (precedence):
  1. If **local** (host == None): try `repositoryLocalSettingsStorage.load(<root>/supacode.json)`.
     - if read succeeds and decodes ⇒ return that `RepositorySettings`.
     - if read succeeds but decode fails ⇒ log warning (include the path; the file content is the
       user's own repo file) and fall through.
  2. Read `settingsFile.repositories[repositoryID]`. If present ⇒ return it. If absent ⇒ insert
     `default` (or `initialValue`) into the in-memory `repositories` map and return it.
  - Remote repos (host set) **never** touch local disk — the synthetic `rootURL` points at the
    remote path; only the global `repositories` map backs them.
- **Save** (mirror load):
  1. If **local** AND a `supacode.json` **already exists** at `<root>/supacode.json` (probe by
     attempting a load): encode (pretty+sorted) and write it back via the non-symlink-following
     local storage. (Note: it only writes the local file if one already exists; it does not create
     a new `supacode.json` on first save — first save of a repo without an existing file goes to the
     global map.)
  2. Otherwise write into `settingsFile.repositories[repositoryID]` (which persists via §4.2).

### 4.4 `SymlinkPreservingFileWriter` (live global save path)

`write(data, url)`:
1. Resolve `url` through its symlink chain to the **real target** file (`resolvedTarget`):
   - Walk: if current path is not a symlink (or doesn't exist) ⇒ that's the target. If it's a
     symlink, read its destination; relative targets resolve against the link's real parent dir,
     absolute targets are used as-is; continue.
   - Cycle detection: track visited link paths; revisiting ⇒ error `symbolicLinkCycle`.
   - Depth cap: `maxFollowedSymbolicLinks = 32` (matches kernel `MAXSYMLINKS`/`ELOOP`); exceeding ⇒
     error `symbolicLinkChainTooDeep`. Refuse rather than write a file the loader can't read back.
3. `create_dir_all(url.parent())` — only the **link's own** parent, never fabricate a symlink
   target's parent tree.
4. Atomic temp-file + rename **in the target's directory**, so a symlink at `url` is written
   *through* and preserved (the link keeps pointing at the now-updated real file).
Also `moveAside(at, to)`: relocate the resolved target (or the link itself if it can't be resolved),
leaving the link dangling for the next write to recreate. Rust: implement with `std::os::unix`
(`symlink_metadata`, `read_link`) + a temp file in the same dir + `rename`. This is the **opposite**
policy from the per-repo writer (which intentionally does NOT follow symlinks).

### 4.5 Roots / pinned IDs normalization (`RepositoryPersistenceKeys`)

Three derived lists are persisted in `settings.json` and normalized on every load **and** save:

- `RepositoryPathNormalizer::normalize(&str) -> Option<String>`: trim; empty ⇒ `None`; if it does
  **not** start with `/` ⇒ it's a remote id, return the trimmed string unchanged (do NOT run it
  through filesystem standardization, which would mangle a `user@host/path`); else standardize the
  file URL and return the plain path. **Invariant:** every repo/worktree id at rest goes through
  this so string comparisons against live `Repository.ID`/`Worktree.ID` stay consistent.
- `normalize(&[String]) -> Vec<String>`: map `normalize`, drop `None`, **order-preserving dedupe**.
- `normalizeDictionaryKeys(map<String,Date>)`: normalize keys; on collision keep the **greater
  (more recent) Date**.
- `RepositoryRootsKey` and `PinnedWorktreeIDsKey` use `RepositoryPathNormalizer::normalize` on
  load+save (and rewrite the in-memory settings if normalization changed anything).
- `RemoteRepositoryRootsKey` uses its **own** simpler `normalize`: trim + order-preserving dedupe,
  **no** path standardization (remote ids are `user@host:path`, not filesystem paths).

---

## 5. External interactions

- **Files read/written** (all via the storage seams):
  - `~/.supacode/settings.json` — read on load, written on load-miss/corruption and on every save.
  - `<repoRoot>/supacode.json` — per-repo override, read on repo-settings load, written back only if
    it already exists.
  - Parent directories created on demand (`~/.supacode/` for the global file; the repo root already
    exists for `supacode.json`).
- **Symlinks**: global write follows them (preserve link into a dotfiles repo); repo write does not.
- **Env / home**: resolves `$HOME` (macOS `homeDirectoryForCurrentUser`). Tilde expansion in
  worktree-base-path normalization.
- **No** network, sockets, git, or subprocess calls in this subsystem. (Related fields feed other
  subsystems: `pullRequestMergeStrategy.ghArgument` → `gh pr merge`; `defaultEditorID` → editor
  launch; `RemoteHost` → `ssh`. Those live in other crates.)
- **Logging**: `SupaLogger("Settings")` / `SupaLogger("Shortcuts")` warnings; ⚠ **must not log raw
  user values** (script names/commands, color hex, decode-error descriptions) — Swift deliberately
  sanitizes these. Use a `tracing` target like `supacode::settings` with sanitized messages.

---

## 6. Recommended Rust mapping

- **Crate:** `supacode-settings` (lib). Suggested modules:
  - `models/` — one file per type: `global_settings.rs`, `repository_settings.rs`,
    `script_definition.rs` (+`ScriptKind`, `ScriptScope`), `repository_color.rs`, `enums.rs`
    (`AppearanceMode`, `UpdateChannel`, `ConfirmQuitMode`, `PullRequestMergeStrategy`,
    `MergedWorktreeAction`, `AutomatedActionPolicy`, `AutoDeletePeriod`), `settings_file.rs`,
    `shortcut.rs` (`AppShortcutId`, `AppShortcutOverride`, `ModifierFlags`), `remote_host.rs`,
    `skill_agent.rs`, `json_value.rs` (or just re-export `serde_json::Value`).
  - `paths.rs` — `SupacodePaths` equivalents as free functions returning `PathBuf`.
  - `persistence/` — `SettingsStore` (holds the cached `SettingsFile` behind `RwLock`, load/save,
    default-on-corruption), `repository_settings.rs` (per-repo precedence logic), `normalizer.rs`
    (`RepositoryPathNormalizer`), `atomic_write.rs` (`symlink_preserving_write`,
    `plain_atomic_write`), and the storage traits.
- **Traits (DI seams):** `trait SettingsFileStorage`, `trait RepositoryLocalSettingsStorage`, each
  with a `LiveFsStorage` and an `InMemoryStorage` test double.
- **Crates:** `serde`, `serde_json` (pretty 2-space; sorted keys via `BTreeMap` + canonical writer),
  `uuid` (⚠ serialize **uppercased** to match Swift), `bitflags` (ModifierFlags), `thiserror`
  (errors incl. `SymlinkCycle`, `SymlinkChainTooDeep`), `tracing` (sanitized logs), `dirs` or
  `$HOME` for home dir, `tempfile`/manual temp+rename for atomic writes, `parking_lot` for locks.
- **Decode strategy:** for `GlobalSettings` and `RepositorySettings`, implement
  `Deserialize` manually (or via an intermediate `serde_json::Value`) to reproduce: per-field
  defaults, the `terminalThemeSyncEnabled` missing⇒false quirk, `AutoDeletePeriod` int-mapping,
  lossy `scripts`/`globalScripts` arrays, the `runScript`→`scripts` migration, and the three legacy
  bool migrations (`automaticallyArchiveMergedWorktrees`, `allowArbitraryDeeplinkInput`,
  `confirmBeforeQuit`). A plain `#[serde(default)]` derive is insufficient.
- **Tauri surface:** commands `settings_get`, `settings_set_*` (or a single `settings_apply(patch)`),
  `repository_settings_get(root, host?)`, `repository_settings_set(...)`; event `settings-changed`.
  Leptos holds the decoded `SettingsFile` in a signal/store and re-fetches on the event.

---

## 7. Risks / Linux-vs-macOS differences / redesign needed

1. **`AppShortcutOverride.keyCode` is a macOS Carbon virtual key code (`kVK_*`).** It is meaningless
   on Linux (X11 keysyms / Wayland xkb / evdev). Any persisted `shortcutOverrides` from macOS users
   are non-portable. Redesign the shortcut model to a platform-neutral representation (e.g. a
   logical key name + modifier bitset, like the Ghostty keybind strings the Swift already derives);
   keep `ModifierFlags` bits and `isEnabled`. If round-tripping old files matters, store the raw
   `keyCode` opaquely and translate in the UI layer; otherwise treat the macOS map as legacy and
   migrate to a new schema. The entire UCKeyTranslate / TIS / symbolic-hotkeys machinery is
   macOS-only and has no Linux equivalent — reimplement conflict detection against the desktop
   environment or drop it initially.
2. **SF Symbol names** (`ScriptKind.defaultSystemImage`, `ScriptDefinition.systemImage`) and
   AppKit/SwiftUI colors (`RepositoryColor.color`/`nsColor`) are Apple-specific. Persist the strings
   as-is (contract) but resolve to web icons/CSS colors in Leptos. `OpenWorktreeAction` (editors)
   keys off macOS **bundle identifiers** and `NSWorkspace` — the whole editor-detection mechanism
   needs a Linux rewrite (desktop files / `$PATH` lookup / xdg). Only the persisted `defaultEditorID`
   string (incl. sentinel `"auto"`) and the `settingsID` slugs (`"vscode"`, `"zed"`, …) are
   contract; their availability/launch logic must be redesigned.
3. **UUID case:** Swift `JSONEncoder` writes UUIDs **uppercase**; the `uuid` crate defaults to
   lowercase. Force uppercase on serialize (and accept either on parse) or persisted `ScriptDefinition.id`
   values will differ from existing files. Same care for any new UUIDs written.
4. **`.sortedKeys` output ordering:** serde does not sort struct field keys. Not required for
   correctness, but to keep settings.json diffs/dotfiles stable across the Swift→Rust transition,
   emit keys sorted (canonical `serde_json::Value` pass or `BTreeMap`).
5. **`URL.standardizedFileURL` vs Rust path normalization:** Swift's standardization cleans `.`/`..`
   without resolving symlinks and tolerates non-existent paths. `Path::canonicalize` differs (resolves
   symlinks, requires existence). Implement manual normalization to preserve the exact id strings used
   as map keys, or repository-settings lookups will miss.
6. **Symlink-preserving atomic write** relies on Unix symlink semantics; portable but must use
   `std::os::unix` APIs and the 32-link cap. The security-sensitive distinction (global writer
   **follows** symlinks; per-repo writer **must not**) is a deliberate contract — preserve it.
7. **Number type fidelity in `JSONValue`** (int-before-double probe) is already handled by
   `serde_json::Value::Number`; just don't coerce everything to `f64`.
8. **Reactive store:** TCA `@Shared`/`SharedKey` gave automatic propagation. In Rust+Leptos this
   becomes an explicit cached document + Tauri event; ensure writes are serialized (single lock) and
   the in-memory `repositories` map is the source of truth between disk writes, matching the Swift
   "insert default into map on first read" behavior.
9. **`DEBUG`-only `AutoDeletePeriod.immediately = 0`:** decide whether to accept `0` in release
   builds; safest is to accept-and-store it but gate it out of the UI, to avoid rejecting a value a
   debug build wrote.
