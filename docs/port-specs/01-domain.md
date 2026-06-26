# Porting Spec 01 — Domain Models

Source root: `/home/alfred/delme/supacode/supacode/Domain/` plus
`/home/alfred/delme/supacode/SupacodeSettingsShared/Models/RemoteHost.swift`
and (for cross-reference) `RepositoryColor.swift`, `SidebarState.swift`,
`Clients/Deeplink/DeeplinkClient.swift`.

## 1. Purpose & responsibilities

The Domain layer holds the core, mostly-pure value types that the whole app
reasons about: a `Repository` and its `Worktree`s, branded string IDs, the
local-vs-remote `Location` enums, the `RemoteHost` SSH descriptor, plus a set of
in-memory UI/progress value types (worktree creation progress, sidebar grouping,
deeplink actions). These types own two compatibility contracts that **must** be
preserved byte-for-byte: (a) the **ID derivation** from a location (local path vs
`user@host:port/path`), because IDs are the persistence keys in `sidebar.json`
and `repositorySettings`, and (b) the **`supacode://` deeplink URL grammar**.
The types are intentionally side-effect-free except for two `FileManager`
probes (`Repository.isGitRepository(at:)` and the `static name(for:)` helper).

Important framing for the Rust port: **`Repository` and `Worktree` are NOT
directly serialized to disk.** They are in-memory domain values rebuilt on every
load from the filesystem/git. Persistence happens via their derived **ID
strings** used as keys in separate persisted structures (sidebar layout, repo
settings — separate subsystems). So serde on `Repository`/`Worktree` is only
needed for the Tauri IPC boundary, not for file compatibility. The
file-compatibility contracts live in the ID-derivation rules and in
`RemoteHost`/`RepositoryColor`/`SplitDirection`/`BucketID` wire encodings.

---

## 2. Data types (fields, Rust mapping, serde notes)

### 2.1 `RepositoryID` / `WorktreeID` (branded string IDs)
File: `RepositoryIdentity.swift`.

- Swift: two distinct `struct`s, each a thin wrapper `let rawValue: String`,
  `Hashable, Sendable, Codable, CustomStringConvertible`. Custom `Codable`
  encodes/decodes as a **single JSON string** (singleValueContainer), not an
  object. `description == rawValue`.
- They are compiler-distinct so a repo id can't be passed where a worktree id is
  expected — keep that nominal distinction in Rust.
- Rust:
  ```rust
  #[derive(Clone, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
  #[serde(transparent)]
  pub struct RepositoryId(pub String);
  // same for WorktreeId
  ```
  `#[serde(transparent)]` reproduces the single-string encoding. Implement
  `Display` = the inner string. Consider a `newtype!` macro to avoid duplication
  but keep the two types nominally separate (do NOT make them one alias).
- `SidebarItemID` (`SidebarItemID.swift`) is just `typealias SidebarItemID =
  Worktree.ID`. In Rust use `WorktreeId` directly; no new type.

### 2.2 `RepositoryKind`
File: `RepositoryIdentity.swift`. Swift enum `{ case git; case folder }`,
`Hashable, Sendable`. **Not `Codable`** in Swift — it's a runtime classification
recomputed on load (a dir can be (un)initialized as git), never persisted.
- Rust: `enum RepositoryKind { Git, Folder }`. Derive `Serialize/Deserialize`
  anyway for IPC; suggested serde rename to lowercase `"git"`/`"folder"` for a
  clean JS shape. Helper `is_git()`.

### 2.3 `RemoteHost`
File: `SupacodeSettingsShared/Models/RemoteHost.swift`. **`public`,
`Codable, Hashable, Sendable`.** This one IS persisted (embedded in remote
repo/worktree settings) and is the heart of remote-id branding.

Fields:
| Swift field | Type | Rust type | serde |
|---|---|---|---|
| `alias` | `String` (ssh host or `~/.ssh/config` alias) | `String` | key `"alias"` |
| `username` | `String?` | `Option<String>` | key `"username"`, **omitted when `nil`** |
| `port` | `Int?` | `Option<u16>` (Swift `Int`; ports fit u16) | key `"port"`, **omitted when `nil`** |

Swift's synthesized `Codable` uses `encodeIfPresent`/`decodeIfPresent` for
optionals, so `username`/`port` keys are absent when `nil`. In Rust:
`#[serde(skip_serializing_if = "Option::is_none", default)]` on both.

Derived/computed (no stored state — reimplement as methods):
- `sshDestination` → `"<username>@<alias>"` if `username` non-empty else `alias`.
  **Host left bare even for IPv6** (ssh CLI wants `user@::1`, not bracketed).
- `bracketedDestination` (private) → host bracketed iff `alias.contains(":")`
  (IPv6 literal → `[::1]`), prefixed with `username@` when username non-empty.
- `displayAuthority` → `bracketedDestination`, append `":<port>"` **only when
  `port != nil && port != 22`** (human-facing; default port hidden).
- `authority` → `bracketedDestination`, append `":<port>"` **whenever `port !=
  nil`** (always folds in the port, even 22). **This is the id-bearing form.**
  Two hosts differing only by port get distinct IDs. Always shell/URL-safe.
- `sshOptionArguments` → `[]` when no port, else `["-p", port.to_string()]`.
- `init?(authority:)` — inverse of `authority`, parses `[user@]host[:port]`:
  1. trim whitespace; empty → `None`.
  2. split on **last** `@` → `user` (before) / `hostPort` (after). No `@` →
     `user = None`, whole string is `hostPort`. Empty `hostPort` → `None`.
  3. If `hostPort` starts with `[` and has a `]`: host = inside brackets;
     remainder after `]` — if it starts with `:`, parse the rest as port
     (`Int`, may fail → port `None`).
  4. Else if there's a **last** `:` whose suffix parses as an `Int`: host =
     before colon, port = parsed. (Note: requires a *parseable* integer; a
     trailing `:foo` is treated as part of the host.)
  5. Else: host = whole `hostPort`, port `None`.
  6. Empty host → `None`. `username` set to `None` when the parsed user is empty.
- Rust mapping: `RemoteHost { alias, username, port }` + methods
  `ssh_destination()`, `display_authority()`, `authority()`,
  `ssh_option_args()`, and `fn parse_authority(&str) -> Option<RemoteHost>`.
  **Port parsing must match Swift's `Int(...)`** (base-10, sign allowed but
  practically positive). IPv6 bracket handling is load-bearing for round-trip.

### 2.4 `RepositoryLocation`
File: `RepositoryIdentity.swift`. Swift enum, `Hashable, Sendable` (not Codable).
Cases:
- `.local(URL)` — on-disk path.
- `.remote(RemoteHost, path: String)` — host + absolute remote path string.

Computed:
- `host` → `Option<RemoteHost>`.
- `localRootURL` → `Some(path)` for local, `None` for remote. **Use this for all
  filesystem work; structurally impossible to FileManager a remote path.**
- `displayURL` → local: the URL; remote: synthetic `file://` over `path`
  (`URL(fileURLWithPath: path)`). Display / settings-key only.
- `path` → the raw path string (local: `url.path`, remote: `path`).
- **`id: RepositoryID`** (the contract):
  - local → `RepositoryID(url.path(percentEncoded:false))` = the bare absolute
    path, always begins with `/`.
  - remote → `RepositoryID(host.authority + path)` =
    `"[user@]host[:port]" + "/abs/path"` (authority never starts with `/`).
  - The two ID spaces never collide (leading-`/` discriminates).
- `static normalizedRemotePath(path)` → trim whitespace, then strip trailing
  `/` repeatedly **while length > 1** (so root `"/"` is preserved). Keeps the
  derived id stable across cosmetic edits.
- `static parse(persistedID:) -> RepositoryLocation?` (inverse of `.id`):
  - starts with `/` → `.local(URL(fileURLWithPath: persistedID))`.
  - else find **first** `/`; authority = substring before, path = from the `/`
    onward (path includes the leading slash). `RemoteHost::parse_authority` the
    authority; on failure → `None`. No `/` at all → `None`.

Rust mapping:
```rust
pub enum RepositoryLocation {
    Local(PathBuf),
    Remote { host: RemoteHost, path: String },
}
```
Methods: `host()`, `local_root() -> Option<&Path>`, `display_path()`, `path()
-> &str`, `id() -> RepositoryId`, `parse_persisted(&str) -> Option<Self>`,
`normalize_remote_path(&str) -> String`. **Path → id must use the path string
exactly as stored (no canonicalization here).** See risks re: percent-encoding.

### 2.5 `WorktreeLocation`
File: `RepositoryIdentity.swift`. Carries both working dir and repo root bound to
one host. Cases:
- `.local(workingDirectory: URL, repositoryRoot: URL)`
- `.remote(RemoteHost, workingDirectory: String, repositoryRoot: String)`

Computed mirrors `RepositoryLocation`:
- `host`, `localWorkingDirectory: Option<PathBuf>`, `workingDirectory` (URL /
  synthetic file://), `repositoryRootURL`, `workingDirectoryPath: String`.
- `repositoryLocation` → the owning repo's `RepositoryLocation` (same host,
  repository-root path): local→`.local(repoRoot)`, remote→`.remote(host, path:
  repoRoot)`.
- **`id: WorktreeID`** (contract):
  - local → `WorktreeID(workingDirectory.path(percentEncoded:false))`.
  - remote → `WorktreeID(host.authority + workingDirectory)`.
  - **Independent of git-vs-folder.** A folder synthetic and a git main worktree
    at the same path share the id (mutually exclusive per path at a moment);
    `Worktree.kind` carries the runtime classification, NOT the id.

Rust mapping:
```rust
pub enum WorktreeLocation {
    Local { working_dir: PathBuf, repo_root: PathBuf },
    Remote { host: RemoteHost, working_dir: String, repo_root: String },
}
```

### 2.6 `Repository`
File: `Repository.swift`. `Identifiable, Hashable, Sendable` (in-memory only).

Stored fields:
| Field | Swift type | Rust type | Notes |
|---|---|---|---|
| `location` | `RepositoryLocation` | `RepositoryLocation` | source of truth |
| `kind` | `RepositoryKind` | `RepositoryKind` | flips freely on reload |
| `name` | `String` | `String` | display name |
| `worktrees` | `IdentifiedArrayOf<Worktree>` | `IndexMap<WorktreeId, Worktree>` or `Vec<Worktree>` w/ unique-id invariant | **ordered**, keyed by `Worktree.id` |
| `id` | `RepositoryID` | `RepositoryId` | **derived** from `location.id` in the designated init; stored only so legacy/test sites can pass it |

Computed: `host` (=`location.host`), `isGitRepository` (`kind == .git`),
`rootURL` (=`location.displayURL`), `localRootURL` (=`location.localRootURL`),
`initials` (= `Self.initials(from: name)`).

Constructors:
- Designated `init(location:kind:name:worktrees:)` → `id = location.id`.
- Back-compat `init(id:rootURL:name:worktrees:isGitRepository:host:)` builds
  `location` from `rootURL`+`host` (remote uses `rootURL.path`), and **trusts the
  passed `id`**. Port: provide a `from_root_url(...)` constructor but prefer the
  location-first path; the explicit-id form is only for tests.
- `withWorktrees(_)` → copy preserving `location`/`kind`/`name`, swap worktrees.

Static helpers (pure, reimplement exactly):
- **`isGitRepository(at rootURL) -> bool`** — approximates git's
  `is_git_directory()`:
  1. `lastPathComponent == ".bare" || ".git"` → `true` (cheap short-circuit).
  2. `rootURL/.git` exists (file OR dir) → `true`.
  3. Else require **all of**: `rootURL/HEAD` exists **and is a regular file**
     (a `HEAD` *directory* disqualifies), AND `rootURL/objects` exists, AND
     `rootURL/refs` exists. Then `true`.
  4. Else `false`. Pure filesystem probe; safe off-main-thread.
- **`folderWorktreeID(for rootURL) -> WorktreeId`** =
  `WorktreeID(RepositoryLocation.local(rootURL.standardizedFileURL).id.rawValue)`
  = the **standardized** absolute path. Equals the owning folder-repo id, so it
  round-trips; can't collide with a git worktree (a path is git xor folder).
- **`sidebarDisplayName(custom:fallback:)`** → trim `custom`
  (whitespaces+newlines); if empty/None → `fallback`, else trimmed value.
- **`name(for rootURL) -> String`** → `lastPathComponent`; if it is `.bare` or
  `.git`, use the **parent** dir's name when non-empty and not `/`; if the
  component is empty, use the full path string.
- **`initials(from name) -> String`** → split `name` into runs of
  letters/digits (any non-alphanumeric is a separator). If ≥2 runs → first char
  of run[0] + first char of run[1]. If 1 run → first 2 chars of it. If 0 runs →
  first 2 chars of `name`. **Uppercase** the result. (Unicode-aware: Swift
  `Character.isLetter/.isNumber`. In Rust use `char::is_alphabetic() ||
  is_numeric()` and operate on `chars()`, not bytes.)

### 2.7 `Worktree`
File: `Worktree.swift`. `Identifiable, Hashable, Sendable` (in-memory only).

Stored fields:
| Field | Swift type | Rust type | Notes |
|---|---|---|---|
| `id` | `WorktreeID` | `WorktreeId` | **derived** from `location.id` |
| `location` | `WorktreeLocation` | `WorktreeLocation` | source of truth |
| `kind` | `RepositoryKind` | `RepositoryKind` | git vs folder synthetic |
| `name` | `String` | `String` | branch/display name |
| `detail` | `String` | `String` | secondary line |
| `createdAt` | `Date?` | `Option<OffsetDateTime>` / `Option<i64>` | optional |
| `isMissing` | `Bool` (default `false`) | `bool` | admin entry exists, working dir gone on disk → orphan UI |
| `isAttached` | `Bool` (default `true`) | `bool` | `false` for detached-HEAD git worktrees and folder synthetics; gates branch-targeted actions (`git branch -m`) |

Computed: `host`, `workingDirectory` (display/env URL), `repositoryRootURL`,
`localWorkingDirectory: Option`, `isFolder` (`kind == .folder`).

Constructors: designated `init(location:kind:name:detail:createdAt:isMissing:
isAttached:)` → `id = location.id`; back-compat `init(id:kind:...workingDirectory:
repositoryRootURL:...host:)` builds the location. `renamed(_ newName)` → copy
with new `name`, preserving `location` (hence id+host) and everything else.

`scriptEnvironment` (extension) — base env for Supacode scripts:
- `SUPACODE_WORKTREE_PATH` = `workingDirectory.path` (percent-decoded).
- `SUPACODE_ROOT_PATH` = `repositoryRootURL.path` (percent-decoded).
Port as `fn script_environment(&self) -> BTreeMap<String,String>` (supplemented
per-surface elsewhere). Keep these exact env var names — scripts depend on them.

### 2.8 `WorktreeTaskStatus`
File: `WorktreeTaskStatus.swift`. `enum { idle, running }`, `Equatable`. Not
Codable, in-memory. Rust: `enum WorktreeTaskStatus { Idle, Running }`.

### 2.9 `SplitDirection` (+ `TerminalSplitMenuDirection`)
File: `SplitDirection.swift`.
- `SplitDirection { horizontal, vertical }`, `Equatable, Sendable`. Custom
  string-backed:
  - `init?(rawValue:)` accepts `"horizontal"`/`"h"` → horizontal,
    `"vertical"`/`"v"` → vertical, else `nil`.
  - `rawValue` always emits the **long** form (`"horizontal"`/`"vertical"`).
  - `Codable` encodes `rawValue` (long form) as a single string; decode goes
    through `init?(rawValue:)` (so `"h"`/`"v"` also decode) and throws on
    anything else.
  - Rust: `enum SplitDirection { Horizontal, Vertical }`. Implement
    `from_raw(&str)` accepting both forms, `as_raw()` returning long form, and a
    custom `Serialize` (long form) / `Deserialize` (accept both). Keep in sync
    with the CLI's `CLISplitDirection`.
- `TerminalSplitMenuDirection { right, left, down, up }`, `CaseIterable`. Pure
  presentation: `ghosttyBinding` (`"new_split:right"` etc.),
  `systemImage` (SF Symbol — **macOS-only, redesign for Linux/web icons**),
  `title` (`"Split Right"`...), `menuBarTitle` (`"Split Terminal Right"`...).
  Port the 4 cases + the binding/label strings; **drop the libghostty
  `new_split:*` bindings** (no libghostty in the Rust port — split is handled by
  the PTY/xterm.js pane manager). Map to your own split command instead.

### 2.10 `RepositoryColor` (cross-ref, `SupacodeSettingsShared`)
File: `RepositoryColor.swift`. `public enum`, `Hashable, Sendable, Codable`.
Cases: `red, orange, yellow, green, teal, blue, purple, custom(String)`.
- **Wire format (single JSON string):** predefined → lowercase name
  (`"red"`...`"purple"`); `.custom(hex)` → the hex string `#RRGGBB` or
  `#RRGGBBAA`, **uppercased** when constructed via `parse`.
- `parse(raw)`: lowercased match against the 7 names; else require `raw` starts
  with `#` and is valid hex (6 or 8 hex digits after `#`) → `.custom(raw.
  uppercased())`; else `nil`.
- Custom `Codable`: encode = `rawValue`; decode = `parse` or **throw**
  `dataCorrupted`. (Note: callers like `SidebarState.Item`/`Bucket` wrap the
  decode in `try?` so a bad color drops the field instead of failing the row.)
- `predefined` = the 7 non-custom cases in listed order.
- `color`/`nsColor`/`displayName` are AppKit/SwiftUI — **Linux/web redesign**:
  map the 7 names to CSS colors / a palette; parse `#RRGGBB[AA]` for custom.
- Rust:
  ```rust
  pub enum RepositoryColor { Red, Orange, Yellow, Green, Teal, Blue, Purple, Custom(String) }
  ```
  custom Serialize/Deserialize matching the wire format; `parse`, `as_raw`,
  `predefined()`. Hex validation: strip `#`, len 6 or 8, all hex.

### 2.11 `PendingWorktree`
File: `PendingWorktree.swift`. In-memory only (`Identifiable, Hashable`).
- `id: Worktree.ID`, `repositoryID: Repository.ID`,
  `progress: WorktreeCreationProgress`, `customization: Customization?`.
- Nested `Customization { title: String?; color: RepositoryColor? }`.
- Travels with an in-flight creation so the user-typed title/color show on the
  pending row; on success copied into the bucketed sidebar `Item`, on failure
  dropped. Rust: plain struct in the worktree-creation feature state.

### 2.12 `WorktreeCreationProgress` + `WorktreeCreationStage`
File: `WorktreeCreationProgress.swift`. In-memory, `Hashable, Sendable`.

`WorktreeCreationStage` enum: `loadingLocalBranches, choosingWorktreeName,
checkingRepositoryMode, resolvingBaseReference, fetchingOrigin, creatingWorktree`.

`WorktreeCreationProgress` fields (all the `Option`s default `None`,
`outputLines` default `[]`):
`stage: WorktreeCreationStage`, `worktreeName: Option<String>`,
`baseRef: Option<String>`, `copyIgnored: Option<bool>`,
`copyUntracked: Option<bool>`, `ignoredFilesToCopyCount: Option<i64>`,
`untrackedFilesToCopyCount: Option<i64>`, `fetchRemoteName: Option<String>`,
`commandText: Option<String>`, `latestOutputLine: Option<String>`,
`outputLines: Vec<String>`.

Behavior (UI string derivation — can live in Rust or Leptos, but reproduce):
- `titleText` → `"Creating <name>"` when `worktreeName` non-empty else
  `"Creating worktree"`.
- `detailText` switch on stage: `loadingLocalBranches`→"Reading local branches";
  `choosingWorktreeName`→"Choosing available worktree name";
  `checkingRepositoryMode`→"Checking repository mode";
  `resolvingBaseReference`→`"Resolving base reference (<baseRefDisplay>)"`;
  `fetchingOrigin`→`"Fetching latest from <fetchRemoteName ?? \"remote\">"`;
  `creatingWorktree`→ last non-empty `outputLines.last`, else non-empty
  `latestOutputLine`, else a copy summary: build `["Copying <N> ignored files"]`
  when `copyIgnored==Some(true)` (count `ignoredFilesToCopyCount ?? 0`) and
  `"copying <N> untracked files"` when `copyUntracked==Some(true)`, joined by
  `" and "`; final string `"Creating from <baseRefBranchDisplay>."` optionally
  ` + " " + copySummary`.
- `baseRefDisplay` (private): `baseRef` if non-empty else `"HEAD"`.
- `baseRefBranchDisplay` (private): lowercase the display; `"main"`/`"origin/
  main"` → `"main branch"`; `"head"` → `"HEAD"`; else `"<baseRefDisplay>
  branch"`.
- `liveOutputLines` → `[]` unless stage == `creatingWorktree`; then
  `outputLines` if non-empty, else `[latestOutputLine]` if non-empty, else `[]`.
- `appendOutputLine(line, maxLines)` → set `latestOutputLine = line`,
  push to `outputLines`, then trim from the **front** so `len <= maxLines`.

### 2.13 `WorktreeLoadingInfo`
File: `WorktreeLoadingInfo.swift`. In-memory, `Hashable`.
- `name: String`, `repositoryName: Option<String>`, `kind: Kind`.
- `Kind` = `creating(Progress)` | `removing { isFolder: bool }`. (No
  `archiving` — archive routes through the terminal; `creating` is git-only.)
- `Progress { statusTitle: Option<String>, statusDetail: Option<String>,
  statusCommand: Option<String>, statusLines: Vec<String> }`.
- Computed: `isFolder` (= `kind == .removing(isFolder:true)`),
  `progress` (Some when `creating`), `actionLabel`
  (`creating`→"Creating", `removing`→"Removing").

### 2.14 `SidebarItemID`
`typealias SidebarItemID = Worktree.ID`. Use `WorktreeId`.

### 2.15 `SidebarGrouping` + `SidebarBucket`
File: `SidebarGrouping.swift`. Render-order projection (in-memory, `Equatable,
Sendable`).
- `SidebarGrouping { bucketsByRepository: OrderedDictionary<RepositoryID,
  BucketGrouping> }`, plus `static empty`.
- `BucketGrouping { items: [SidebarBucket: [SidebarItemID]] }` — **pre-seeds all
  three buckets** (`pinned`, `unpinned`, `archived`) to `[]` so an empty bucket
  is distinct from an absent one. Subscript defaults missing bucket to `[]`.
- `typealias SidebarBucket = SidebarState.BucketID`.
- Rust: `struct SidebarGrouping { buckets_by_repository: IndexMap<RepositoryId,
  BucketGrouping> }`; `BucketGrouping { items: BTreeMap<SidebarBucket,
  Vec<WorktreeId>> }` pre-seeded, or a struct with three explicit `Vec`s. This
  is a derived projection — rebuilt, never mutated directly. Invariant: every id
  in any bucket is also a key in the feature's `sidebarItems`.

`SidebarState.BucketID` (cross-ref, `SidebarState.swift`): `enum`,
**`String`-raw `Codable`**: `pinned`, `unpinned`, `archived` → `"pinned"`,
`"unpinned"`, `"archived"`. These are JSON object keys in `sidebar.json`. Rust:
`enum SidebarBucket { Pinned, Unpinned, Archived }` with serde rename to those
lowercase strings; needs to serialize as a **map key** (string).

### 2.16 `SidebarBranchNesting` (pure algorithm namespace)
File: `SidebarBranchNesting.swift`. Static-only namespace; the data layer behind
the sidebar's branch-nesting renderer (groups worktrees by `/`-separated branch
prefixes into a collapsible tree). **Pure, unit-testable — port verbatim.**

Types:
- `Row` enum, `Identifiable`:
  - `groupHeader { prefix: String, components: Vec<String>, depth: i32,
    isCollapsed: bool, leafDescendantIDs: Vec<WorktreeId> }`
  - `leaf { id: WorktreeId, depth: i32, displayName: Option<String> }`
  - `id` (stable identity): leaf → `"leaf:<id>"`, group → `"group:<prefix>"`
    (disjoint namespaces).
- `GroupIndicators { hasNotification: bool, runningScriptColors:
  Vec<RepositoryColor>, agents: Vec<AgentInstance> }`, `static maxIndicators =
  3`, `empty`, `isEmpty`. (`AgentInstance` is from the AgentPresence subsystem —
  `{ agent: SkillAgent, activity, surfaceID }`, `Hashable`; treat as an opaque
  external type here.)
- `LeafIndicatorSnapshot { hasUnseenNotifications: bool, runningScriptColors:
  Vec<RepositoryColor>, agents: Vec<AgentInstance> }`.

Functions:
- **`buildRows(itemIDs, branchNames: Map<WorktreeId,String>, collapsedPrefixes:
  Set<String>) -> Vec<Row>`**:
  1. Empty input → `[]`.
  2. **Sort** `itemIDs` ascending by `branchNames[id] ?? id.rawValue` using
     **case-insensitive localized compare** (`localizedCaseInsensitiveCompare`).
     This discards the bucket's drag-order in favor of alpha sort (the caller
     restores custom order when grouping is off).
  3. Build a trie (`PathNode`): for each id, split branch on `/`
     **omitting empty subsequences** (so `feature//x`, `/feature/x`, `feature/x/`
     normalize the same); empty branch name → top-level leaf with no grouping.
     Children keyed by raw component, **case-sensitive** (git refs are);
     `childOrder` preserves first-insertion order; `leafIDs` is a list (two
     worktrees can share a display path).
  4. Emit (DFS): at each node, leaves terminating here emit first (so `feature`
     precedes `feature/tools` descendants). Then for each child in `childOrder`:
     **chain-collapse** single-child internal nodes (one child, no leaf at the
     node) into one row, accumulating `addedComponents`. A node becomes a
     **groupHeader only when it actually branches**: `branchesAtCurrent =
     children.count + (leafIDs.empty ? 0 : 1) >= 2`. Header carries `prefix`
     (full slash-joined path from root), `addedComponents`, `depth`,
     `isCollapsed = collapsedPrefixes.contains(prefix)`, and all
     `leafDescendantIDs` (collected recursively in childOrder). If not collapsed,
     recurse with `depth+1` and `pathFromAncestorHeader = []` (reset). A
     single-child chain that terminates in leaves (no branch) emits **no header**;
     its leaves render with `displayName` = the tail components joined by `/`
     relative to the nearest ancestor header (or `None` at root / when grouping
     is conceptually off).
  - `displayName` for a leaf = `pathFromAncestorHeader.join("/")` or `None` if
    empty.
- **`aggregateIndicators(leafSnapshots) -> GroupIndicators`**: walk snapshots in
  order; `hasNotification |= snapshot.hasUnseenNotifications`; for colors and
  agents, dedupe (first-seen) and **cap each list at `maxIndicators` (3)** —
  stop adding to a list once it hits 3 but keep scanning. Preserve first-seen
  insertion order.
- **`ancestorPrefixes(branchName) -> Vec<String>`**: split on `/` (omit empty);
  if ≤1 component → `[]`; else for `end in 1..count` push `parts[..end].join
  ("/")` (i.e. `feature/tools/api` → `["feature", "feature/tools"]`).
  Case-sensitive. Used to uncollapse ancestors on reveal and to prune dead
  prefixes after removal.

Rust home: a pure `sidebar_nesting` module in the domain crate (compilable to
wasm so the Leptos frontend can call it directly, or invoked via a Tauri
command). `PathNode` is a private recursive helper. **No I/O, fully testable.**

### 2.17 `Deeplink` + `DeeplinkParser`
Files: `Deeplink.swift`, `Clients/Deeplink/DeeplinkClient.swift`. Parses
`supacode://` URLs into actions. **The grammar is an external compatibility
contract** (CLI builds these URLs; users bookmark them).

`Deeplink` enum, `Equatable, Sendable`:
- `open`
- `help`
- `worktree { id: WorktreeId, action: WorktreeAction }`
- `repoOpen { path: PathBuf }`
- `repoWorktreeNew { repositoryID: RepositoryId, branch: Option<String>,
  baseRef: Option<String>, fetchOrigin: bool, worktreeName: Option<String>,
  worktreePath: Option<String> }`
- `settings { section: Option<DeeplinkSettingsSection> }`
- `settingsRepo { repositoryID: RepositoryId }`
- `settingsRepoScripts { repositoryID: RepositoryId }`

`WorktreeAction` (nested) enum: `select, run, stop, runScript{scriptID: Uuid},
stopScript{scriptID: Uuid}, archive, unarchive, delete, pin, unpin,
tab{tabID: Uuid}, tabNew{input: Option<String>, id: Option<Uuid>},
tabDestroy{tabID: Uuid}, surface{tabID: Uuid, surfaceID: Uuid, input:
Option<String>}, surfaceSplit{tabID: Uuid, surfaceID: Uuid, direction:
SplitDirection, input: Option<String>, id: Option<Uuid>},
surfaceDestroy{tabID: Uuid, surfaceID: Uuid}`.

`DeeplinkSettingsSection` `String`-raw enum: `general, notifications, worktrees,
developer, shortcuts, scripts, updates, github` (raw == name).

**Parsing algorithm (`DeeplinkParser.parse(url) -> Option<Deeplink>`):**
- Reject if scheme != `"supacode"` → `None`.
- `host` = URL host (the top-level route). **No/empty host → `Deeplink::open`.**
- **Path segments** come from the **percent-encoded** path (`url.path()` with
  `percentEncoded: true`) split on `/` omitting empties — this keeps `%2F`
  intact so worktree IDs containing literal `/` aren't mis-split. Each segment is
  percent-decoded **individually** where the code calls `removingPercentEncoding`
  (IDs are decoded; action keywords are compared raw).
- Query items from URL components (percent-decoded values).

Routes by host:
- **`worktree`**: `pathSegments[0]` = percent-decoded id (empty → `None`);
  **strip a single trailing `/`** from the decoded id. With only the id →
  `worktree(id, select)`. `pathSegments[1]` action:
  - `run/stop/archive/unarchive/delete/pin/unpin` → matching `WorktreeAction`.
  - `tab` → `parseWorktreeTab` (needs ≥3 segments):
    - `tab/new` → `tabNew(input = query "input", id = UUID(query "id"))`.
    - `tab/<uuid>` → require valid UUID (else `None`).
    - `tab/<uuid>/destroy` → `tabDestroy`.
    - `tab/<uuid>/surface/<uuid>[...]` (≥5 segs) → `parseWorktreeSurface`:
      - `.../surface/<uuid>` → `surface(input = query "input")`.
      - `.../surface/<uuid>/destroy` → `surfaceDestroy`.
      - `.../surface/<uuid>/split` → `surfaceSplit(direction = query "direction"
        or default `"horizontal"`, parsed via `SplitDirection(rawValue:)`; bad
        direction → `None`; input = query "input"; id = UUID(query "id"))`.
      - invalid surface uuid → `None`.
    - else `tab(tabID)`.
  - `script` → `parseWorktreeScript` (needs ≥4 segments):
    `script/<uuid>/run` → `runScript`, `.../stop` → `stopScript`; bad uuid or
    unknown verb → `None`.
  - unknown action → `None`.
- **`repo`**: needs ≥1 segment.
  - `repo/open?path=<abs>` → require `path` non-empty and **starting with `/`**
    → `repoOpen(URL(fileURLWithPath: path))`; else `None`.
  - `repo/<encoded-id>/worktree/new?...` → require segs `[1]=="worktree"`,
    `[2]=="new"`; build `repoWorktreeNew` from queries: `branch`, `base`
    (→`baseRef`), `fetch == "true"` (→`fetchOrigin`), `name` (→`worktreeName`),
    `location` (→`worktreePath`). Other shapes → `None`.
- **`help`** → `Deeplink::help`.
- **`settings`**:
  - `settings/repo/<encoded-repo-id>` (≥2 segs, id non-empty) → `settingsRepo`;
    `.../scripts` (3rd seg must equal `"scripts"`) → `settingsRepoScripts`; any
    other 3rd seg → `None`.
  - else `settings(section)` where section = parse `pathSegments[0]`:
    legacy `"codingAgents"` → `developer`; otherwise `DeeplinkSettingsSection
    (rawValue:)` or — on unknown — **`section = None`** (still returns
    `settings(None)`, just logs a warning). No first segment → `settings(None)`.
- unknown host → `None`.

`DeeplinkClient` is a swift-dependencies "Client": a struct with one closure
`parse: (URL) -> Deeplink?`, `liveValue` = `DeeplinkParser.parse`, `testValue`
= unimplemented. **Port as a trait** (see §5).

### 2.18 `OpenActionError`
File: `OpenActionError.swift`. `struct { title: String; message: String }`,
`Hashable`. Simple presentational error. Rust: same struct (derive
`Serialize` for IPC so the frontend can show a dialog).

### 2.19 `WorktreeNameGenerator` (AI-candidate)
File: `WorktreeNameGenerator.swift`. Static namespace producing random
`adjective-animal-NNN` worktree names.
- `adjectives`: **28** entries — `bold, bright, brisk, calm, clever, curious,
  daring, eager, gentle, happy, jolly, keen, lively, mighty, nimble, noble,
  playful, proud, quick, quiet, rapid, shy, smart, steady, sunny, swift, witty,
  zesty`.
- `animals`: **53** entries — `cat, dog, fox, bear, wolf, lion, tiger, leopard,
  cheetah, horse, cow, pig, sheep, goat, deer, moose, rabbit, hare, squirrel,
  otter, beaver, badger, raccoon, panda, koala, kangaroo, monkey, gorilla,
  lemur, owl, eagle, hawk, falcon, raven, crow, duck, goose, swan, penguin,
  seal, dolphin, whale, shark, turtle, frog, lizard, octopus, squid, crab,
  lobster, bee, ant, butterfly`.
- **`nextName(excluding existing: Set<String>) -> String?`**:
  1. lowercase all `existing` into a normalized set.
  2. pick **one** random suffix `Int.random(0...999)` formatted as a **3-digit
     zero-padded** string, no grouping (e.g. `7` → `"007"`).
  3. build the full cartesian product `"<adjective>-<animal>-<suffix>"` (all
     1484 combos share that single suffix), filter out any already in the
     normalized set, then `randomElement()` (uniform random pick).
  4. `None` only if every combo with that suffix is taken.
- Behaviorally equivalent Rust: `let suffix = format!("{:03}",
  rng.gen_range(0..=999)); pick a uniformly random (adj, animal) whose
  `"{adj}-{animal}-{suffix}"` isn't in the lowercased exclusion set; None if all
  taken.` (You don't need to literally materialize all 1484 strings; collect the
  available ones and `choose`.)
- **AI/`rig` opportunity (per task guidance):** today it's purely random. The
  Rust port can keep this deterministic generator as a fallback and add a
  `rig`-backed name suggester (LLM proposes a slug from the task/branch
  description) behind the same trait, falling back to `nextName` on error/offline
  or when the proposed name collides. Keep the adjective/animal lists as the
  offline default.

---

## 3. Key behaviors / invariants (cross-cutting)

1. **ID derivation is the persistence contract.** Local → bare absolute path
   (leading `/`); remote → `<RemoteHost.authority><absolutePath>` where
   `authority` = `[user@]host[:port]` always-with-port, IPv6 bracketed. The
   leading-slash discriminator guarantees local and remote ID spaces never
   collide. `RepositoryLocation.parse(persistedID:)` and
   `RemoteHost(authority:)` are the exact inverses and must round-trip. Worktree
   IDs use the **working-directory** path (not repo root), folder synthetics
   reuse the standardized repo path.
2. **kind is runtime, not in the id.** A path can be git or folder over time; the
   id stays the same; `RepositoryKind` is recomputed on load (via
   `isGitRepository(at:)`). The sidebar `Item` keyed by the id survives a
   git↔folder flip.
3. **Local-vs-remote FileManager safety.** `localRootURL` /
   `localWorkingDirectory` are `Option` and are `None` for remote, so remote
   paths can't be handed to filesystem APIs by accident. Preserve this in Rust:
   the `local_*()` accessors return `Option<&Path>`; everything filesystem-facing
   must go through them.
4. **Branch-nesting determinism.** Grouping sorts alphabetically
   (case-insensitive), groups case-sensitively (git refs), only forms a header at
   a true branch point (≥2 children), chain-collapses single links, and caps
   group indicators at 3. All pure.
5. **Deeplink parsing uses the percent-encoded path** to keep `%2F` inside IDs
   intact, decodes individual ID segments, normalizes a trailing slash on the
   worktree id, and is lenient on unknown settings sections (falls back to
   `settings(None)`) but strict elsewhere (`None`).

---

## 4. External interactions

This subsystem is almost entirely pure. The only side effects:
- **`Repository.isGitRepository(at:)`** — `FileManager.fileExists` probes for:
  `<root>/.git`, `<root>/HEAD` (must be a regular file), `<root>/objects`,
  `<root>/refs`; plus last-component name checks (`.bare`/`.git`). No process
  spawn. Reads only existence/type, no content. Rust: `std::fs::metadata` /
  `Path::try_exists` + `is_file()`/`is_dir()`.
- **`Repository.name(for:)`** and **`folderWorktreeID(for:)`** — path string
  manipulation only (`lastPathComponent`, `deletingLastPathComponent`,
  `standardizedFileURL`). `standardizedFileURL` normalizes `.`/`..`/`~` but does
  NOT resolve symlinks.
- **Env vars produced** (not read): `SUPACODE_WORKTREE_PATH`, `SUPACODE_ROOT_PATH`
  from `Worktree.scriptEnvironment`.
- **`RemoteHost.sshOptionArguments`** produces `["-p", port]` ssh CLI args (used
  by a different subsystem to spawn `ssh`).
- **Deeplink URL scheme** `supacode://...` — protocol contract with the CLI
  (`supacode-cli/Helpers/DeeplinkURLBuilder.swift`) and the OS URL handler. No
  files/sockets here.

No git commands, sockets, or processes are spawned *by these files themselves*.

---

## 5. Recommended Rust mapping

**Crate/module:** a workspace library crate `supacode-domain` (or `domain`
module inside the core lib crate), `#![no_std`-friendly where possible and
**wasm-compilable** so the Leptos frontend can reuse the pure types and the
branch-nesting/deeplink logic without an IPC round-trip. The two FileManager
probes go behind a trait so the pure crate stays I/O-free.

Suggested layout & names:
- `domain::ids` — `RepositoryId`, `WorktreeId` (`#[serde(transparent)]`
  newtypes), `RepositoryKind`.
- `domain::location` — `RemoteHost`, `RepositoryLocation`, `WorktreeLocation`
  with `id()`, `parse_*`, `local_*` accessors.
- `domain::repository` — `Repository`, `Worktree`; free fns
  `repository_name(&Path)`, `initials(&str)`, `sidebar_display_name`,
  `folder_worktree_id`.
- `domain::sidebar_nesting` — `SidebarBranchNesting` equivalents (`Row`,
  `GroupIndicators`, `LeafIndicatorSnapshot`, `build_rows`,
  `aggregate_indicators`, `ancestor_prefixes`, private `PathNode`).
- `domain::deeplink` — `Deeplink`, `WorktreeAction`, `DeeplinkSettingsSection`,
  `parse_deeplink(url: &str) -> Option<Deeplink>` (use the `url` crate;
  parse the percent-encoded path manually to keep `%2F` intact — `url`'s
  `path_segments()` already gives non-decoded segments, decode each yourself).
- `domain::color` — `RepositoryColor` (re-exported; shared with settings crate).
- `domain::progress` — `WorktreeCreationProgress`, `WorktreeCreationStage`,
  `PendingWorktree`, `WorktreeLoadingInfo`, `WorktreeTaskStatus`,
  `OpenActionError`.
- `domain::names` — `worktree_name::next_name(existing)`; plus a
  `WorktreeNameSuggester` trait with a `RandomNameSuggester` (live default,
  offline) and a future `RigNameSuggester` (rig-core LLM) impl.

**Clients → traits (swift-dependencies pattern):**
- `DeeplinkClient` → `trait DeeplinkParser { fn parse(&self, url: &str) ->
  Option<Deeplink>; }` with a `LiveDeeplinkParser` and a test double. Or, since
  parsing is pure, just a free fn + a thin trait only if DI is needed.
- The git-probe (`isGitRepository(at:)`) belongs to a `GitClient`/`FsClient`
  trait so the pure domain crate doesn't depend on `std::fs` (lets it compile to
  wasm and stay testable).

**Crates:** `serde`/`serde_json`, `url` (deeplink), `uuid`, `indexmap`
(ordered maps; enable `serde` feature with `preserve_order`), `rand` (name
generator), `time`/`chrono` (`createdAt`/`archivedAt`), `rig-core` (future name
suggester). For Tauri: every type crossing IPC derives `Serialize`/`Deserialize`
and (frontend-side, in Leptos) the same crate compiled to wasm gives identical
shapes — define them once in `supacode-domain`.

**TCA → Rust note:** these are value types (no TCA reducer here). The only
"effect"-like thing is the filesystem probe; everything else is data-in/data-out
and maps directly to plain functions + Tauri commands.

---

## 6. Risks / Linux-vs-macOS differences / redesign

1. **`URL.path(percentEncoded:false)` vs Rust paths.** Swift derives IDs and env
   vars from the percent-decoded path string. On Linux, paths are raw bytes;
   prefer `PathBuf`→`to_string_lossy()`/`to_str()` but be deliberate: an
   ID is a `String`, so a non-UTF-8 path needs a decision (Supacode assumes
   UTF-8 paths). **Match the exact string form Swift stored** (no trailing
   slash differences, no percent-encoding) or existing `sidebar.json` keys won't
   match. Verify against a real `~/.supacode/sidebar.json`.
2. **`standardizedFileURL` semantics.** Used by `folderWorktreeID`. It resolves
   `.`/`..`/`~` but NOT symlinks. Rust `std::fs::canonicalize` resolves symlinks
   too — **do not use it here**; instead normalize lexically (e.g. a
   `path-clean`-style normalization) and expand `~` manually, to keep IDs stable
   and matching macOS-written IDs.
3. **OrderedDictionary JSON shape.** Swift `OrderedDictionary<RepositoryID,
   Section>` etc. encode as **JSON objects keyed by the id string** (the
   `RepositoryID` comment explicitly guarantees this on-disk shape) with
   insertion order preserved. In Rust use `IndexMap<String, _>` (serde
   `preserve_order`) and key by the id's raw string. **Confirm object-vs-array
   encoding against a real file** — this is the single biggest file-compat
   landmine, though it lives in the persistence subsystem, not these files.
4. **libghostty/SF Symbols gone.** `TerminalSplitMenuDirection.ghosttyBinding`
   (`new_split:*`) and `.systemImage` (SF Symbols), and `RepositoryColor.color`/
   `.nsColor` are macOS/AppKit. Replace bindings with PTY/xterm.js pane commands
   and symbols with web icon names / a CSS palette. Keep the enum cases and
   user-facing label strings.
5. **`localizedCaseInsensitiveCompare`** in `buildRows` sort. Swift uses locale-
   aware comparison. For deterministic, test-stable behavior, decide whether to
   match the user's locale (ICU via `icu`/`unicode-collation`) or use a simple
   `to_lowercase()` ordinal compare. Pure ASCII branch names behave identically;
   document the chosen rule. Grouping itself stays **case-sensitive** (git refs).
6. **`Int.random`/`randomElement` distribution.** The name generator is uniform
   random; reproduce uniformity (`rand::seq::IteratorRandom::choose`). The exact
   sequence is not a compat contract (names are arbitrary), so any good RNG is
   fine.
7. **Deeplink percent-decoding subtlety.** Re-parsing must use the
   percent-encoded path and decode each segment individually, or worktree IDs
   containing `/` (remote `user@host:port/path` IDs always do!) will be
   mis-split. The `url` crate's `path_segments()` returns un-decoded segments —
   decode each with `percent-encoding` yourself; don't use a fully-decoded path.
8. **`RemoteHost` round-trip edge cases.** `authority` always includes the port
   (even 22) while `displayAuthority` drops 22; only `authority` brands IDs, so
   ensure the Rust `parse_authority` accepts `host:22` and yields `port=Some(22)`
   for a clean round-trip. IPv6 bracket handling and "last `@`" / "last parseable
   `:`" rules must be replicated exactly.
9. **`Date` encoding.** `createdAt`/`archivedAt` are Swift `Date`. Where these
   reach the persisted sidebar they use Swift's default `Date` Codable
   (`Double` seconds since 2001-01-01 reference date by default, unless a custom
   strategy is set in the encoder). **Check the actual encoder strategy in the
   persistence subsystem** before choosing `f64`-reference-date vs ISO-8601 in
   Rust; getting this wrong corrupts archived timestamps.
