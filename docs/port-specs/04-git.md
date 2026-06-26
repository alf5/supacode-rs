# Porting Spec 04 — Git Client subsystem

Source (Swift) files this spec covers:
- `supacode/Clients/Git/GitClient.swift`
- `supacode/Support/GitWorktreeHeadResolver.swift`
- `SupacodeSettingsShared/Clients/Settings/GitReferenceQueries.swift`
- `SupacodeSettingsShared/Clients/Settings/RepositorySettingsGitClient.swift`

Closely-related types pulled in for fidelity:
- `supacode/Domain/Worktree.swift`, `supacode/Domain/RepositoryIdentity.swift` (`WorktreeLocation`, `RepositoryLocation`, `RepositoryKind`, `WorktreeID`, `RepositoryID`)
- `supacode/Clients/Github/GithubRemoteInfo.swift`
- `supacode/Clients/Repositories/GitClientDependency.swift` (the DI facade the app consumes)
- `SupacodeSettingsShared/Clients/Shell/ShellClient.swift`, `ShellStreamEvent.swift`, `ShellClientError.swift`, `ShellClient+SSH.swift`
- `SupacodeSettingsShared/Models/RemoteHost.swift`
- `supacode/Domain/Repository.swift` (`isGitRepository`)

> The Git subsystem shells out to **two** executables: the system `git`, and a
> bundled helper script **`wt`** (git submodule `https://github.com/khoi/git-wt.git`,
> pinned at `45d15a33`). `wt` is NOT in the source tree; it ships as a runtime
> resource copied to `<app-resources>/git-wt/wt`. Its relevant subcommands
> (`root`, `ls --json`, `sw`) are described below from the upstream behavior.

---

## 1. Purpose & responsibilities

The Git client is the entire shell-out surface for git worktree, branch, status,
remote, and HEAD operations that drive Supacode's sidebar and the new-worktree
flow. It wraps two executables — system `git` and the bundled `wt` worktree
helper — behind async functions that parse CLI output into Rust-friendly value
types, and it owns Supacode's worktree **lock-file ownership protocol** (stamping
`<git-common-dir>/worktrees/<name>/locked` with a JSON `owner: "supacode"`
payload so Supacode-created worktrees survive `git worktree prune` but
user-locked worktrees are never disturbed). The same code runs locally (process
on this machine) or remotely (every command rewritten into `ssh <host> …`) by
swapping the injected `ShellClient` transport — this is the primary DI seam.

---

## 2. Data types

All persisted/protocol shapes are flagged. Most types here are **in-memory value
types**, not persisted — the only on-disk JSON contract owned by this subsystem
is the worktree `locked` file (`SupacodeWorktreeLockMetadata`) and the JSON
*read* from `wt ls --json` (`GitWtWorktreeEntry`).

### 2.1 `GitOperation` (enum, telemetry tag only)

Swift `enum GitOperation: String`. Used purely to label log/Sentry breadcrumbs
on failure; not persisted, not returned. Raw string values (keep them if you
mirror the telemetry):

| Case | raw value |
|---|---|
| `repoRoot` | `repo_root` |
| `worktreeList` | `worktree_list` |
| `worktreeCreate` | `worktree_create` |
| `worktreeRemove` | `worktree_remove` |
| `worktreePrune` | `worktree_prune` |
| `gitCommonDir` | `git_common_dir` |
| `repoIsBare` | `repo_is_bare` |
| `branchNames` | `branch_names` |
| `branchNameValidation` | `branch_name_validation` |
| `branchRefs` | `branch_refs` |
| `defaultRemoteBranchRef` | `default_remote_branch_ref` |
| `localHeadRef` | `local_head_ref` |
| `symbolicHeadRef` | `symbolic_head_ref` |
| `ignoredFileCount` | `ignored_file_count` |
| `untrackedFileCount` | `untracked_file_count` |
| `branchDelete` | `branch_delete` |
| `branchRename` | `branch_rename` |
| `lineChanges` | `line_changes` |
| `remoteInfo` | `remote_info` |
| `remoteList` | `remote_list` |
| `fetchOrigin` | `fetch_origin` |

Rust: `enum GitOperation { … }` with `fn as_str(&self) -> &'static str`.

### 2.2 `GitClientError`

Swift `enum GitClientError: LocalizedError { case commandFailed(command: String, message: String) }`.
`errorDescription` = `"Git command failed: <command>"` (when message empty) or
`"Git command failed: <command>\n<message>"`.

Rust:
```rust
#[derive(thiserror::Error, Debug, Clone)]
pub enum GitClientError {
    #[error("Git command failed: {command}{}", if .message.is_empty() { String::new() } else { format!("\n{}", .message) })]
    CommandFailed { command: String, message: String },
}
```
The `command` is the full reconstructed command line (executable + args joined
by spaces); `message` is built from the underlying shell error as
`"stdout:\n<…>"` and/or `"stderr:\n<…>"` joined by `\n` (only the non-empty
parts). Preserve this format — callers regex/`contains`-match on it (see
`isWorktreeAlreadyRemoved`).

### 2.3 `GitWorktreeCreateEvent` (streaming)

Swift enum, yielded by the worktree-creation stream:
- `.outputLine(ShellStreamLine)` — one stdout/stderr line emitted live (drives the creation-progress UI).
- `.finished(Worktree)` — terminal success carrying the created worktree.

Rust:
```rust
pub enum GitWorktreeCreateEvent {
    OutputLine(ShellStreamLine),
    Finished(Worktree),
}
```
For Tauri, serialize as a tagged event payload, e.g.
`{ "kind": "output_line", "source": "stdout", "text": "…" }` /
`{ "kind": "finished", "worktree": {…} }` streamed over a per-creation event
channel.

### 2.4 `ShellStreamLine` / `ShellStreamSource` / `ShellStreamEvent` / `ShellOutput` / `ShellClientError`

Supporting shell-transport types (defined in the Shell subsystem; reproduce or
import). Fields:
- `ShellStreamSource`: enum `{ Stdout, Stderr }`.
- `ShellStreamLine`: `{ source: ShellStreamSource, text: String }`.
- `ShellStreamEvent`: enum `{ Line(ShellStreamLine), Finished(ShellOutput) }`.
- `ShellOutput`: `{ stdout: String, stderr: String, exit_code: i32 }`. **stdout/stderr are line-joined with `\n` and trimmed of leading/trailing whitespace/newlines** (`ShellOutputAccumulator.normalized`).
- `ShellClientError`: `{ command: String, stdout: String, stderr: String, exit_code: i32 }`. Produced whenever a process exits non-zero.

### 2.5 `WorktreeAdminEntry` (in-memory)

```rust
pub struct WorktreeAdminEntry {
    pub admin_directory: PathBuf,   // <git-common-dir>/worktrees/<name>
    pub worktree_directory: PathBuf,// the linked working dir it points at
    pub lock_reason: Option<String>,// trimmed contents of <admin>/locked, or None
}
```

### 2.6 `SupacodeWorktreeLockMetadata` — **PERSISTED JSON contract**

This is written to `<git-common-dir>/worktrees/<name>/locked`. Swift
`Codable`. Fields and JSON keys (snake-cased exactly as Swift property names —
Swift uses default `Codable` keys, so the JSON keys are literally the Swift
property names):

| field | Rust type | JSON key | notes |
|---|---|---|---|
| `owner` | `String` | `owner` | always `"supacode"` (the constant `supacodeLockOwner`). The ONLY detection key. |
| `version` | `Option<String>` | `version` | app short version (`CFBundleShortVersionString`); forensic only |
| `build` | `Option<String>` | `build` | app build (`CFBundleVersion`); forensic only |
| `createdAt` | `Option<i64>` | `createdAt` | **camelCase key** — Unix epoch seconds (`Int64(Date().timeIntervalSince1970)`) |

Encoding rules to preserve byte-compatibility:
- Encoder uses **`.sortedKeys`** → keys serialized alphabetically: `build`, `createdAt`, `owner`, `version`. (`Option::None` fields are omitted by Swift's encoder when nil → those keys simply don't appear.)
- Written atomically, UTF-8.
- A fallback minimal payload is used if encoding fails: the exact literal string `{"owner":"supacode"}`.
- Note the key is `createdAt` (camelCase) even though the other persisted file shapes in the app are snake_case; do NOT rename it.

Rust:
```rust
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct SupacodeWorktreeLockMetadata {
    pub owner: String,
    #[serde(skip_serializing_if = "Option::is_none")] pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")] pub build: Option<String>,
    #[serde(rename = "createdAt", skip_serializing_if = "Option::is_none")] pub created_at: Option<i64>,
}
```
Serialize with sorted keys (serde_json preserves struct field order, so declare
fields alphabetically: `build, created_at(rename createdAt), owner, version` — or
post-sort). **Parse rule:** a `locked` file is "Supacode-owned" iff it parses as
this JSON AND `owner == "supacode"`; otherwise treat as a user lock and never
remove it.

### 2.7 `GitWtWorktreeEntry` — **JSON read from `wt ls --json`**

Decoded from the `wt ls --json` array. Fields & keys:

| field | Rust type | JSON key |
|---|---|---|
| `branch` | `String` | `branch` |
| `path` | `String` | `path` |
| `head` | `String` | `head` |
| `isBare` | `bool` | `is_bare` |

`branch` is `""` for a detached worktree. `wt ls --json` outputs a JSON array of
these objects (`[]` when empty). `head` is the commit SHA (currently unused by
the consumer beyond decoding).

### 2.8 `Worktree` (the primary returned model)

Swift `struct Worktree: Identifiable, Hashable, Sendable` (in-memory; NOT
directly persisted by this subsystem). Fields:

| field | Rust type | notes |
|---|---|---|
| `id` | `WorktreeID` (newtype `String`) | derived from `location` |
| `location` | `WorktreeLocation` | source of truth for host/paths |
| `kind` | `RepositoryKind` (`Git` \| `Folder`) | git client always sets `Git` |
| `name` | `String` | branch name when attached, else dir basename |
| `detail` | `String` | repo-root-relative path (see `relativePath`) |
| `created_at` | `Option<DateTime/SystemTime>` | from filesystem; `None` for porcelain/remote |
| `is_missing` | `bool` | working dir gone on disk (orphan signal) |
| `is_attached` | `bool` | `false` for detached HEAD / folder synthetics |

`WorktreeLocation` (enum):
- `Local { working_directory: PathBuf, repository_root: PathBuf }`
- `Remote { host: RemoteHost, working_directory: String, repository_root: String }`

Derived accessors to reproduce:
- `host()` → `Option<RemoteHost>`
- `local_working_directory()` → `Option<PathBuf>` (None for remote — used to gate all FileManager/local work)
- `working_directory()` → `PathBuf` (synthetic for remote; display/env only)
- `repository_root_url()` → `PathBuf`
- `id()`: local → `working_directory` path string; remote → `host.authority + working_directory`.

`WorktreeID` / `RepositoryID` are newtype string wrappers encoded as a single
JSON string (`singleValueContainer`).

### 2.9 `GithubRemoteInfo`

```rust
pub struct GithubRemoteInfo { pub host: String, pub owner: String, pub repo: String }
```

### 2.10 `GitBranchInventory` & `GitRemoteBranchGroup`

```rust
pub struct GitBranchInventory {
    pub local_branches: Vec<String>,            // case-preserved, sorted naturally
    pub remotes: Vec<GitRemoteBranchGroup>,
}
pub struct GitRemoteBranchGroup {
    pub name: String,        // remote name, e.g. "origin"; this is the Identifiable id
    pub branches: Vec<String>// branch names with "<remote>/" prefix stripped, sorted
}
```
`GitBranchInventory::is_empty()` = local empty AND every group's branches empty.
`GitBranchInventory::contains(ref)` = `local_branches.contains(ref)` OR any group
where `format!("{}/{}", group.name, b) == ref`. (Used to validate the picked
base-ref.)

### 2.11 `RemoteHost` (transport identity)

Codable `{ alias: String, username: Option<String>, port: Option<i32> }`.
Key derived strings to reproduce exactly (used to brand ids and build ssh args):
- `ssh_destination`: `"<user>@<alias>"` if username non-empty else `alias` (host left bare even for IPv6).
- `authority`: `[user@]host[:port]` — host bracketed `[…]` iff it contains `:` (IPv6); **always** includes port when present. Backs remote ids.
- `display_authority`: like `authority` but omits port when it's `22` or absent.
- `ssh_option_arguments`: `["-p", port]` when port set, else `[]`.
- `init?(authority:)`: inverse parser ( `[user@]host[:port]`, bracketed IPv6).

### 2.12 `RepositorySettingsGitClient` (a narrowed DI facade)

A 3-closure subset used by the Settings feature. Reproduce as a small trait or
just three methods on the main trait:
- `is_bare_repository(repo_root) -> Result<bool>`
- `branch_refs(repo_root) -> Result<Vec<String>>`
- `automatic_worktree_base_ref(repo_root) -> Option<String>`
Live impl delegates to `GitReferenceQueries`. Test impl returns `false` / `[]` /
`None`.

### 2.13 `GitClientDependency` (the full DI facade the app consumes)

The app never calls `GitClient` directly; it calls this closure-bag (DI). Port
it as the **public trait** for the whole subsystem. Methods (all `async`):

```
repo_root(URL) -> Result<URL>
is_git_repository(URL) -> bool                    // local FS probe, see §3.0
root_directory_exists(URL) -> bool                // local FS probe: exists && is_dir
worktrees(URL) -> Result<Vec<Worktree>>           // via `wt ls --json`
reconcile_supacode_locks(URL)                      // best-effort, no error
local_branch_names(URL) -> Result<HashSet<String>> // lowercased
rename_branch(old, new, repo_root) -> Result<()>
is_valid_branch_name(String, URL) -> bool
branch_inventory(URL, remote_names: Vec<String>) -> Result<GitBranchInventory>
default_remote_branch_ref(URL) -> Result<Option<String>>
automatic_worktree_base_ref(URL) -> Option<String>
ignored_file_count(URL) -> Result<usize>
untracked_file_count(URL) -> Result<usize>
create_worktree(name, repo_root, base_dir, copy_ignored, copy_untracked, base_ref) -> Result<Worktree>
create_worktree_stream(name, repo_root, base_dir, copy_ignored, copy_untracked, base_ref, dir_override) -> Stream<GitWorktreeCreateEvent>
remove_worktree(worktree, delete_branch) -> Result<URL>
is_bare_repository(repo_root) -> Result<bool>
branch_name(URL) -> Option<String>                 // symbolic HEAD branch
line_changes(URL) -> Option<(added, removed)>
remote_names(repo_root) -> Result<Vec<String>>
fetch_remote(remote, repo_root) -> Result<()>
remote_info(repo_root) -> Option<GithubRemoteInfo>
```
Two flavors: `live` (local transport) and `ssh(host)` (SSH transport). Note:
`is_git_repository` / `root_directory_exists` are **always local FS probes even
in the ssh flavor** (they cannot reach remote paths and the remote load path
never relies on them).

---

## 3. Key behaviors / algorithms (per operation)

Transport conventions:
- **`runGit(op, args)`** runs `git` via `shell.run(/usr/bin/env, ["git"] + args, cwd=nil)`. **cwd is always `nil`** — directory is selected with `-C <path>`, never via process cwd. On non-zero exit it throws `GitClientError.commandFailed` (mapping stdout/stderr as in §2.2).
- **`runBundledWtProcess(op, wtURL, args, cwd)`** runs the bundled `wt` directly: `shell.run(wtURL, args, cwd)`. **On failure it may fall back to a login shell** (`shell.runLogin(wtURL, args, cwd)`) iff `shouldFallbackToLoginShell` (exit code `127` OR combined stdout+stderr lowercased contains `"command not found"`). This handles `git`/`wt` not being on the non-interactive PATH.
- All path strings passed to git/wt are `path(percentEncoded: false)` (plain filesystem path). URLs are `standardizedFileURL` (≈ `Path::canonicalize`-lite: resolves `..`/`.`, no symlink resolution unless noted).

### 3.0 `is_git_repository(at:)` (from `Repository`)

Pure local FS classification (no shell):
1. If last path component is `.bare` or `.git` → `true`.
2. If `<root>/.git` (file or dir) exists → `true`.
3. Else treat root as possibly-bare: require `<root>/HEAD` exists **and is not a directory**, AND `<root>/objects` exists, AND `<root>/refs` exists → `true`. Otherwise `false`.

### 3.1 `repo_root(for path)` — `wt root`
1. Normalize: if `path` is a directory use it, else use its parent (`directoryURL`).
2. Run bundled `wt` with `args = ["root"]`, cwd = normalized path.
3. Trim output. If empty → `commandFailed("wt root", "Empty output")`.
4. Return `URL(fileURLWithPath: trimmed).standardizedFileURL`.
(`wt root` internally runs `git rev-parse` to print the main worktree path; for a bare repo it prints the `.git` dir.)

### 3.2 `worktrees(for repo_root)` — `wt ls --json` (local listing, primary)
1. Run bundled `wt` with `args = ["ls", "--json"]`, cwd = `repo_root`.
2. Trim. If empty → return `[]`.
3. JSON-decode `Vec<GitWtWorktreeEntry>`; **filter out entries where `is_bare`**.
4. For each entry (keeping enumerate index):
   - `worktree_url = standardized(entry.path)`
   - `is_missing = !path_exists(entry.path)` (local stat)
   - `is_attached = !entry.branch.is_empty()`
   - `name = is_attached ? entry.branch : worktree_url.basename`
   - `detail = relative_path(repo_root → worktree_url)` (see §3.24)
   - `created_at`: filesystem creation date, else content-modification date, else `None`. (`URLResourceValues(.creationDateKey, .contentModificationDateKey)`.)
5. **Sort**: by `created_at` **descending** (newest first); `None`/missing date sorts as `distantPast`; ties broken by original index **ascending**. Return the `Worktree`s.

### 3.3 `git_worktrees(for repo_root)` — `git worktree list --porcelain` (remote/SSH listing)
Used when the bundled `wt` isn't available (e.g. remote repos over ssh; only
plain `git` required on the remote).
1. `git -C <root> worktree list --porcelain`.
2. Parse: split output on blank lines (`"\n\n"`) into blocks. Per block, scan lines (trimmed):
   - `worktree <path>` → path
   - `branch <ref>`: strip leading `refs/heads/` if present → branch
   - line `bare` → mark bare (block skipped)
   - line `detached` → detached
3. Skip blocks with empty/missing path or `bare`.
4. `is_attached = branch.is_some() && !detached`; `name = is_attached ? branch : basename`; `is_missing = false` always; `created_at = None` (no local stat possible). Git's listing order is preserved (main first); **no date sort**.

### 3.4 `create_git_worktree(in, name, base_ref, worktree_path)` — `git worktree add` (remote)
`git -C <root> worktree add <worktree_path> -b <name> [<base_ref>]` (base_ref
appended only when non-empty). Throws on collision/bad ref/missing parent dir.
Callers usually re-list over ssh rather than build a model from this.

### 3.5 `create_worktree_stream(...)` — bundled `wt sw` with live progress (local create, primary)
This is the streaming worktree creator. The args list (order matters):
```
["--base-dir", <base_directory_path>, "sw",
   (if copy_ignored)   "--copy-ignored",
   (if copy_untracked) "--copy-untracked",
   (if base_ref != "") "--from", <base_ref>,
   (if dir_override)   "--path", <dir_override_path>,
   (if copy_ignored || copy_untracked) "--verbose",
   <name>]
```
Invocation: **login-shell stream**, forcing C locale, via:
`shell.runLoginStream(/usr/bin/env, ["LANG=C","LC_ALL=C","LC_MESSAGES=C", <wtPath>] + args, cwd=repo_root)`.
Algorithm:
1. For each `ShellStreamEvent::Line` → yield `GitWorktreeCreateEvent::OutputLine(line)`. Track `path_line` = the last **non-empty stdout** line seen.
2. On `ShellStreamEvent::Finished(output)`: if no `path_line` captured live, fall back to the last non-empty line of `output.stdout`. If still none → `commandFailed(command, "Empty output")`.
3. `path_line` is the created worktree's absolute path. Build `worktree_url = standardized(path_line)`, `detail = relative_path(repo_root → url)`, `created_at` from filesystem (creation else modification date).
4. Build `Worktree { location: Local{working=url, root=repo_root}, kind: Git, name, detail, created_at }` (default `is_missing=false`, `is_attached=true`).
5. **Write the Supacode lock**: resolve admin dir via `admin_directory(forWorktreeAt: url)` (§3.20) and `write_supacode_lock(admin)` (§3.18).
6. Yield `Finished(worktree)`, finish the stream.
7. Errors: a `GitClientError` propagates as-is; any other error is wrapped via `wrapShellError(op=worktreeCreate)`.

`create_worktree(...)` (non-stream) just drains the stream and returns the
`.finished` worktree; if none arrived → `commandFailed(<reconstructed wt cmd>, "Empty output")`.

`wt sw` upstream behavior: resolves base directory (CLI passes `--base-dir`
explicitly here), computes new path `<base>/<branch>` (or `--path` override),
runs `git worktree add -b <branch> <path> [<from>]`, optionally copies
ignored/untracked/modified files (with `--verbose` progress to stdout/stderr),
and prints the resolved worktree path as the final stdout line.

### 3.6 `git_common_directory(for repo_root)` — `git rev-parse --git-common-dir`
1. `git -C <root> rev-parse --git-common-dir`; trim; empty → error.
2. Resolve to absolute: if trimmed starts with `/` it's absolute; else join onto `repo_root` (as a directory). Return standardized. (Swift composes manually to avoid Foundation's disk-probe quirk; in Rust just `repo_root.join(trimmed)` then normalize.)

### 3.7 `worktree_admin_entries(for repo_root)`
1. `common = git_common_directory(repo_root)`; `worktrees_dir = common/worktrees`.
2. If not an existing directory → `[]`.
3. List its entries (skip hidden). For each subdir call `read_admin_entry` (§3.21). Collect the `Some` results.

### 3.8 `reconcile_supacode_locks(for repo_root)` — best-effort backfill
1. If `!is_git_repository(repo_root)` → return (folder-kind roots have no admin dir).
2. `entries = worktree_admin_entries(repo_root)` (on error: warn + return).
3. For each entry **with `lock_reason == None`** whose `worktree_directory` exists on disk → `write_supacode_lock(entry.admin_directory)`. (Backfill only — NEVER drops existing locks here.)
4. `git -C <root> worktree prune` (warn on error).

### 3.9 `local_branch_names(for repo_root)` — `for-each-ref refs/heads`
`git -C <root> for-each-ref --format=%(refname:short) refs/heads`. Split on
newlines, trim, **lowercase each**, drop empties → return as a **`HashSet`**.
(Lowercased; used only for case-insensitive membership tests, e.g. before
`branch -D`.)

### 3.10 `rename_branch(old → new)` — `git branch -m`
`git -C <root> branch -m <old> <new>`. Errors (collision/invalid/missing source)
surface as `commandFailed`.

### 3.11 `is_valid_branch_name(name)` — `git check-ref-format`
`git -C <root> check-ref-format --branch <name>` → `true` on success, `false` on
any error.

### 3.12 `is_bare_repository(repo_root)` — `git rev-parse --is-bare-repository`
`git -C <root> rev-parse --is-bare-repository`; `trim() == "true"`.

### 3.13 `branch_refs(repo_root)` — local refs preferring upstream (`GitReferenceQueries.branchRefs`)
1. `git -C <root> for-each-ref --format=%(refname:short)\t%(upstream:short) refs/heads`.
2. Per line split on `\t` (keep empty subsequences): `local = parts[0]` trimmed, `upstream = parts[1]` trimmed (or `""`). **Emit the upstream ref when non-empty, else the local ref.** Skip when both empty.
3. Filter out refs ending in `/HEAD`.
4. Sort with `localizedStandardCompare` ascending (**natural/numeric-aware** ordering — not plain byte sort; e.g. `feature-2` before `feature-10`).
5. Deduplicate **preserving first-seen order**.

### 3.14 `branch_inventory(repo_root, remote_names)` — local + per-remote lists
Run two queries in parallel:
- `orderedLocalBranchNames`: `git -C <root> for-each-ref --format=%(refname:short) refs/heads` → non-empty trimmed lines, **case preserved, declaration order** (then sorted alphabetically/naturally for `local_branches`).
- `remoteBranchRefs`: `git -C <root> for-each-ref --format=%(refname:short) refs/remotes` → non-empty lines, filter out `*/HEAD`.

Group remote refs (`group_remote_branches`):
1. For each ref, strip the owning remote prefix using `remote_prefix_match`: try remote names **sorted longest-name-first** so e.g. `upstream` wins over `up`; prefix is `"<remote>/"`; the remainder is the branch (skip if empty).
2. Bucket branch names by remote.
3. Output groups ordered: **`origin` first, then remaining remotes by natural ascending order**; within each group branches sorted naturally. Remotes with no branches are omitted.

Helper `local_branch_name(from_remote_ref, remote_names)` = the branch part of
`remote_prefix_match` (or `None`).

### 3.15 `default_remote_branch_ref(repo_root)`
1. `git -C <root> symbolic-ref -q refs/remotes/origin/HEAD`; trim.
2. `normalize_remote_ref`: strip leading `refs/remotes/` (else keep as-is); empty → None.
3. If normalized is `Some(r)` AND `ref_exists(r)` → return `Some(r)`.
4. Else fallback: if `ref_exists("origin/main")` → return `Some("origin/main")`.
5. Else `None`. (Step 1 failing is caught/logged, then falls through to the `origin/main` fallback.)

`ref_exists(ref)` = `git -C <root> rev-parse --verify --quiet <ref>` succeeds.

### 3.16 `automatic_worktree_base_ref(repo_root)` — picks a default base ref
1. `remote = default_remote_branch_ref(repo_root)` (errors → None).
2. If `Some(remote)` → return `preferred_base_ref(Some(remote), None)` = `remote`.
3. Else `local_head = symbolic-ref --short HEAD` (`git -C <root> symbolic-ref --short HEAD`, trimmed; None if empty/error).
4. `resolved = if ref_exists(local_head) { Some(local_head) } else { None }`.
5. Return `preferred_base_ref(None, resolved)` = `resolved`.
`preferred_base_ref(remote, local) = remote.or(local)` (prefer remote default branch).

### 3.17 `ignored_file_count` / `untracked_file_count`
- ignored: `git -C <root> ls-files --others -i --exclude-standard`
- untracked: `git -C <root> ls-files --others --exclude-standard`
Count = number of non-empty trimmed lines.

### 3.18 `write_supacode_lock(admin_dir)` / `current_supacode_lock_payload`
Write `current_supacode_lock_payload()` to `<admin_dir>/locked` atomically,
UTF-8, **ignoring any error**. Payload = `SupacodeWorktreeLockMetadata` JSON
with `owner="supacode"`, version/build from app bundle info, `createdAt` = now
(epoch seconds), encoded with **sorted keys**; on encode failure use literal
`{"owner":"supacode"}`.

### 3.19 `remove_supacode_lock(admin_dir)`
1. `lock = <admin>/locked`; if it doesn't exist → return.
2. Read it; **only remove it if it parses as a Supacode-owned payload**
   (`parse_supacode_lock_metadata` returns `Some` i.e. valid JSON with
   `owner=="supacode"`). A user's `git worktree lock --reason "…"` (non-JSON or
   different owner) is never deleted.

### 3.20 `admin_directory(forWorktreeAt url)` — read `<wt>/.git` pointer
1. `<url>/.git` must exist and be a **file** (not a dir; a dir means it's the main worktree, no admin pointer). Else `None`.
2. Read it; find the line starting `gitdir:`; take the path after the prefix (trim).
3. Resolve that path **relative to the worktree dir** (git ≥2.48 with `worktree.useRelativePaths` writes relative pointers). Return standardized. Empty path part → `None`.

### 3.21 `read_admin_entry(at admin_dir)` — read `<admin>/gitdir` + `locked`
1. Read `<admin>/gitdir`; trim; empty → `None`.
2. That content is the path of the worktree's `.git` pointer file (abs or relative to admin dir). `worktree_directory = parent(resolve(content, relative_to=admin_dir))`.
3. `lock_reason`: if `<admin>/locked` exists → its trimmed contents; else `None`.
4. Return `WorktreeAdminEntry`.

### 3.22 `symbolic_head_branch(at worktree_url)` — `git rev-parse --abbrev-ref HEAD`
`git -C <worktree> rev-parse --abbrev-ref HEAD`; trim. Returns short branch name,
literal `"HEAD"` for detached head, or `None` on error/empty. (Works over any
transport, including ssh — replaced an older local HEAD-file read.)

### 3.23 `line_changes(at worktree_url)` — `git diff HEAD --shortstat`
1. **First check `is_worktree_index_locked`** (§3.25); if locked → return `None` (avoid contending with an in-progress git op).
2. `git -C <worktree> diff HEAD --shortstat`. On error → `None`.
3. Parse with two regexes against the trimmed shortstat line:
   - added: `(\d+)\s+insertions?\(\+\)`
   - removed: `(\d+)\s+deletions?\(-\)`
   Missing capture → `0`. Return `(added, removed)`. Empty output → `(0,0)`.

### 3.24 `relative_path(from base, to target)` — repo-root-relative display path
Compute the path of `target` relative to `base` using path components:
1. Take `base` & `target` path components; advance a common-prefix index while equal.
2. For each remaining base component emit `..`; then append remaining target components.
3. Join with `/`. If result empty (identical paths) → `"."`.
(This is a pure component-diff; no symlink resolution.)

### 3.25 `is_worktree_index_locked(worktree_url)`
1. Resolve HEAD file via `GitWorktreeHeadResolver::head_url` (§3.26).
2. `index.lock` = `<dir-of-head>/index.lock`. Return whether it exists. (None HEAD → `false`.)

### 3.26 `GitWorktreeHeadResolver::head_url(worktree_url)`
1. `g = <worktree>/.git`. If missing → `None`.
2. If `g` is a **directory** (main worktree) → `g/HEAD`.
3. Else read `g` (the pointer file); take the **first** line; require `gitdir:` prefix; the path after it (trimmed, relative to worktree) → `gitdir`; return `gitdir/HEAD`. Malformed → `None`.

### 3.27 `remote_names(repo_root)` — `git remote`
`git -C <root> remote` → non-empty trimmed lines.

### 3.28 `fetch_remote(remote, repo_root)` — `git fetch <remote>`
`git -C <root> fetch <remote>`.

### 3.29 `remote_info(repo_root)` — discover a GitHub remote
1. `git -C <root> remote` → names (error → `None`).
2. Order: if `origin` present, put it first, then the rest (filtered) in original order.
3. For each remote: `git -C <root> remote get-url <remote>`; parse with `parse_github_remote_info`; return first match. None matched → `None`.

`parse_github_remote_info(remote_url)`:
- Trim; empty → None.
- If starts with `git@`: split once on `@` → `host_and_path`; split once on `:` → `(host, path)`; require both.
- Else: parse as URL; need `host` and use `url.path` trimmed of leading/trailing `/`.
- Then `parse(host, path)`: require host (lowercased) **contains `"github"`**; split path on `/` (omit empties) → need ≥2 components; `owner = comp[0]`, `repo = comp[1]` with trailing `.git` stripped; both non-empty → `GithubRemoteInfo{host, owner, repo}` (note: `host` kept in original case).

### 3.30 `remove_worktree(worktree, delete_branch)` — the destructive path (orchestrated)
`root_path = worktree.repository_root`, `worktree_path = worktree.working_directory` (display path; for remote this feeds the ssh-run git command).
1. **Local-only pre-steps** (only when `worktree.local_working_directory` is `Some`):
   a. `release_supacode_lock(local_url, repo_root)` (§3.31).
   b. `relocated = relocate_worktree_directory(local_url)` (§3.32) — moves the dir into a trash dir so removal is instant/atomic.
   (Remote worktrees skip both; their `git worktree remove` on the host is the only deletion.)
2. `git -C <root> worktree prune --expire=now` (best-effort, errors ignored — prune is silent on still-locked entries).
3. `git -C <root> worktree remove --force --force <worktree_path>` (**double `--force`** overrides both "dirty" and "locked"). On error:
   - If this is a **remote** worktree (no local dir) AND the error is NOT "already removed" → **rethrow**. ("already removed" = message lowercased contains `"is not a working tree"` or `"no such file or directory"`.)
   - For a local worktree, the dir was already relocated to trash so git-bookkeeping failure is non-fatal (swallowed).
4. If `delete_branch && !name.is_empty()`: load `local_branch_names`; if it contains `name.to_lowercase()` → `git -C <root> branch -D <name>` (best-effort).
5. If `relocated` set → spawn a detached task to `remove_dir_all(relocated)` (async trash cleanup).
6. Return `worktree.working_directory`.

### 3.31 `release_supacode_lock(worktree_url, repo_root)`
1. Try `admin_directory(forWorktreeAt: url)`; if found → `remove_supacode_lock(admin)`; done.
2. Fallback (pointer unreadable/orphan): enumerate `worktree_admin_entries(repo_root)`; find the entry whose `worktree_directory`'s **canonical path** equals the target's; remove its lock.
`canonical_path(url)`: standardize, then resolve symlinks **of the parent only** and re-append the leaf (so a missing leaf still normalizes; matches git's symlink-resolved form).

### 3.32 `relocate_worktree_directory(url)` — move-to-trash
1. If `url` doesn't exist → `None`.
2. Candidate trash bases: `/tmp`, then the system temp dir. For the first base where `mkdir -p <base>/supacode-worktree-trash` succeeds:
   - destination = `<base>/supacode-worktree-trash/<basename>-<UUID>`; `move(url → destination)`; on success return destination, else try next base.
3. All fail → `None`.

### 3.33 Error mapping (`wrapShellError`)
Given a `ShellClientError`: build `message` = the non-empty parts of
`"stdout:\n<…>"` / `"stderr:\n<…>"` joined by `\n`; produce
`commandFailed(command, message)`. Non-shell errors → `commandFailed(command, error.to_string())`. Also logs a warning with op + exit code (and, release builds only, a Sentry error with `operation`/`exit_code` attributes — port to your telemetry/no-op).

---

## 4. External interactions (exhaustive)

### 4.1 Executables spawned
Every spawn goes through `/usr/bin/env` (so PATH lookup applies), except the
bundled `wt` which is spawned by absolute path (with login-shell fallback).

| Operation | Command line (logical) | cwd |
|---|---|---|
| repo root | `wt root` | normalized target dir |
| worktree list (local) | `wt ls --json` | repo root |
| worktree create (local) | `/usr/bin/env LANG=C LC_ALL=C LC_MESSAGES=C <wt> --base-dir <dir> sw [--copy-ignored] [--copy-untracked] [--from <ref>] [--path <override>] [--verbose] <name>` | repo root |
| worktree list (remote) | `git -C <root> worktree list --porcelain` | nil |
| worktree create (remote) | `git -C <root> worktree add <path> -b <name> [<ref>]` | nil |
| worktree prune | `git -C <root> worktree prune` and `… worktree prune --expire=now` | nil |
| worktree remove | `git -C <root> worktree remove --force --force <path>` | nil |
| git common dir | `git -C <root> rev-parse --git-common-dir` | nil |
| is bare | `git -C <root> rev-parse --is-bare-repository` | nil |
| local branch names | `git -C <root> for-each-ref --format=%(refname:short) refs/heads` | nil |
| branch refs (+upstream) | `git -C <root> for-each-ref --format=%(refname:short)\t%(upstream:short) refs/heads` | nil |
| remote branch refs | `git -C <root> for-each-ref --format=%(refname:short) refs/remotes` | nil |
| branch rename | `git -C <root> branch -m <old> <new>` | nil |
| branch delete | `git -C <root> branch -D <name>` | nil |
| validate branch name | `git -C <root> check-ref-format --branch <name>` | nil |
| default remote HEAD | `git -C <root> symbolic-ref -q refs/remotes/origin/HEAD` | nil |
| local HEAD branch | `git -C <root> symbolic-ref --short HEAD` | nil |
| ref exists | `git -C <root> rev-parse --verify --quiet <ref>` | nil |
| symbolic HEAD (any transport) | `git -C <wt> rev-parse --abbrev-ref HEAD` | nil |
| line changes | `git -C <wt> diff HEAD --shortstat` | nil |
| ignored count | `git -C <root> ls-files --others -i --exclude-standard` | nil |
| untracked count | `git -C <root> ls-files --others --exclude-standard` | nil |
| remote list | `git -C <root> remote` | nil |
| remote url | `git -C <root> remote get-url <remote>` | nil |
| fetch | `git -C <root> fetch <remote>` | nil |

### 4.2 Files read
- `<worktree>/.git` (pointer file — `gitdir:` line) — admin-dir & HEAD resolution.
- `<git-common-dir>/worktrees/<name>/gitdir` — worktree dir back-pointer.
- `<git-common-dir>/worktrees/<name>/locked` — lock reason / Supacode-ownership detection.
- `<head-dir>/index.lock` — existence check (gates `line_changes`).
- App bundle info dict (version/build) for lock metadata.

### 4.3 Files / dirs written / moved
- `<git-common-dir>/worktrees/<name>/locked` — atomic write (lock payload) and conditional delete.
- `/tmp/supacode-worktree-trash/<name>-<uuid>` (or `<system-temp>/supacode-worktree-trash/…`) — worktree dir moved here then async-deleted.

### 4.4 Env vars
- Reads `SHELL` (login-shell selection in the shell layer).
- Sets `LANG=C LC_ALL=C LC_MESSAGES=C` for the streaming `wt sw` create (deterministic English git output for progress parsing).
- `wt` honors `GIT_WT_BASE` (worktree base dir) internally; Supacode overrides via `--base-dir`, so this is moot.
- `Worktree.script_environment` exposes `SUPACODE_WORKTREE_PATH` / `SUPACODE_ROOT_PATH` (consumed by other subsystems, not git itself).

### 4.5 Sockets / network
- No direct sockets. Remote operations go through `ssh` (the SSH `ShellClient` rewrites every command into `ssh [-p port] <user@host> <cd … && cmd>`). `git fetch` does network I/O via git itself.

---

## 5. Recommended Rust mapping

**Crate/module:** a backend library crate `supacode-git` (workspace member
`crates/git`), re-exported through the Tauri command layer. Keep it UI-agnostic
(no Tauri/Leptos deps) so it stays unit-testable; the Tauri layer adapts streams
to events.

Suggested layout:
- `crates/git/src/client.rs` — `trait GitClient` (async, the §2.13 facade) + `struct LiveGitClient<S: ShellClient> { shell: S, reference_queries: GitReferenceQueries<S> }`.
- `crates/git/src/reference_queries.rs` — `struct GitReferenceQueries<S>` (§3.13–3.16, grouping helpers).
- `crates/git/src/worktree.rs` — `Worktree`, `WorktreeLocation`, `WorktreeID`, `RepositoryKind`, `relative_path`.
- `crates/git/src/lock.rs` — `SupacodeWorktreeLockMetadata`, write/remove/parse, `admin_directory`, `read_admin_entry`, `WorktreeAdminEntry`.
- `crates/git/src/head_resolver.rs` — `head_url`, `is_worktree_index_locked`.
- `crates/git/src/remote.rs` — `GithubRemoteInfo`, `parse_github_remote_info`.
- `crates/git/src/error.rs` — `GitClientError`, `GitOperation`.
- Shared `trait ShellClient` (separate `supacode-shell` crate) with `LiveShellClient` and `SshShellClient` (§4.5), plus `ShellOutput` / `ShellStreamEvent` / `ShellClientError`.

Suggested fn names mirror Swift: `repo_root`, `worktrees`, `git_worktrees`,
`create_worktree_stream`, `remove_worktree`, `git_common_directory`,
`worktree_admin_entries`, `reconcile_supacode_locks`, `local_branch_names`,
`branch_refs`, `branch_inventory`, `default_remote_branch_ref`,
`automatic_worktree_base_ref`, `symbolic_head_branch`, `line_changes`,
`remote_info`, `remote_names`, `fetch_remote`, `is_valid_branch_name`,
`rename_branch`, `is_bare_repository`, `ignored_file_count`,
`untracked_file_count`.

Crates to use:
- `tokio::process::Command` for spawning; stream stdout/stderr line-by-line with `tokio::io::{BufReader, AsyncBufReadExt}.lines()` merged via `tokio::select!`/`StreamExt`. Reproduce `ShellOutput` normalization (join lines with `\n`, trim).
- `serde` / `serde_json` for `GitWtWorktreeEntry`, `SupacodeWorktreeLockMetadata`. Keep `createdAt` rename and sorted-key output (serde_json keeps struct field order — declare fields alphabetically, or serialize through a `BTreeMap`).
- `regex` (or `once_cell` + `regex`) for the shortstat parse.
- `uuid` for trash dir suffix.
- A **natural-order** string comparator for `localizedStandardCompare` parity (`natord` crate, or a small custom numeric-aware compare). Do NOT use plain `str` ordering — branch lists would sort `-10` before `-2`.
- `thiserror` for `GitClientError`.
- For Tauri streaming: a per-creation `event channel` (e.g. `app.emit("worktree-create://<id>", payload)`), forwarding `GitWorktreeCreateEvent` so xterm.js/Leptos can render progress lines, ending with the `finished` payload.

**The `wt` helper:** Supacode delegates `repo_root`, local `worktrees`, and local
worktree creation to the bundled `wt` bash script. Two viable strategies:
1. **Bundle khoi/git-wt** as a Tauri resource (same as Swift) and shell out to it. Lowest behavioral risk; requires `bash` + `git` on PATH (fine on Linux). Reproduce the C-locale + login-shell-fallback wrappers.
2. **Reimplement `wt`'s root/ls/sw in Rust** (the three subcommands used) on top of plain `git` (`rev-parse`, `worktree list --porcelain`, `worktree add`, plus the ignored/untracked file copy for `--copy-*`). More work but removes the bash/submodule dependency and unifies local+remote code paths (you could drop `git_worktrees`/`create_git_worktree` and always use the porcelain path). Recommended longer-term; match `wt ls --json` field names (`branch/path/head/is_bare`) and the "print final worktree path on stdout" contract if other code depends on them.

DI/testing: keep `GitClient` and `ShellClient` as traits; provide a `MockShellClient` that returns canned `ShellOutput`/streams (mirrors Swift `testValue`). `RepositorySettingsGitClient` becomes a thin trait or three methods reused by the settings feature.

---

## 6. Risks / Linux-vs-macOS differences / redesign notes

1. **Creation-date sort (`worktrees`)**: macOS exposes `creationDate` via
   `URLResourceValues`. On Linux, file birth time isn't available through `std`
   and isn't guaranteed by the filesystem. Use `statx` (via `nix`/`rustix`) for
   `STATX_BTIME` and **fall back to mtime** (Swift already falls back to
   modification date), then to "distant past". Sorting must stay stable on the
   original index for ties. Acceptable behavior change: ordering may differ on
   filesystems without btime.
2. **Bundled `wt` is a bash script + git submodule.** It must be shipped as a
   Tauri resource and made executable, and requires `bash` and `git` on PATH.
   The macOS `Bundle.main.url(forResource:)` lookup becomes a Tauri
   `resolve_resource` path. Consider reimplementing in Rust (see §5) to drop the
   bash dependency. Note Swift `fatalError`s when `wt` is missing — choose a
   graceful error instead.
3. **Default shell / login-shell wrapping** (`/bin/zsh` default, `~/.zshrc`
   sourcing, fish/bash variants). Linux defaults are commonly bash; honor
   `$SHELL` and the same "drivable shells = {zsh,bash,fish}, else /bin/zsh"
   policy — but `/bin/zsh` may not exist on Linux. Pick a sane fallback
   (`/bin/bash`) and keep the rc-sourcing snippet logic (it guards against rc
   files that clobber `$@`). This lives in the Shell subsystem but the git create
   path depends on it.
4. **`localizedStandardCompare`** (natural, locale-aware ordering) is used for
   all branch/ref sorting. Rust has no stdlib equivalent; use a natural-order
   crate. Locale differences are unlikely to matter for branch names but the
   numeric-aware behavior does (sort fidelity for `v2` vs `v10`).
5. **Sorted-keys JSON for the lock file** is a real compatibility contract if a
   user runs both the Swift and Rust builds against the same repo. serde_json
   doesn't sort keys by default — declare struct fields alphabetically or route
   through a `BTreeMap`, and keep the `createdAt` camelCase rename and the
   `{"owner":"supacode"}` fallback literal.
6. **Path normalization**: Swift `standardizedFileURL` (lexical) vs
   `resolvingSymlinksInPath` (symlink-resolving) are used deliberately in
   different spots (`canonicalPath` resolves only the parent so a missing leaf
   still normalizes — needed for orphan worktrees). Map carefully:
   lexical-normalize ≈ a manual `..`/`.` cleanup (not `fs::canonicalize`, which
   hits disk and fails on missing paths); use `fs::canonicalize` only where
   symlink resolution is intended, and replicate the "canonicalize parent +
   re-append leaf" trick.
7. **Process cancellation / hung ssh**: the Swift stream layer sends
   `SIGTERM` then `SIGKILL` (after 2s) to the child when the consuming task is
   cancelled (critical so a stalled ssh worktree-create/list can be timed out).
   Reproduce with `tokio::process::Child::kill` + a delayed `SIGKILL` via `nix`,
   tied to the stream's drop/abort. Without it, remote load probes can hang
   forever.
8. **`/tmp` trash relocation**: keep the `/tmp` then system-temp fallback; ensure
   the move is same-filesystem (rename) where possible, else a copy+delete. On
   Linux `/tmp` may be a separate tmpfs from the repo, so `fs::rename` can fail
   with `EXDEV` — fall back to the system temp dir on the same filesystem, or do
   a recursive move. This is the only "delete worktree quickly then clean up
   async" mechanism; getting it wrong leaves stale worktree dirs.
9. **Bundle version/build metadata**: macOS reads `CFBundleShortVersionString` /
   `CFBundleVersion`. Replace with `env!("CARGO_PKG_VERSION")` and a build-time
   build number (or `None` — fields are optional and forensic-only).
10. **Login-shell PATH fallback** (`shouldFallbackToLoginShell` on exit 127 /
    "command not found") matters on Linux too, since a GUI app launched outside a
    terminal often has a minimal PATH that lacks `git`/`wt`. Keep this retry.
11. **SSH transport assumptions**: remote worktree create/list assume `git` (and
    optionally `wt`) on the remote `$PATH`; Supacode's remote path already uses
    plain-`git` porcelain (`git_worktrees`/`create_git_worktree`) rather than
    `wt`. Preserve that split, or unify on porcelain per §5.
12. **Telemetry**: Sentry breadcrumb/log calls on git failure should become your
    chosen logging/no-op; not load-bearing for behavior.
