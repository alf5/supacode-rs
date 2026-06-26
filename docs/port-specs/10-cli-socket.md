# Porting Spec 10 — CLI + Unix-Socket IPC Protocol

Subsystem: the `supacode` command-line tool, the wire protocol it speaks to the
running app over a Unix domain socket, socket discovery, and the `supacode://`
deeplink URL grammar that the protocol carries.

Swift sources covered:
- `supacode-cli/SupacodeCLI.swift` (+ all of `Commands/`, `Helpers/`, `Transport/`)
- `supacode/Domain/Deeplink.swift`
- `supacode/Clients/Deeplink/DeeplinkClient.swift` (the app-side parser)
- `supacode/Infrastructure/AgentHookSocketServer.swift` (the app-side socket server)
- App-side wiring: `supacode/App/supacodeApp.swift` (`handleQuery`), `supacode/Features/App/Reducer/AppFeature.swift` (`deeplinkReceived` → response), `supacode/Features/Terminal/...` (env injection + list queries)

---

## 1. Purpose & responsibilities

`supacode` is a small standalone CLI binary, bundled inside the app, that lets a
user (or a shell script running inside a Supacode terminal) drive the running
desktop app: focus/create/close worktrees, tabs, and terminal surfaces, run
scripts, open repositories, open settings panes, and query the app's current
topology. It communicates with the already-running app process over a per-process
Unix domain socket using a tiny JSON request/response protocol. Every mutating
command is encoded as a `supacode://` deeplink URL string; queries are a separate
read-only message shape that returns tabular data. If no app is running the CLI
launches it and waits for the socket to appear.

In the Rust/Tauri port this becomes two pieces: (a) a `clap`-based `supacode`
binary crate, and (b) a Tauri-side Unix-socket listener task that parses the same
JSON, dispatches deeplinks/queries into the app's command layer, and writes JSON
responses back. The deeplink string grammar is the stable contract between them.

---

## 2. Data types (exhaustive)

### 2.1 Wire messages (the file/protocol-compat contract)

The socket is `AF_UNIX` / `SOCK_STREAM`. There is **no length framing**. The
request/response boundary is signalled by half-close / EOF:

- **Client → server**: write the entire request JSON, then `shutdown(SHUT_WR)`
  on the socket. The server reads until `read()` returns 0 (EOF).
- **Server → client**: write the entire response JSON, then `close()` the fd.
  The client reads until `read()` returns 0.

Payload is raw UTF-8 JSON bytes (no trailing newline required; the server trims
surrounding whitespace/newlines). Both directions are a single JSON **object**.

#### Request: Command

```json
{ "deeplink": "supacode://worktree/<id>/run" }
```

- Key `deeplink` (String): a `supacode://` URL. Required for a command.
- Any **other top-level string-valued keys** are collected into a `params` map
  (used by queries; ignored for commands in practice). Non-string values are
  dropped.

#### Request: Query

```json
{ "query": "tabs", "worktreeID": "<encoded>" }
```

- Key `query` (String): the resource name. One of `repos`, `worktrees`, `tabs`,
  `surfaces`, `scripts`.
- All other top-level string-valued keys become `params` (e.g. `worktreeID`,
  `tabID`).
- **Precedence:** if both `query` and `deeplink` are present, it is parsed as a
  **query**. (`SocketCommandRequest.init` checks `query` first.)
- If neither `query` nor `deeplink` is present → malformed (server replies error).

Rust shape:

```rust
enum SocketRequest {
    Command { deeplink: String, params: BTreeMap<String, String> },
    Query   { resource: String, params: BTreeMap<String, String> },
}
```

#### Response: Command result

```json
{ "ok": true }
{ "ok": false, "error": "Worktree not found: ..." }
```

- `ok` (Bool, required). `error` (String, optional; present only when `ok=false`).
- Client treats: empty response → "Empty response from Supacode."; non-object or
  missing `ok` → "Malformed response from Supacode."; `ok=false` → throw with the
  `error` string (or "Command failed." if absent).

#### Response: Query result

```json
{ "ok": true, "data": [ { "id": "...", "focused": "1" }, ... ] }
{ "ok": false, "error": "Unknown resource: foo" }
```

- `data` is an **array of `{String:String}` maps**. The client requires this exact
  shape: `data as [[String:String]]`. If `data` is missing or not an array of
  string maps on an `ok=true` response → client error "Unexpected data format in
  query response."
- A query that hits a validation/error path (missing param, not-found) is replied
  to with the **command** error shape `{"ok":false,"error":...}` (no `data`),
  not a query-shaped error.

Rust shape:

```rust
enum SocketResponse {
    CommandResult { ok: bool, error: Option<String> },
    QueryResult   { ok: bool, data: Vec<BTreeMap<String,String>> }, // ok always true here
}
```

Encode `error` only when `Some`. Internal-encoding fallback the Swift server uses
on serialization failure: the literal bytes `{"ok":false,"error":"Internal
encoding error."}`.

#### Per-resource `data` row shapes (query results)

| resource    | required params           | row keys                                                                 |
|-------------|---------------------------|--------------------------------------------------------------------------|
| `repos`     | none                      | `id` (percent-encoded repo path)                                         |
| `worktrees` | none                      | `id` (percent-encoded), `focused`="1" only on the selected worktree     |
| `tabs`      | `worktreeID`              | `id` (UUID string), `focused`="1" on selected tab                       |
| `surfaces`  | `worktreeID`, `tabID`     | `id` (UUID string), `focused`="1" on focused surface; sorted by `id`    |
| `scripts`   | `worktreeID`              | `id` (UUID), `kind` (ScriptKind raw), `name`, `displayName`, `running`="1" or "" |

Notes:
- "focused"/"running" are present-and-non-empty = true, absent-or-empty = false.
  The CLI checks `!(item["focused"] ?? "").isEmpty`. Keep this convention: emit
  `"1"` for true, omit (or `""`) for false.
- `surfaces` rows are sorted ascending by `id` string before sending.
- `scripts` `kind` is `ScriptKind` raw value: `run`, `test`, `deploy`, `lint`,
  `format`, `custom`. `displayName` = `name` for `.custom`, else the kind's
  default name (`Run`/`Test`/`Deploy`/`Lint`/`Format`/`Custom`).

### 2.2 `Deeplink` (parsed action) — `supacode/Domain/Deeplink.swift`

This is the app-side parsed representation. Mirror it in Rust as the dispatch enum.

```rust
enum Deeplink {
    Open,
    Help,
    Worktree { id: WorktreeId, action: WorktreeAction },
    RepoOpen { path: PathBuf },                       // absolute path
    RepoWorktreeNew {
        repository_id: RepositoryId,
        branch: Option<String>,
        base_ref: Option<String>,
        fetch_origin: bool,
        worktree_name: Option<String>,
        worktree_path: Option<String>,                // "location" query param
    },
    Settings { section: Option<DeeplinkSettingsSection> },
    SettingsRepo { repository_id: RepositoryId },
    SettingsRepoScripts { repository_id: RepositoryId },
}

enum WorktreeAction {
    Select,
    Run,                                     // primary run-kind script
    Stop,                                    // all run-kind scripts
    RunScript  { script_id: Uuid },
    StopScript { script_id: Uuid },
    Archive, Unarchive, Delete, Pin, Unpin,
    Tab        { tab_id: Uuid },
    TabNew     { input: Option<String>, id: Option<Uuid> },
    TabDestroy { tab_id: Uuid },
    Surface       { tab_id: Uuid, surface_id: Uuid, input: Option<String> },
    SurfaceSplit  { tab_id: Uuid, surface_id: Uuid, direction: SplitDirection, input: Option<String>, id: Option<Uuid> },
    SurfaceDestroy{ tab_id: Uuid, surface_id: Uuid },
}

enum DeeplinkSettingsSection { // serde rename_all not needed; raw == lowercase identifier
    General, Notifications, Worktrees, Developer, Shortcuts, Scripts, Updates, Github,
}
```

`DeeplinkSettingsSection` raw string values are exactly the lowercased case names:
`general`, `notifications`, `worktrees`, `developer`, `shortcuts`, `scripts`,
`updates`, `github`. **Legacy alias:** `codingAgents` must also map to `developer`.

`WorktreeId` / `RepositoryId` are newtype wrappers over `String` (filesystem-path
identifiers, may contain `/`). `SplitDirection` is `Horizontal | Vertical`.

### 2.3 `SplitDirection` (`supacode/Domain/SplitDirection.swift`, mirrored in CLI `CLISplitDirection`)

- Raw values: `horizontal`, `vertical`.
- Parse accepts abbreviations: `"h"` → horizontal, `"v"` → vertical (both the CLI
  arg parser and the app-side `SplitDirection(rawValue:)`).
- Default when the deeplink omits `direction=`: **`horizontal`**.
- CLI arg `allValueStrings` for help: `["horizontal","h","vertical","v"]`.

### 2.4 Errors (`SocketClient.Error`)

Variants and message text (preserve the user-facing strings):
- `connectionFailed(path, errno)` → "Failed to connect to socket at \<path>: \<strerror>"
- `socketConfigFailed(errno)` → "Failed to configure socket: \<strerror>"
- `writeFailed(errno)` → "Failed to write to socket: \<strerror>"
- `readFailed(errno)` → "Failed to read from socket: \<strerror>"
- `responseError(String)` → message verbatim (used for all higher-level errors:
  empty/malformed response, multi-instance, timeouts, launch failure).

---

## 3. CLI command surface (clap)

Binary name: **`supacode`**. Abstract: "Control Supacode from the command line."
Default subcommand (when invoked with no subcommand): **`open`**.

Subcommands and the deeplink/query each produces:

### `open`
"Bring Supacode to the front." → dispatch `supacode://`.

### `worktree` (default subcommand: `focus`)
Each subcommand resolves a worktree id via `-w/--worktree` flag or
`$SUPACODE_WORKTREE_ID`.
- `worktree list [-f/--focused]` → **query** `worktrees`; prints each `id`, one
  per line; `-f` filters to focused only. Focused rows are ANSI-underlined.
- `worktree focus [-w]` (default) → `supacode://worktree/<id>`.
- `worktree run [-w] [-c/--script <uuid>]` → no script: `supacode://worktree/<id>/run`;
  with script: validate UUID, `supacode://worktree/<id>/script/<UUID>/run`.
- `worktree stop [-w] [-c/--script <uuid>]` → `.../stop` or `.../script/<UUID>/stop`.
- `worktree script list [-w]` → **query** `scripts` with param `worktreeID=<id>`;
  prints tab-separated `id\tkind\tdisplayName`, running rows underlined.
- `worktree archive|unarchive|delete|pin|unpin [-w]` →
  `supacode://worktree/<id>/<action>` (action = literal verb).

`-c` short flag is `customShort("c")` (because `-s` is taken elsewhere). `--script`
must be a well-formed UUID; emit canonical uppercase `UUID.uuidString` form. On
invalid UUID the CLI fails **before dispatching** with: "Invalid --script value:
expected a UUID. Run `supacode worktree script list` to list script IDs."

### `tab` (default subcommand: `focus`)
- `tab list [-w] [-f]` → query `tabs` {worktreeID}; print ids, underline focused,
  `-f` filters.
- `tab focus [-w] [-t/--tab]` (default) → `supacode://worktree/<w>/tab/<t>`.
- `tab new [-w] [-i/--input <cmd>] [--id <uuid>]` → if `--id` omitted, generate a
  fresh UUID; build `supacode://worktree/<w>/tab/new?input=<enc>&id=<uuid>` (params
  only when present); **print the resolved id to stdout** after dispatch.
- `tab close [-w] [-t]` → `supacode://worktree/<w>/tab/<t>/destroy`.

### `surface` (default subcommand: `focus`)
- `surface list [-w] [-t] [-f]` → query `surfaces` {worktreeID, tabID}; print ids,
  underline focused, `-f` filters.
- `surface focus [-w] [-t] [-s/--surface] [-i/--input]` (default) →
  `supacode://worktree/<w>/tab/<t>/surface/<s>` plus `?input=<enc>` if given.
- `surface split [-w] [-t] [-s] [-i/--input] [-d/--direction h|v] [--id <uuid>]` →
  resolve id (generate if absent), build
  `.../surface/<s>/split?direction=<dir>&input=<enc>&id=<uuid>` (params only when
  present), then **print resolved id**.
- `surface close [-w] [-t] [-s]` → `.../surface/<s>/destroy`.

### `repo`
- `repo list` → query `repos`; print each `id`.
- `repo open <path>` → `supacode://repo/open?path=<enc>` (path is a positional arg,
  must be absolute — the app rejects non-`/`-prefixed paths).
- `repo worktree-new [-r/--repo] [--branch] [--base] [--fetch] [--name] [--location]`
  → resolve repo id (flag or `$SUPACODE_REPO_ID`), build
  `supacode://repo/<repoID>/worktree/new?branch=&base=&fetch=true&name=&location=`
  (each only when present; `fetch` emits `fetch=true` only when the flag is set).

### `settings` (runs base = open settings root)
- bare `settings` → `supacode://settings`.
- `settings general|notifications|worktrees|developer|shortcuts|scripts|updates|github`
  → `supacode://settings/<section>`.
- `settings repo [-r/--repo]` → `supacode://settings/repo/<repoID>`.
- `settings repo scripts [-r/--repo]` → `supacode://settings/repo/<repoID>/scripts`.
  (`--repo` is shared via an `@OptionGroup`/clap `Args` struct `RepoIDOptions` so
  parent and child both accept it.)

### `socket`
"List active Supacode sockets." → call `SocketDiscovery.listAll()`; if empty throw
"No Supacode sockets found. Is the app running?"; else print each path, one per line.
(This subcommand does **not** auto-launch the app.)

### Output formatting (`Helpers/ListFormatting.swift`)
- `formatListLine(text, focused)`: focused → wrap in ANSI underline
  `"\u{1B}[4m" + text + "\u{1B}[0m"`; else plain text.
- `formatScriptListLine(row, running)`: columns `id\tkind\tname` where
  `name = displayName ?? name ?? ""`; each column sanitized by replacing `\t`,
  `\n`, `\r` with spaces; whole line underlined if running.

---

## 4. Key behaviors / algorithms

### 4.1 Percent-encoding rules (must match exactly for interop)

Two distinct encodings:

1. **Query-value encoding** (`DeeplinkURLBuilder.percentEncodeQueryValue`): start
   from `CharacterSet.urlQueryAllowed`, then **remove `&` and `=`** from the
   allowed set (so they get encoded and can't break the `?a=b&c=d` grammar).
   Applied to: `input`, `path`, `branch`, `base`, `name`, `location` query values.
   `direction` and `id` (UUIDs) are inserted raw (no encoding).
   - Swift `urlQueryAllowed` includes a wide set of unreserved + sub-delims. In
     Rust, replicate with `percent_encoding` using a custom `AsciiSet`. The exact
     allowed set is `urlQueryAllowed` (RFC 3986 query chars) minus `&` and `=`.
     Recommended pragmatic equivalent: percent-encode everything except the
     unreserved set `A–Z a–z 0–9 - . _ ~` plus the query sub-delims Swift allows
     (`! $ ' ( ) * + , ; : @ / ?`), but **always encode `&` `=` ` ` `#` `%`**.
     The receiver percent-decodes, so over-encoding is safe; under-encoding `&`/`=`
     is not. When in doubt, encode more.

2. **Path-id encoding** (`normalizeRepoID`, and the app-side query encoders):
   `CharacterSet.urlPathAllowed` **minus `/`**. Used for repo ids and worktree ids
   so a filesystem path's slashes become `%2F` and don't split into path segments.

### 4.2 Repo-id normalization (`resolveRepoID` / `normalizeRepoID`)

When `--repo` is given explicitly:
1. percent-**decode** the input (in case the user already encoded it),
2. ensure a single trailing `/` (append if missing),
3. percent-**encode** with `urlPathAllowed \ {/}`.
When `--repo` omitted, use `$SUPACODE_REPO_ID` as-is (already encoded by the app).

### 4.3 Worktree-id handling

The builder inserts the worktree id verbatim into the path (the value normally
comes from `$SUPACODE_WORKTREE_ID`, already percent-encoded by the app). The
app-side parser **percent-decodes** segment 0 and **strips a single trailing `/`**
so ids with/without a trailing slash resolve to the same worktree. Note the
worktree id (from a standardized file URL) usually *has* a trailing slash; the
`scripts` query handler tolerates both `decoded` and `decoded + "/"`.

### 4.4 Deeplink URL parsing (app side) — `DeeplinkParser.parse`

Critical detail for the Rust parser: **operate on the percent-encoded path**, not
the decoded one. Swift uses `url.path()` (which keeps `%2F` intact) and splits on
`/`, then decodes each segment individually. Splitting a decoded path would
wrongly break ids that contain literal slashes. In Rust: take the raw path string,
`split('/')` dropping empties, then percent-decode each segment.

Algorithm:
1. Require scheme `supacode`, else ignore (return None / log).
2. `host` = first authority component. If host empty/absent → `Deeplink::Open`.
   Note custom-scheme URLs put the route in the host: `supacode://worktree/...` →
   host=`worktree`, path=`/...`.
3. `pathSegments` = encoded path split on `/`, empties omitted, each decoded.
   `queryItems` = parsed query pairs.
4. Switch on host:
   - `worktree` → `parseWorktree`.
   - `repo` → `parseRepo`.
   - `help` → `Deeplink::Help`.
   - `settings` → settings routing (below).
   - default → unrecognized, None (log warning).

**`parseWorktree`:**
- segments empty → None.
- seg0 = decoded worktree id (non-empty required); strip one trailing `/`.
- only seg0 → `Worktree{Select}`.
- seg1 action: `run`→Run, `stop`→Stop, `archive`/`unarchive`/`delete`/`pin`/`unpin`
  → matching action, `tab`→`parseWorktreeTab`, `script`→`parseWorktreeScript`,
  else None.

**`parseWorktreeScript`:** needs ≥4 segments `script/<uuid>/<verb>`; seg2 must parse
as UUID; verb `run`→RunScript, `stop`→StopScript, else None.

**`parseWorktreeTab`** (segments: `worktree/<id>/tab/...`, so index 2 is the 3rd):
- need ≥3 segments.
- seg2 == `new` → `TabNew{ input = query "input", id = query "id" as UUID }`.
- else seg2 must be a UUID (tab id).
- if seg3 == `destroy` → `TabDestroy`.
- if ≥5 segments and seg3 == `surface` → `parseWorktreeSurface`.
- else → `Tab{tab_id}`.

**`parseWorktreeSurface`** (`.../surface/<surfaceUUID>[/destroy|/split]`):
- seg4 must be UUID (surface id).
- `input` = query "input".
- if ≥6 and seg5 == `destroy` → `SurfaceDestroy`.
- if ≥6 and seg5 == `split` → direction = query "direction" or default
  `"horizontal"`; must parse to `SplitDirection` (accepts h/v); `id` = query "id"
  as UUID; → `SurfaceSplit`.
- else → `Surface{tab,surface,input}`.

**`parseRepo`:**
- seg0 == `open` → require query `path` non-empty AND starting with `/` (absolute);
  → `RepoOpen{ path }`. Missing/relative → None.
- else seg0 = decoded repo id (non-empty); require ≥3 segments with seg1==`worktree`,
  seg2==`new`; read query params `branch`, `base`, `fetch` (== "true"), `name`,
  `location` → `RepoWorktreeNew`.

**settings routing** (host == `settings`):
- seg0 == `repo`: require ≥2 segments; decode seg1 as repo id (non-empty). If ≥3
  segments, seg2 must == `scripts` → `SettingsRepoScripts`, else None. With exactly
  2 → `SettingsRepo`.
- else: `section` = seg0 mapped via `DeeplinkSettingsSection(rawValue:)`, with the
  legacy alias `codingAgents` → `developer`. Unrecognized section → the closure
  returns nil, yielding `Settings{ section: None }` (i.e. open settings root). No
  seg0 → `Settings{ None }`.

### 4.5 Socket discovery (`SocketDiscovery`)

- **Directory:** `/tmp/supacode-<uid>` where `<uid>` is the real uid (`getuid()`).
- **Socket file name:** `pid-<pid>` (the app's process id).
- `fromEnvironment()` → `$SUPACODE_SOCKET_PATH`.
- `isAlive(path)`: take last path component; require prefix `pid-`; parse the
  remainder as i32 pid; alive iff `kill(pid, 0) == 0`.
- `listAll()`: read directory entries; for each `pid-<n>` with alive pid, return
  `"<dir>/<entry>"`. If the directory doesn't exist → return empty (Swift special-
  cases `NSFileReadNoSuchFileError`); other read errors (e.g. EACCES) propagate.

### 4.6 Socket resolution + app launch (`Dispatcher.resolveSocket`)

1. If `$SUPACODE_SOCKET_PATH` set **and** `isAlive` → use it (fast path inside a
   Supacode terminal).
2. Else `listAll()`:
   - exactly 1 → use it.
   - >1 → error: "Multiple Supacode instances found. Run inside a Supacode
     terminal or specify SUPACODE_SOCKET_PATH.\n" + each path on its own line.
   - 0 → `launchApp()` then `waitForSocket(timeout: 10s)`.
3. `launchApp()`: run `/usr/bin/open -a Supacode`, capture stderr; non-zero exit →
   throw with trimmed stderr (or "Failed to launch Supacode (exit N)."). **macOS-
   specific — must be redesigned for Linux (see §6).**
4. `waitForSocket`: write "Waiting for Supacode to start...\n" to stderr; poll
   `listAll()` every 0.1s until first socket appears or 10s deadline; on timeout
   throw "Timed out waiting for Supacode to start." (or last listAll error).

### 4.7 Dispatch (`Dispatcher.dispatch` / `QueryDispatcher.query`)

- `dispatch(deeplinkURL)`: resolve socket; JSON `{"deeplink": url}`; send; require
  `ok==true` else throw `error`.
- `query(resource, params)`: resolve socket; JSON `{"query": resource, ...params}`;
  send; parse `ok` + `data` array of string maps; return rows.

### 4.8 Low-level client socket I/O (`SocketClient`)

- Create `AF_UNIX`/`SOCK_STREAM`; build `sockaddr_un`; reject path longer than
  `sun_path` (≈104 bytes on macOS, 108 on Linux) with `ENAMETOOLONG`; `connect`.
- `writeAll`: loop handling partial writes and `EINTR`.
- After writing, `shutdown(SHUT_WR)` so the server sees EOF.
- Set `SO_RCVTIMEO` = 5s. Read in 4096-byte chunks until EOF (0). On `EAGAIN`/
  `EWOULDBLOCK` → "Timed out waiting for response from Supacode." On `EINTR` →
  retry. Append all bytes; then parse.

### 4.9 Server socket (`AgentHookSocketServer`) — app side

- On init: compute `dir = /tmp/supacode-<uid>`, `path = dir/pid-<pid>`. Create dir
  with mode **0700** (`withIntermediateDirectories`). `pruneStaleSocketFiles(dir)`
  removes `pid-<n>` files whose pid is dead (`kill(pid,0) != 0`). `unlink(path)`
  then bind. `listen(backlog: 8)`.
- Accept loop runs on a detached task; `poll(POLLIN, 200ms)`, retry on `EINTR`.
- Per connection: `accept`; set `SO_RCVTIMEO` 5s; `readPayload` until EOF, cap at
  **65536 bytes** (drop if exceeded); UTF-8 decode; trim whitespace; require
  non-empty and a leading `{` (JSON object) else drop. Parse to command/query,
  keeping the client fd open to write the response, then `close(fd)` after writing.
- If the payload starts with `{` but fails to parse → reply
  `{"ok":false,"error":"Malformed request."}` so the CLI doesn't hang. Otherwise
  just close.
- `deinit`/`shutdown`: cancel the task and `unlink(socketPath)`.
- The same socket historically also carried agent-hook presence events; **that is
  gone** — presence now travels as OSC 3008 in the terminal (`AgentPresenceOSC`).
  The socket carries only the CLI control protocol. (The `AgentHookEvent` struct
  still lives in this file but is no longer received over the socket; it is **not
  part of this subsystem's wire protocol** and can be ignored for the port here.)

### 4.10 App-side dispatch of a command (response semantics)

`onCommand(url, clientFD)` → `store.send(.deeplinkReceived(url, source:.socket,
responseFD: clientFD))`. The reducer:
- Parse fails → reply `{"ok":false,"error":"Invalid deeplink: <url>"}`.
- App still loading (`isInitialLoadComplete == false`) → reply
  `{"ok":false,"error":"Supacode is still loading. Try again."}` (does **not**
  queue socket commands).
- Otherwise run the action. If it raised a user alert, that's treated as failure:
  reply `ok=false` with the alert's message text (or "Command failed."). Success →
  `ok=true`.
- If the action needs a confirmation dialog (destructive worktree actions), the
  fd is **held** in `deeplinkInputConfirmation.responseFD` and the response is sent
  when the dialog resolves; on app quit any held fd is drained with "Supacode is
  quitting."

For the Rust port the equivalent: the socket handler awaits the command's result
(success/error string) and writes the response; long-running confirmations should
resolve to a oneshot channel that the listener awaits before replying.

### 4.11 Env vars injected into terminal sessions

When the app spawns a terminal surface it injects (see `surfaceEnvironment`):
- `SUPACODE_SOCKET_PATH` = the app's socket path (only if a socket exists).
- `SUPACODE_REPO_ID` = repo root path, percent-encoded (`urlPathAllowed \ {/}`).
- `SUPACODE_WORKTREE_ID` = worktree id raw value, percent-encoded (same set).
- `SUPACODE_TAB_ID` = tab UUID string.
- `SUPACODE_SURFACE_ID` = surface UUID string.
- (Also `ZMX_DIR`, and prepends the bundled CLI's `bin` dir to `PATH` so
  `supacode` resolves to the CLI, not the app binary — port: prepend the dir
  containing the `supacode` CLI binary to `PATH`.)

These are the defaults the CLI reads via `EnvironmentDefaults` and `resolve*ID`.

---

## 5. External interactions

- **Unix socket** at `/tmp/supacode-<uid>/pid-<pid>` (server binds, clients
  connect). Dir mode 0700.
- **Process spawn (macOS only):** `/usr/bin/open -a Supacode` to launch the app.
- **`kill(pid, 0)`** liveness probes (no signal sent).
- **Env vars (read by CLI):** `SUPACODE_SOCKET_PATH`, `SUPACODE_WORKTREE_ID`,
  `SUPACODE_TAB_ID`, `SUPACODE_SURFACE_ID`, `SUPACODE_REPO_ID`, plus `PATH`.
- **stdout:** ids / list output. **stderr:** "Waiting for Supacode to start..."
- No git commands are run by this subsystem directly (worktree creation etc. are
  performed app-side after the deeplink is dispatched).
- Files: only the socket file and the `/tmp/supacode-<uid>` directory.

---

## 6. Recommended Rust mapping

### Crates / modules
- **`supacode-cli`** (binary crate): `clap` (derive) for the command tree;
  `serde_json` for request encode; module `transport` for the client socket
  (`tokio::net::UnixStream` or std `UnixStream`), `discovery`, `dispatcher`,
  `deeplink_url` (the builder). Mirror the Swift file layout
  (`commands/`, `helpers/`, `transport/`).
- **`supacode-ipc`** (shared lib crate): the wire types (`SocketRequest`,
  `SocketResponse`), the `Deeplink`/`WorktreeAction`/`SplitDirection`/
  `DeeplinkSettingsSection` enums, the **deeplink URL builder** and **parser**
  (single source of truth, used by both CLI and Tauri side), and the
  percent-encoding sets. This guarantees builder↔parser stay in sync.
- **Tauri side** (in the app crate): a `cli_socket` module with an async listener
  task spawned at startup that binds the socket, parses requests via
  `supacode-ipc`, and routes:
  - commands → parse to `Deeplink`, invoke the same internal command layer the UI
    uses, await result, reply.
  - queries → read app state (repos/worktrees/tabs/surfaces/scripts), build the
    `Vec<BTreeMap<String,String>>`, reply.

### Suggested names
- `transport::SocketClient::send_and_receive(path, bytes) -> Result<()>`
  and `send_and_receive_data(...) -> Result<Vec<u8>>`.
- `discovery::{from_environment, is_alive, list_all, socket_dir}`.
- `dispatcher::{resolve_socket, dispatch, ensure_app_running}`.
- `deeplink_url::DeeplinkUrlBuilder` (free functions matching the Swift names).
- `deeplink::parse(&Url) -> Option<Deeplink>` and `DeeplinkSettingsSection`.
- Server: `cli_socket::Listener`, `handle_command`, `handle_query`,
  `SocketResponse::{ok, err, query}`.

### Useful crates
- `clap` (derive), `serde` + `serde_json`, `uuid`, `url` (or hand-rolled splitter —
  but be careful to keep `%2F` intact; `url` decodes the path, so prefer parsing
  the raw string yourself), `percent-encoding` (custom `AsciiSet`s), `tokio`
  (`net::UnixListener`/`UnixStream`, `time::timeout`), `nix` (for `kill(pid, 0)`
  via `nix::sys::signal::kill(pid, None)` and uid via `nix::unistd::getuid`),
  `dirs`/`whoami` if needed. Tauri command/event plumbing for app-side dispatch.

---

## 7. Risks / Linux-vs-macOS differences / redesign notes

1. **App launch is macOS-specific.** `/usr/bin/open -a Supacode` does not exist on
   Linux. Replace with: launch the Tauri binary by absolute path (resolve via the
   install location / `$PATH` / a `.desktop` entry / `xdg-open` of the registered
   `supacode://` scheme), detached. Decide whether the CLI should auto-launch at
   all, or just error "Supacode is not running."

2. **`sun_path` length.** Linux `sockaddr_un.sun_path` is 108 bytes (macOS ~104).
   `/tmp/supacode-<uid>/pid-<pid>` is short, so fine. Keep the length guard.
   Consider `$XDG_RUNTIME_DIR/supacode/pid-<pid>` instead of `/tmp` on Linux for
   correct per-user isolation and auto-cleanup, but **note this changes the
   discovery contract** — CLI and app must agree. If keeping `/tmp/supacode-<uid>`,
   it remains compatible and simplest; document the choice.

3. **uid acquisition.** `getuid()` on Linux via `nix::unistd::getuid()`. Fine.

4. **Custom-scheme URL parsing.** The Rust `url` crate percent-decodes
   `Url::path()`, which would corrupt ids containing `%2F`. Parse the raw URL
   string yourself: strip `supacode://`, take the host up to the first `/` or `?`,
   take the raw path, split on `/`, decode each segment. Reproduce the
   "host is the route" behavior and the `Open` fallback for empty host.

5. **Percent-encoding parity.** Swift's `urlQueryAllowed`/`urlPathAllowed` sets are
   specific. Exact byte-for-byte parity matters only for which characters get
   `%`-escaped; since the receiver always decodes, **over-encoding is safe**.
   Define conservative `AsciiSet`s and add round-trip tests against sample ids/paths
   with spaces, `&`, `=`, `/`, unicode.

6. **No framing = relies on half-close.** Preserve the `shutdown(SHUT_WR)` →
   read-to-EOF protocol on both sides. A Rust async server must read until EOF and
   the client must half-close its write side; forgetting either deadlocks. Keep the
   64 KB cap and 5 s timeouts.

7. **Multi-instance & focused selection.** Multiple live sockets is an error path
   the CLI surfaces; the app prunes dead `pid-*` files on startup. Replicate
   pruning to avoid stale-socket accumulation in `/tmp`.

8. **Terminal/surface semantics changed.** "surfaces" now map to PTY panes +
   xterm.js, and "tabs" to UI tabs. The query/command vocabulary
   (worktree/tab/surface ids, focus, split direction) carries over unchanged, but
   the app-side implementations of `listTabs`/`listSurfaces`/split/destroy must be
   reimplemented against the PTY/Leptos model. Surface ids and tab ids remain
   UUIDs; worktree/repo ids remain filesystem-path strings.

9. **Confirmation-dialog response holding.** The destructive worktree actions
   (delete/archive) defer the socket reply until the user confirms in the UI. In
   the Tauri port, wire the UI confirmation back through a channel so the socket
   listener can complete the reply (and reply with an error on app shutdown).

10. **`AgentHookEvent`/OSC presence is out of scope here** — it shares the same
    Swift file but no longer uses the socket. Do not port it as part of the CLI
    protocol; the socket is CLI-control-only.
