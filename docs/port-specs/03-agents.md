# Porting Spec 03 — Coding-Agent Integrations, Hooks & Presence

Status: authoritative port spec. Target: Rust (Cargo workspace) + Tauri v2 + Leptos (CSR) + portable-pty + xterm.js. Source: Swift `SupacodeSettingsShared` + `supacode` app.

This document covers how Supacode detects coding agents (Claude Code, Codex, Copilot CLI, Kiro, OpenCode, Pi) running inside its terminals, the OSC-3008 presence/notify wire protocol, the hook/skill files installed into each agent's settings, the Unix-socket CLI control server, and the in-app presence state machine. It is the file-format and wire-protocol compatibility contract: agents/hooks written by older or newer Supacode builds, and hooks emitted from a remote SSH host, must keep working byte-for-byte.

---

## 1. Purpose & responsibilities

Supacode shows a live "who is working" badge per terminal surface (idle / busy / awaiting-input) plus rich notifications, for every supported coding agent. It achieves this two ways: (a) the app **installs hook scripts / plugins** into each agent's own settings files; those hooks emit **OSC 3008 escape sequences** into the terminal stream, which the app parses out of the PTY output; and (b) a **Unix-domain-socket server** carries the separate CLI control protocol (deeplinks + queries) from the bundled `supacode` CLI. Presence and notifications travel **only** over OSC 3008 (works over SSH); the socket no longer carries presence. The subsystem also tracks process liveness (via `kill(pid,0)`) so a crashed local agent's badge is reaped.

---

## 2. Data types (exhaustive, with Rust mapping + serde notes)

### 2.1 `SkillAgent` — the agent enum (canonical IDs)

Swift: `public enum SkillAgent: String, CaseIterable, Codable` (`SupacodeSettingsShared/Models/SkillAgent.swift`). The **raw value is the lowercase case name** and is the on-wire `agent` / context-id token — a protocol contract.

| Case | rawValue (wire id) | `configDirectoryName` | `displayName` | `assetName` |
|------|--------------------|-----------------------|---------------|-------------|
| claude   | `claude`   | `.claude`          | `Claude Code` | `claude-code-mark` |
| codex    | `codex`    | `.codex`           | `Codex`       | `codex-mark` |
| copilot  | `copilot`  | `.copilot`         | `Copilot CLI` | `copilot-mark` |
| kiro     | `kiro`     | `.kiro`            | `Kiro`        | `kiro-mark` |
| opencode | `opencode` | `.config/opencode` | `OpenCode`    | `opencode-mark` |
| pi       | `pi`       | `.pi/agent`        | `Pi`          | `pi-mark` |

Rust:
```rust
#[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SkillAgent { Claude, Codex, Copilot, Kiro, Opencode, Pi }
```
Provide `fn raw(&self) -> &'static str`, `config_directory_name()`, `display_name()`, `asset_name()`, and `ALL: [SkillAgent; 6]`. `configDirectoryName` is used to build the CLI-skill path (`<home>/<configDirectoryName>/skills/supacode-cli/...`); note it can contain a slash (`.config/opencode`, `.pi/agent`).

### 2.2 `HookEvent` — emitted lifecycle events (OSC path)

Swift: `enum HookEvent: String` (`AgentHookSettingsCommand.swift`). These are the values that go in the OSC `event=` field and that `AgentPresenceOSC.parse` accepts.

| Case | rawValue |
|------|----------|
| sessionStart  | `session_start` |
| sessionEnd    | `session_end` |
| busy          | `busy` |
| awaitingInput | `awaiting_input` |
| idle          | `idle` |

Note: there is a **separate** `AgentHookEvent.EventName` enum (the legacy socket-JSON envelope) that additionally has `notification`; see §2.13. `HookEvent` (OSC) has no `notification` case — notify rides a disjoint `kind=notify` metadata shape.

Rust: `#[serde(rename_all = "snake_case")]` enum, but most use is as a `&'static str` raw value when generating shell. Keep an explicit `fn raw()`.

### 2.3 `AgentPresenceOSC` constants (wire protocol — §3 has the algorithms)

Swift `enum AgentPresenceOSC` (`AgentPresenceOSC.swift`). Static constants (all are protocol contracts):

- `surfaceEnvVar = "SUPACODE_SURFACE_ID"` — emit gate (present only on a Supacode surface).
- field keys: `eventField="event"`, `pidField="pid"`, `kindField="kind"`, `titleField="title"`, `bodyField="body"`.
- `notifyKind = "notify"`.
- `notifyBodyKeys = ["message", "last_assistant_message", "assistant_response"]` (precedence order; first non-empty wins).
- `notifyBodyByteBudget = 1000`, `notifyTitleByteBudget = 160` (byte caps; keep total OSC under libghostty's 2048-byte buffer or the whole sequence is discarded).
- `dedupedFields = {"event","kind"}` — keys that must NOT appear twice (anti-splice).
- OSC sequence framing: opener `ESC ] 3008 ;` (`\033]3008;`), terminator `ST` = `ESC \` (`\033\\`).

### 2.4 `AgentPresenceOSC.Signal` (parsed presence)

| Field | Rust type | Notes |
|-------|-----------|-------|
| `agent` | `String` | context id (= SkillAgent rawValue, but stored raw String) |
| `eventRawValue` | `String` | a known `HookEvent` rawValue (parse rejects unknown) |
| `pid` | `Option<i32>` (`pid_t`) | local agent pid; **only positive values accepted** |

### 2.5 `AgentPresenceOSC.NotifySignal` (parsed notify)

| Field | Rust type | Notes |
|-------|-----------|-------|
| `agent` | `String` | context id |
| `title` | `Option<String>` | nil-on-empty; caller falls back to agent name |
| `body` | `Option<String>` | nil-on-empty |
| `wireBodyByteCount` | `usize` | raw base64 byte count of `body=` field before decode; >0 with `body=None` ⇒ a truncation worth logging |

### 2.6 `AgentHookGroup` / `AgentCommandHook` (Claude/Codex grouped hook shape)

Swift (`AgentHookPayloadSupport.swift`), `Encodable`:

`AgentHookGroup`:
| JSON key | Rust type | Notes |
|----------|-----------|-------|
| `matcher` | `Option<String>` | omitted when `None` (`encodeIfPresent` semantics — see note below) |
| `hooks` | `Vec<AgentCommandHook>` | required |

`AgentCommandHook`:
| JSON key | Rust type | Value / default |
|----------|-----------|-----------------|
| `type` | `String` | constant `"command"` |
| `command` | `String` | the composite shell command |
| `timeout` | `i64` | per-event seconds (see §2.9 tables) |

> Serde note: Swift synthesizes `Encodable` for `AgentHookGroup`, so an `Optional` `matcher` that is `nil` is **omitted** from JSON. But several payloads pass `matcher: ""` (empty string) explicitly — that is encoded as `"matcher": ""`, NOT omitted. Reproduce exactly: `Option<String>` with `skip_serializing_if = "Option::is_none"`, and pass `Some("")` where Swift passes `""`.

### 2.7 `KiroHookEntry` (Kiro flat hook shape)

Swift (`KiroHookSettings.swift`), `Encodable`. Kiro does NOT use the group wrapper.

| JSON key | Rust type | Notes |
|----------|-----------|-------|
| `command` | `String` | composite command (asserts non-empty) |
| `timeout_ms` | `i64` | `CodingKeys` maps `timeoutMs` → `timeout_ms`; `max(1, timeoutMs)` |

### 2.8 `JSONValue` (generic JSON tree)

Swift `enum JSONValue` (`Models/JSONValue.swift`): `null | bool(Bool) | int(Int) | double(Double) | string(String) | array([JSONValue]) | object([String:JSONValue])`, `Codable` via single-value container; accessors `objectValue/arrayValue/stringValue` return `Optional`. Rust: use `serde_json::Value` directly (it already distinguishes object/array/string and round-trips). The installers only ever inspect `["hooks"]` → object → per-event → array → group/entry objects → `["command"]` string.

### 2.9 Per-agent canonical hook maps (THE installed content)

All commands are produced by `AgentHookSettingsCommand.compositeCommand(events:forwardStdinAsNotification:agent:)` (§3.2) unless noted. Timeouts are load-bearing for byte-for-byte `installState` comparison.

**Claude** (`ClaudeHookSettings` → `~/.claude/settings.json`, grouped format). Events (PascalCase keys):

| Event key | group(s) | command (events / notify) | timeout |
|-----------|----------|---------------------------|---------|
| `SessionStart` | 1 group, no matcher | `[sessionStart]`, no notify | 5 |
| `UserPromptSubmit` | 1 group, no matcher | `[busy]` | 10 |
| `PreToolUse` | group A `matcher:""` | `[busy]` | 5 |
| `PreToolUse` | group B `matcher:"AskUserQuestion\|ExitPlanMode"` | `[awaitingInput]` | 5 |
| `PostToolUse` | 1 group `matcher:""` | `[idle]` | 5 |
| `Notification` | 1 group `matcher:""` | `[awaitingInput]` + notify | 10 |
| `Stop` | 1 group, no matcher | `[idle]` + notify | 10 |
| `SessionEnd` | 1 group `matcher:""` | `[sessionEnd, idle]` (composite, 2 events, no notify) | 5 |

Array order in `PreToolUse` matters: matcher-`""` busy fires first, then the named matcher's awaiting-input wins. `awaitingInputToolMatcher = "AskUserQuestion|ExitPlanMode"`. Only Claude has tool-level granularity (busy on PreToolUse, idle on PostToolUse).

**Codex** (`CodexHookSettings` → `~/.codex/hooks.json`, grouped format, PascalCase keys). Plus a config-toml feature flag (§4.2).

| Event key | command | timeout |
|-----------|---------|---------|
| `SessionStart` | `[sessionStart]` | 5 |
| `UserPromptSubmit` | `[busy]` | 10 |
| `Stop` | `[idle]` + notify | 10 |

Turn-level only; no PreToolUse/PostToolUse, no SessionEnd (badge cleared by liveness sweep).

**Kiro** (`KiroHookSettings` → `~/.kiro/agents/kiro_default.json`, FLAT format, camelCase keys). `defaultTimeoutMs = 10000`.

| Event key | command | timeout_ms |
|-----------|---------|------------|
| `agentSpawn` | `[sessionStart]` | 5000 |
| `userPromptSubmit` | `[busy]` | 10000 |
| `stop` | `[idle]` + notify | 10000 |

**Copilot** (`CopilotHookSettings` → `~/.copilot/hooks/supacode.json`, OWN file). Encodes a `Payload` struct, `[.prettyPrinted, .sortedKeys, .withoutEscapingSlashes]`. Shape:
```json
{ "version": 1, "hooks": { "<event>": [ { "type": "command", "bash": "<cmd>", "timeoutSec": <n> } ] } }
```
| Event key | command | timeoutSec |
|-----------|---------|------------|
| `sessionStart` | `[sessionStart]` | 5 |
| `userPromptSubmitted` | `[busy]` | 10 |
| `preToolUse` | `[busy]` | 5 |
| `postToolUse` | `[busy]` | 5 |
| `agentStop` | `[idle]` + notify | 10 |
| `sessionEnd` | `[sessionEnd]` | 5 |
| `notification` | special `notificationCommand` (see below) | 10 |

`Hook` struct fields: `type="command"` (constant), `bash: String`, `timeoutSec: Int`. `version = 1`. `ownershipMarker = AgentHookSettingsCommand.ownershipMarker`.

Copilot `notificationCommand` is hand-composed (does NOT use `compositeCommand`):
```
[ -n "${SUPACODE_SURFACE_ID:-}" ] && { __in=$(cat); case "$__in" in *permission_prompt*|*elicitation_dialog*) <ttyResolve>; <emitShell awaiting_input>; <emitNotifyShell readsStdin:false> ;; esac; } >/dev/null 2>&1 || true # supacode-managed-hook
```
i.e. only `permission_prompt` / `elicitation_dialog` notifications flip to awaiting-input + alert; everything else no-ops (agentStop owns the done-alert). Note `emitNotifyShell(readsStdin:false)` because `$__in` was already captured.

**OpenCode** (`OpenCodePluginContent` → `~/.config/opencode/plugins/supacode-presence.js`, OWN JS file). Not a settings merge. The JS plugin runs the same `compositeCommand` via `sh -c`. Hook mapping (events, no notify): plugin load → `[sessionStart]`; `dispose` → `[sessionEnd, idle]`; `tool.execute.before` → `[busy]`; `tool.execute.after` → `[idle]`; `permission.ask` → `[awaitingInput]`; event `session.idle` → `[idle]`; event `permission.replied` → `[busy]`. Each command is embedded as a JSON-encoded JS string literal. `ownershipMarker` is embedded via the composite command's trailing sentinel. `pluginFileName = "supacode-presence.js"`.

**Pi** (`PiExtensionContent` → `~/.pi/agent/extensions/supacode/index.ts`, OWN TS file). Does NOT use `compositeCommand`; it re-implements the OSC emit in TypeScript/Node (writes to `/dev/tty`). `extensionDirectoryName = "supacode"`, `ownershipMarker = "/* supacode-managed-extension */"` (first line). Hook mapping: extension load → `session_start`; `agent_start` → `busy`; `agent_end` → `idle` + notify (body = last assistant text); `session_shutdown` → `session_end` then `idle`. `localPidSuffix()` appends `;pid=${process.pid}` only when `SUPACODE_SOCKET_PATH` set. `notifyField` does `JSON.stringify(value).slice(1,-1)`, byte-caps to budget, base64. Constants reference `AgentPresenceOSC.notifyTitleByteBudget`/`notifyBodyByteBudget`.

### 2.10 `ComponentInstallState` / `AgentIntegrationState`

Both `enum { notInstalled, installed, outdated }`. `outdated` = "some present, set differs / stale" (user must re-install to upgrade). Rust: a single `#[derive] enum InstallState { NotInstalled, Installed, Outdated }` reused for both. JSON: only used in Tauri command responses, `serde(rename_all="camelCase")` to match a JS UI.

### 2.11 `AgentIntegration` / `AgentIntegration.Component`

`AgentIntegration { agent: SkillAgent, components: [Component] }`. `Component { kind: Kind, state: () -> ComponentInstallState, install: async throws, uninstall: throws }`. `Kind: { unifiedHooks, cliSkill }` (`String` rawValue = case name). Every agent's integration = `[unifiedHooks, cliSkill]` (see Factory). Rust: model `Component` as a trait object or an enum of installers; see §5.

### 2.12 `AgentIntegrationClient` (the DI "Client" → Rust trait)

Swift TCA dependency with three closures:
- `state: (SkillAgent) async -> AgentIntegrationState`
- `install: (SkillAgent) async throws -> Void`
- `uninstall: (SkillAgent) async throws -> Void`

`liveValue` builds `AgentIntegrationFactory.make(for:).{state()/install()/uninstall()}`. `testValue` returns `.notInstalled` / no-ops. Rust: a trait `AgentIntegrationService` with a `LiveAgentIntegrationService` impl and a test/mock impl.

### 2.13 `AgentHookEvent` (legacy JSON envelope + OSC-synth value)

Swift `struct AgentHookEvent: Decodable` (`AgentHookSocketServer.swift`). Still the in-app value object the presence reducer consumes; constructed two ways: (a) memberwise from a parsed OSC `Signal`, (b) `Decodable` from the legacy JSON envelope (only used in tests now). JSON contract:

| JSON key | Field | Rust type | Default / rules |
|----------|-------|-----------|-----------------|
| `event` | `event` | `String` | required, must be non-empty (decode error otherwise) |
| `v` | `version` | `i32` | `decodeIfPresent ?? 1` |
| `agent` | `agent` | `String` | `decodeIfPresent ?? "unknown"` |
| `surface_id` | `surfaceID` | `Uuid` | required, must parse as UUID |
| `pid` | `pid` | `Option<i32>` | if present must be a positive `pid_t` (else decode error); memberwise init clamps `<=0` → `None` with a warning |
| `ts` | `timestamp` | `Option<DateTime<Utc>>` | ISO-8601; parse failure → `None` (not an error) |
| `data` | `data` | `Option<serde_json::Value>` | opaque, decoded per-handler via `decodeData<T>()` |

`EventName` enum (string rawValues): `session_start, session_end, busy, awaiting_input, idle, notification`. `eventName` is `EventName::from(event)` or `None`. `decodeData<T>()` re-encodes `data` then decodes into `T`, logging+`None` on mismatch.

### 2.14 Presence reducer types (`AgentPresenceFeature`)

- `Activity: { awaitingInput, busy, idle }` (String rawValue = case name; persisted).
- `AgentInstance { agent: SkillAgent, activity: Activity }`; `awaitingInput = activity == .awaitingInput`.
- `PresenceKey { agent: SkillAgent, surfaceID: Uuid }` (Hashable map key).
- `PresenceRecord { activity: Activity = .idle, pids: HashSet<i32> }`. Empty `pids` ⇒ pid-less OSC-over-SSH record (skipped by liveness sweep).
- `State { records: HashMap<PresenceKey, PresenceRecord>, bySurface: HashMap<Uuid, HashSet<SkillAgent>> }`.
- Persisted snapshot row `TerminalLayoutSnapshot.SurfaceAgentRecord { agent: String, pids: Vec<i32> (sorted), activity: String }` — see §3.7. (This is the durable shape written into the terminal-layout JSON; pids sorted, agents sorted for diff-stable output.)

### 2.15 Socket server types (`AgentHookSocketServer`)

- `Message: { command(deeplinkURL: Url, clientFD: i32), query(resource: String, params: HashMap<String,String>, clientFD: i32) }`.
- `SocketCommandRequest: { command(deeplink: String, params), query(resource: String, params) }` parsed from JSON object: extracts all string-valued keys except `deeplink`/`query` into `params`; `query` key wins when both present.
- `maxPayloadSize = 65536`.

---

## 3. Key behaviors / algorithms / invariants

### 3.1 OSC 3008 wire format (the core protocol)

Emit shape (single source of truth in `AgentPresenceOSC`):
```
ESC ] 3008 ; <action>=<agent> ; <metadata> ESC \
```
- `<action>` = `AgentPresenceOSC.action(for:event)` → `"end"` if event == `session_end` else `"start"`. **Descriptive only** — the app derives the event from `event=` in metadata, ignoring the action.
- `<agent>` = SkillAgent rawValue; becomes the **context id**.
- libghostty (the terminal) parses the sequence into `id` (everything up to the first `;` after `3008;`) and `metadata` (the remaining `key=value;…`). The Rust port replaces libghostty with xterm.js: an xterm.js custom OSC-handler for code `3008` must split on the first `;` into `id` and `metadata`, then forward `(id, metadata)` to the Rust backend (Tauri command/event). Equivalent of `GhosttySurfaceBridge.onContextSignal((action: u8, id, metadata))` — action byte can be dropped.

**Two disjoint metadata shapes:**
- Presence: `event=<HookEvent rawValue>[;pid=<pid>]`
- Notify: `kind=notify;title=<base64>;body=<base64>`

`parseFields(metadata) -> Option<HashMap<String,String>>`:
1. Split on `;` (drop empty pieces).
2. For each piece, find FIRST `=`; key = before, value = everything after (so base64 `=` padding and `+/` survive; values have no `;`).
3. If a key is already present AND is in `{"event","kind"}`, **return None** (reject duplicate event/kind — anti-splice). All other duplicate keys: last-write-wins.

`parse(id, metadata) -> Option<Signal>`:
1. `id` non-empty (else None).
2. `parseFields` must succeed.
3. `event` field present and a known `HookEvent` rawValue (else None).
4. `pid` = `parsePid(fields["pid"])`: must be numeric and `> 0`, else `None`. (Rejecting `0`/negative is security-critical: `kill(0,0)`/`kill(-N,0)` match the caller's process group and would pin a permanent badge.)
5. Return `Signal { agent: id, eventRawValue: event, pid }`.

`isNotifyMetadata(metadata)`: `parseFields(...)["kind"] == "notify"` (uses parsed field, not substring, so a base64 body containing `kind=notify` can't misroute).

`parseNotify(id, metadata) -> Option<NotifySignal>`: id non-empty; parseFields ok; `kind == "notify"` required; `title`/`body` decoded via `decodeNotifyValue`; `wireBodyByteCount` = UTF-8 byte length of raw `body=` value (0 if absent).

`decodeNotifyValue(base64) -> Option<String>`:
1. Standard base64 decode → bytes; `None` if not valid base64.
2. The field was emitted as JSON-escaped text (no surrounding quotes) then base64'd, and was byte-capped at emit so it may end mid-escape or mid-UTF-8. Recover by: for `i` in `0..=min(12, len)`: try to JSON-decode `"` + bytes + `"` as a JSON string; on success return it; else drop the last byte and retry. (12 = full `\uXXXX\uXXXX` surrogate-pair length.) If never decodable, return `Some("")` (treated as absent, not a parse failure). Only `None` when not base64 at all.

Rust: base64 STANDARD alphabet; JSON-string decode = `serde_json::from_str::<String>(&format!("\"{}\"", s))` on a UTF-8 lossless reconstruction — but since trailing bytes can be invalid UTF-8, operate on `Vec<u8>`: build `b"\"" + data + b"\""` and `serde_json::from_slice::<String>(...)`.

### 3.2 Composite hook command generation (`AgentHookSettingsCommand.compositeCommand`)

Generates the shell one-liner installed into each agent settings file. Precondition: at least one of `events` / `forwardStdinAsNotification`.

```
<oscGuardExpr> && { <step1>; <step2>; … } >/dev/null 2>&1 || true <ownershipMarker>
```
- `oscGuardExpr` = `[ -n "${SUPACODE_SURFACE_ID:-}" ]` — the no-op-outside-Supacode gate. Guard first so `ps` never runs outside Supacode.
- steps (joined with `; `):
  1. `ttyResolveSnippet` (always first):
     ```
     __tty=$(ps -o tty= -p "$PPID" 2>/dev/null | tr -d '[:space:]'); case "$__tty" in *[0-9]*) __tty="/dev/${__tty#/dev/}";; *) __tty="/dev/tty";; esac
     ```
     Hooks run with no controlling terminal, so resolve the parent agent's tty via `ps`. `ps` prints a bare name (`ttys039` macOS / `pts/5` Linux); prepend `/dev/`; a no-tty parent (`??`) falls back to `/dev/tty`.
  2. one `emitShell(event:agent:)` per event (presence emit).
  3. if `forwardStdinAsNotification`: one `emitNotifyShell(agent:)` (notify emit).
- `ownershipMarker = "# supacode-managed-hook"` appended verbatim (trailing shell comment) — the sentinel that marks the command as Supacode-owned.

`emitShell(event, agent)` →
```
__sp=""; [ -n "${SUPACODE_SOCKET_PATH:-}" ] && __sp=";pid=$PPID"; printf '\033]3008;<action>=<agent>;event=<rawValue>%s\033\\' "$__sp" > "$__tty"
```
The pid suffix is gated on `SUPACODE_SOCKET_PATH` (set only locally) — local hook carries `;pid=$PPID`, remote (SSH) omits it.

`emitNotifyShell(agent, readsStdin=true)` →
```
[__in=$(cat); ]  __t=$(printf '%s' "$__in" | LC_ALL=C awk -v keys="title" -v budget=160 '<awk>' | base64 | tr -d '\n'); __b=$(printf '%s' "$__in" | LC_ALL=C awk -v keys="message,last_assistant_message,assistant_response" -v budget=1000 '<awk>' | base64 | tr -d '\n'); printf '\033]3008;start=<agent>;kind=notify;title=%s;body=%s\033\\' "$__t" "$__b" > "$__tty"
```
- reads the hook's stdin JSON once, extracts a title and a body using a **portable awk** (`notifyExtractAwk`) — no `jq`/`python`, so it works over SSH.
- `notifyExtractAwk` (verbatim contract): extracts one flat-top-level JSON string value for the first matching key (precedence list `keys`, comma-separated), copying the raw escaped value up to the first unescaped `"`, byte-capped to `budget`. Run under `LC_ALL=C` so `length`/`substr` are byte-based. Best-effort: a key nested inside an inner object before the top-level one is mis-extracted (acceptable; targeted agents emit flat payloads).
- base64 + `tr -d '\n'`; emit `kind=notify;title=<b64>;body=<b64>`.

Rust: generate these strings from constants. **The exact bytes matter** — `installState` compares the installed `command` string set against the freshly-generated expected set for `.installed` vs `.outdated`. Put the generators in one module (`agent_hook_command.rs`) so emit and the per-agent payloads stay single-sourced, exactly as Swift does.

### 3.3 Command ownership detection (`AgentHookCommandOwnership`)

`isSupacodeManagedCommand(cmd: Option<&str>) -> bool`:
- `None` → false.
- contains `ownershipMarker` (`# supacode-managed-hook`) → true.
- else `isLegacyCommand`.

`isLegacyCommand(cmd) -> bool` (only when sentinel absent):
- contains `SUPACODE_CLI_PATH` AND `agent-hook` → true (legacy CLI-shim).
- contains `SUPACODE_SOCKET_PATH` AND `supacode integration event` → true (pre-OSC socket hook).
- contains `envCheck` (the verbatim 4-var guard below) → true (pre-envelope hooks).

`envCheck` (verbatim string):
```
[ -n "${SUPACODE_SOCKET_PATH:-}" ] && [ -n "${SUPACODE_WORKTREE_ID:-}" ] && [ -n "${SUPACODE_TAB_ID:-}" ] && [ -n "${SUPACODE_SURFACE_ID:-}" ]
```
Important invariant: ownership keys on the **sentinel and these legacy fingerprints**, never on the env-var name alone (`SUPACODE_SOCKET_PATH` is documented public API; matching it alone would strip user-authored hooks). Constants: `socketPathEnvVar="SUPACODE_SOCKET_PATH"`, `legacyCLIPathEnvVar="SUPACODE_CLI_PATH"`, `legacyAgentHookMarker="agent-hook"`.

### 3.4 Generic JSON hook-file IO (`JSONHookSettingsFile`)

- `load(url) -> HashMap<String,JSONValue>`: if file doesn't exist → `{}` (fresh install). Read, JSON-decode; root must be an object (else `invalidRootObject` error); other decode errors → `invalidJSON(detail)`.
- `write(object, url)`: create parent dir (recursive); encode with `prettyPrinted + sortedKeys` (deterministic key order, pretty 2-space-ish — match Swift's `JSONEncoder` formatting: 2-space indent, spaces after `:` ... see Risks §6 for exact-format concern); write **atomically** (temp + rename).
- `isFileNotFound(err)`: `NSCocoaErrorDomain` / `NSFileReadNoSuchFileError`. Rust: `io::ErrorKind::NotFound`.

`Errors` is four closures producing typed errors: `invalidEventHooks(String)`, `invalidHooksObject()`, `invalidJSON(String)`, `invalidRootObject()`. In Rust collapse to one error enum with those variants; per-agent installers customize only the user-facing messages.

### 3.5 Grouped-format installer (`AgentHookSettingsFileInstaller`, used by Claude+Codex)

On-disk shape: root object with `"hooks"` → `{ event: [ group ] }`, group = `{ matcher?, hooks: [ { type, command, timeout } ] }`.

`installState(settingsURL, expected: HashMap<event,[group]>) -> ComponentInstallState`:
1. load settings object (file-not-found inside load → handled; other read errors → log warn, return `.notInstalled`).
2. `expected` command set = all `command` strings under `expected` groups. Empty → `.notInstalled`.
3. `actual` = all `command` strings under installed `hooks` whose command `isSupacodeManagedCommand` (filters user hooks out).
4. `actual` empty → `.notInstalled`; `actual == expected` → `.installed`; else `.outdated`. (Set equality on the command strings.)

`install(settingsURL, expected)` = **prune + append in one read-modify-write**:
1. load object.
2. if `hooks` present but not an object → throw `invalidHooksObject` (refuse to clobber non-object user data).
3. `pruned` = `pruneAllSupacodeCommands(existing hooks)`.
4. for each `(event, groups)` in expected (canonical): `pruned[event] = (pruned[event] ?? []) + groups`.
5. set `object["hooks"] = pruned`; write.

`uninstall(settingsURL, expected)`:
1. evaluate `expected` once (parity with install's error path; value unused).
2. load; same non-object guard.
3. `object["hooks"] = pruneAllSupacodeCommands(existing)`; write.

`pruneAllSupacodeCommands(hooks)`: build a NEW dict; for each `(event, value)`: value must be array (else `invalidEventHooks(event)`); for each group, `stripAllSupacodeCommands`; keep group only if its surviving `hooks` array is non-empty; keep event only if it has surviving groups.

`stripAllSupacodeCommands(group)`: keep non-object/no-hooks groups untouched; filter the group's `hooks` array to drop hooks whose `command` is Supacode-managed; if the array becomes empty, drop the whole group (`None`); else keep with filtered hooks.

Invariant: user-authored hooks (no sentinel) always survive; install never leaves a half-pruned file (single write).

### 3.6 Flat-format installer (`KiroHookSettingsFileInstaller`)

Same algorithm as §3.5 but Kiro's per-event value is a flat array of `{ command, timeout_ms }` entries (no group/matcher wrapper). `installState`/`install`/`uninstall`/`pruneAllSupacodeEntries` mirror the grouped version, filtering entries by `isSupacodeManagedCommand(entry.command)`.

### 3.7 Per-agent installer specifics

- **ClaudeSettingsInstaller** — `~/.claude/settings.json`. `installState`/`installAllHooks`/`uninstallAllHooks` delegate to the grouped file installer with `ClaudeHookSettings.hooksByEvent()`. Invalid-config → `.notInstalled` (debug assert).
- **CodexSettingsInstaller** — `~/.codex/hooks.json` (note: NOT `config.json`). `installState` = AND of (hooks-file state) and (config.toml `[features].hooks` flag state):
  - `FeaturesConfigState`: `absent` (neither flag), `upToDate` (only new `hooks=true`), `legacy` (`codex_hooks=true` present).
  - aggregate: `(installed, upToDate) → installed`; `(notInstalled, absent) → notInstalled`; else `outdated`.
  - `installAllHooks` (async): first `enableHooksFeature()` (run `codex features enable hooks` in login shell; on nonzero throw `enableHooksFailed`; status 127 → `codexUnavailable`), then `stripLegacyCodexHooksFlag()`, then install the hooks file.
  - `uninstallAllHooks`: uninstall hooks file, then `disableHooksFeatureFlag()` (strip `hooks=true` from `[features]`) so a rollback doesn't strand the flag and pin `.outdated` forever.
  - TOML walking (`featuresFlags`, `tomlSectionName`, `rewriteFeaturesSection`): line-based; track whether inside `[features]`; regexes `^\s*codex_hooks\s*=\s*true\b` and `^\s*hooks\s*=\s*true\b`. Section headers: strip trailing `# comment`, must be `[...]`, trim inner. `rewriteFeaturesSection` reads file, transforms only `[features]` lines, writes atomically only if changed; missing file = no-op; read/write failures logged (NOT silent — else user loops on "Update").
- **KiroSettingsInstaller** — `~/.kiro/agents/kiro_default.json` (flat). `installAllHooks` first `ensureDefaultAgentConfig()`: if the file doesn't exist, run `kiro-cli --version` (login shell, 5s watchdog that `terminate()`s a hung child, drain stdout+stderr concurrently), require version major component == `2` (`supportedVersionPrefix = "2."`, `isSupportedVersion`/`extractVersion`), then write the known default config (overrides Kiro's built-in agent entirely):
  ```json
  { "name":"kiro_default", "tools":["*"],
    "resources":["file://AGENTS.md","file://README.md","skill://~/.kiro/skills/**/SKILL.md","skill://~/.kiro/steering/**/*.md"],
    "useLegacyMcpJson":true, "hooks":{} }
  ```
  status 127 → `kiroUnavailable`; nonzero/unparseable/unsupported → `unsupportedKiroVersion`.
- **CopilotHooksInstaller** — `~/.copilot/hooks/supacode.json` (own file). `installState`: byte-for-byte vs `CopilotHookSettings.source()` → `.installed`; else contains ownershipMarker → `.outdated`; else `.notInstalled`. `install`: if file exists and lacks marker → throw `fileNotManaged`; else write source. `uninstall`: only remove if marker present (else `fileNotManaged`).
- **OpenCodePluginInstaller** — `~/.config/opencode/plugins/supacode-presence.js` (own file). Same own-file ownership model: `.installed` only on byte-for-byte match to `OpenCodePluginContent.source()`; marker present + differs → `.outdated`; no marker → `.notInstalled`. `uninstall` only removes a marker-bearing file.
- **PiSettingsInstaller** — `~/.pi/agent/extensions/supacode/index.ts` (own file). `installState`: file missing → `.notInstalled`; read error → log warn + `.notInstalled`; lacks marker → `.notInstalled`; byte-for-byte match → `.installed`; else `.outdated`. `install`: if existing file lacks marker → throw `extensionNotManaged`; create dir; write `PiExtensionContent.indexTs`. `uninstall`: remove the whole `supacode` extension dir, but only when index has the marker (else `extensionNotManaged`); a stale empty dir is removed.
- **CLISkillInstaller** — writes `<home>/<configDirectoryName>/skills/supacode-cli/SKILL.md` per agent (`skillName = "supacode-cli"`). `installState(agent)` = file-exists check only (`.installed`/`.notInstalled`, never `.outdated`). `install(agent)`: mkdir, write the agent-specific `SKILL.md` content; **Codex also gets an `AGENTS.md`** alongside. `uninstall(agent)`: remove the skill dir if present. Per-agent content comes from `CLISkillContent` (claudeSkill / codexSkillMd / copilotSkillMd / kiroSkillMd / piSkillMd / opencodeSkillMd).

### 3.8 Integration composition (`AgentIntegration` + `AgentIntegrationFactory`)

`make(for: agent)` builds `AgentIntegration(agent, components: [unifiedHooks, cliSkill])`:
- `unifiedHooks` component wraps the agent's settings installer (`installState`/`install`/`uninstall`). Codex+Kiro have async install.
- `cliSkill` component wraps `CLISkillInstaller` for that agent.

`AgentIntegration.state()`: all `.installed` → `.installed`; all `.notInstalled` → `.notInstalled`; else `.outdated`.

`install()`: run components front-to-back; on any failure, **roll back** the already-succeeded components in reverse (best-effort `uninstall`), then rethrow.

`uninstall()`: run reverse order; collect errors, don't stop on first; rethrow the first collected error after the sweep.

### 3.9 Presence state machine (`AgentPresenceFeature`)

State = `records: HashMap<PresenceKey, PresenceRecord>` + `bySurface: HashMap<Uuid, HashSet<SkillAgent>>`. All events arrive as `AgentHookEvent` (from OSC). `apply(event) -> changed: HashSet<Uuid>` (the surface IDs whose row-visible state changed; drives a `surfacesChanged` delegate):

- Resolve `agent = SkillAgent::from(event.agent)`; unknown agent → no change. `key = (agent, surfaceID)`.
- `session_start`:
  - with pid: insert pid into record (create if absent); rebuild presence; changed iff pid newly inserted.
  - pid-less (SSH seed): only create if no record exists (don't clobber a pid-bearing record); rebuild; changed.
- `session_end`:
  - with pid: remove pid; if record's pids now empty, delete record; rebuild; changed iff a pid was removed.
  - pid-less: only tear down a record whose pids are empty (never one with tracked local pids); delete; rebuild; changed.
- `busy` / `awaiting_input` / `idle` → `applyActivity`:
  - if a record exists: change activity if different (idempotent); changed iff it differed.
  - if no record: auto-seed ONLY when `event.pid == None` (OSC/SSH path) AND activity != `idle` (an idle after the session_end+idle shutdown composite must not re-create a record). Seed `PresenceRecord { activity, pids: {} }`; rebuild; changed.
- `notification` / unknown → no change.

`rebuildPresence(surfaceID)`: recompute `bySurface[surfaceID]` = set of agents with a record on that surface; remove key if empty.

**Liveness sweep** (`start`/`stop` actions, `CancelID::livenessSweep`): every `livenessSweepInterval = 2s`, snapshot records with non-empty pids; off-thread compute alive subset via `pid > 0 && kill(pid, 0) == 0`; apply delta (subtract only proven-dead pids; preserve pids added during the off-thread hop); records emptied of pids are removed. Pid-less records are skipped (never reaped by the sweep; cleared by explicit `session_end` or surface close).

`surfaceClosed(id)` / `surfacesClosed(ids)`: drop those surfaces from `bySurface` and all records with those surface IDs.

**Restore at launch** (`restoreFromSnapshot` → `restoreFromSnapshotChecked`): `stageRestore(fromLayouts:)` builds staged records from the persisted terminal-layout snapshot's `SurfaceAgentRecord`s (only pid-bearing, positive pids; pid-less OSC records are dropped — they re-seed on the next OSC event). The off-thread pass keeps only still-alive pids; `applyRestore` inserts those records unless a live hook event already raced ahead (existing key wins).

`agentsBySurface()` produces the persisted `SurfaceAgentRecord` map: pids sorted, agents sorted (diff-stable JSON). View helpers: `agents(across:badgesEnabled:)` returns `AgentInstance`s sorted awaiting-input-first then by agent rawValue; `hasActivity(in:)` true if any surface has a `.busy` record (drives sidebar shimmer; awaiting-input excluded).

### 3.10 OSC ingest path (terminal → presence), where it routes

`WorktreeTerminalState.handleContextSignal(surfaceID, id, metadata)`:
1. `isNotifyMetadata(metadata)` → `handleNotifySignal` else `handlePresenceSignal` (route by intent, so a malformed notify logs as a notify drop).
2. Presence: `presenceEvent(id, metadata, surfaceID, surfaceExists)` — requires the surface to currently exist (`unknownSurface` drop otherwise; the wire NEVER carries a surface id, attribution is by the RECEIVING surface so a payload can't spoof another worktree); parse; on success synthesize `AgentHookEvent(agent, event, surfaceID, pid)` and forward to the presence feature.
3. Notify: `notification(id, metadata, surfaceExists)` — parse; sanitize title (fallback to agent name, max 200 scalars) and body (max 1000 scalars) via `sanitizeNotificationText` (newline/tab/CR → space; other C0 + DEL dropped; trim); drop if both empty; gated AFTER parse by `richAgentNotificationsEnabled` setting; logs when a body was present on the wire but decoded empty (truncation/forged).

In the Rust port the libghostty `onContextSignal` is replaced by an xterm.js OSC-3008 handler that posts `(id, metadata)` to a Tauri command; the Rust backend runs steps 2–3 and emits a Tauri event to update the Leptos presence store.

---

## 4. External interactions (exact paths, processes, sockets, env)

### 4.1 Files written/read (all under `$HOME`)

| Agent | File | Format / op |
|-------|------|-------------|
| Claude | `~/.claude/settings.json` | JSON merge (prune+append `hooks`) |
| Codex | `~/.codex/hooks.json` | JSON merge (prune+append `hooks`) |
| Codex | `~/.codex/config.toml` | line-rewrite `[features] hooks=true` / strip `codex_hooks=true` |
| Kiro | `~/.kiro/agents/kiro_default.json` | JSON merge (flat hooks); created with default config if missing |
| Copilot | `~/.copilot/hooks/supacode.json` | own file, full overwrite |
| OpenCode | `~/.config/opencode/plugins/supacode-presence.js` | own file, full overwrite |
| Pi | `~/.pi/agent/extensions/supacode/index.ts` | own file; uninstall removes the `supacode` dir |
| CLI skill (all) | `~/<configDirectoryName>/skills/supacode-cli/SKILL.md` | own file; Codex also `AGENTS.md` |

All settings writes are pretty-printed (`prettyPrinted + sortedKeys`; Copilot also `withoutEscapingSlashes`) and atomic. `installState` reads these to decide installed/outdated/not-installed.

### 4.2 Processes spawned (login shell `-l -c`)

- Codex: `codex features enable hooks` (status 127 ⇒ codex unavailable).
- Kiro: `kiro-cli --version` (5s watchdog terminate; version must be `2.x`).
- Login shell resolved by `CodexSettingsInstaller.loginShellURL()`: `getpwuid(getuid()).pw_shell` → `$SHELL` → `/bin/zsh`. Rust: read `/etc/passwd` via `users`/`nix` or `$SHELL`, default `/bin/bash` on Linux (see Risks).
- CLI symlink (`CLIInstaller`, macOS-only as written): symlinks bundled `bin/supacode` to `/usr/local/bin/supacode` via `NSAppleScript … with administrator privileges`. **Must be redesigned on Linux** (pkexec / polkit, or a user-local `~/.local/bin` symlink with no privilege escalation). Marker constants: install path `/usr/local/bin/supacode`.

### 4.3 Unix-domain socket server (`AgentHookSocketServer`)

- Directory `/tmp/supacode-<uid>` created mode `0o700`; socket path `/tmp/supacode-<uid>/pid-<pid>`. The path is exported to surfaces as `SUPACODE_SOCKET_PATH`.
- On startup: `pruneStaleSocketFiles` — list dir, for each `pid-<N>` file, if `kill(N,0) != 0` (process gone) `unlink` it.
- `socket(AF_UNIX, SOCK_STREAM, 0)`; bind to path (path must fit `sockaddr_un.sun_path`); `listen(backlog=8)`.
- Accept loop: `poll(POLLIN, 200ms)`; on a connection, `accept`, set `SO_RCVTIMEO = 5s`, read up to `maxPayloadSize = 65536` bytes (drop if exceeded), parse.
- Protocol (JSON object only, must start with `{`):
  - **command**: `{"deeplink":"supacode://…", …extra string params}` → validate URL scheme == `supacode`; dispatch `onCommand(url, clientFD)`.
  - **query**: `{"query":"<resource>", …extra string params}` (query wins if both keys present) → dispatch `onQuery(resource, params, clientFD)`.
  - extra params = all string-valued top-level keys except `deeplink`/`query`.
- Responses (written then FD closed):
  - command: `{"ok":true}` or `{"ok":false,"error":"…"}`.
  - query: `{"ok":true,"data":[ {..str:str..}, … ]}`.
  - malformed-but-JSON (`{`…): reply `{"ok":false,"error":"Malformed request."}`; non-JSON: just close.
  - handler not ready: `{"ok":false,"error":"Not ready."}`.
- `shutdown`/`deinit`: cancel listen task, `unlink` socket path.

> Presence/notify do NOT travel over this socket anymore; it is purely the CLI control plane (deeplinks + queries). Keep them separate in the port.

### 4.4 Environment variables (set on every Supacode surface)

Set in `WorktreeTerminalState.surfaceEnvironment`:
- `SUPACODE_REPO_ID` — percent-encoded repo root path.
- `SUPACODE_WORKTREE_ID` — percent-encoded worktree id.
- `SUPACODE_TAB_ID` — tab UUID.
- `SUPACODE_SURFACE_ID` — surface UUID (the presence/notify emit gate).
- `SUPACODE_SOCKET_PATH` — present only locally (gates the pid suffix; its presence = "this hook runs on the app's host"). Over SSH (via `ZmxClient`) only `SUPACODE_SURFACE_ID` is exported, so emits carry no pid.

Percent-encoding set: `CharacterSet.urlPathAllowed` minus `/`.

---

## 5. Recommended Rust mapping

Crate/module layout (library crate, e.g. `supacode-agents`, exposed to the Tauri app):

```
supacode-agents/
  src/
    skill_agent.rs          // SkillAgent enum + metadata
    osc.rs                  // AgentPresenceOSC: parse/parseNotify/parseFields/decodeNotifyValue + emit-string generators
    hook_event.rs           // HookEvent enum
    hook_command.rs         // AgentHookSettingsCommand (composite/emit/notify/awk/ttyResolve) + ownership constants
    ownership.rs            // AgentHookCommandOwnership::is_supacode_managed / is_legacy
    json_hook_file.rs       // JSONHookSettingsFile load/write (serde_json::Value)
    installer_grouped.rs    // AgentHookSettingsFileInstaller (Claude/Codex)
    installer_flat.rs       // KiroHookSettingsFileInstaller
    agents/
      claude.rs codex.rs kiro.rs copilot.rs opencode.rs pi.rs   // hook maps + per-agent installer
    cli_skill.rs            // CLISkillInstaller + CLISkillContent
    integration.rs          // AgentIntegration, Component, AgentIntegrationFactory
    service.rs              // trait AgentIntegrationService + LiveAgentIntegrationService (DI)
  // app side (tauri crate):
    socket_server.rs        // AgentHookSocketServer (tokio UnixListener)
    presence.rs             // AgentPresence state machine (was AgentPresenceFeature)
```

Suggested names:
- `trait AgentIntegrationService { async fn state(agent) -> InstallState; async fn install(agent) -> Result<()>; async fn uninstall(agent) -> Result<()>; }` + `LiveAgentIntegrationService` (live) and a mock for tests (mirrors `AgentIntegrationClient` live/test).
- `struct AgentIntegration { agent, components: Vec<Box<dyn IntegrationComponent>> }`; `trait IntegrationComponent { fn state(&self)->InstallState; async fn install(&self)->Result<()>; fn uninstall(&self)->Result<()>; }`. Implement `install` rollback + `uninstall` first-error-after-sweep exactly as §3.8.
- `AgentPresenceOSC::{parse, parse_notify, parse_fields, decode_notify_value, is_notify_metadata, emit_shell, emit_notify_shell, composite_command, tty_resolve_snippet, notify_extract_awk}`.
- Presence: hold `AgentPresenceState` behind a `Mutex`/`RwLock` in Tauri state; the liveness sweep is a `tokio::spawn` ticking every 2s calling `kill(pid,0)` via `nix::sys::signal::kill(Pid, None)` (`Ok` ⇒ alive). Emit a Tauri event `agent_presence_changed { surfaces: [Uuid] }` to update the Leptos store; the UI computes badge instances/sorting client-side.

Crates: `serde` + `serde_json` (JSON files, `Value` for the hook tree, plus exact-format concern below); `toml_edit` for the Codex `config.toml` line-preserving rewrite (or replicate the line walker to match Swift exactly); `base64` (STANDARD); `nix` (`kill`, `getuid`, `getpwuid`, `UnixListener` via `tokio::net`); `tokio` (socket server, async installers, sweep); `uuid`; `chrono` (ISO-8601 `ts`); `percent-encoding`; `which`/`std::process::Command` for `codex`/`kiro-cli` login-shell probes; `regex` for the TOML flag regexes; `tracing` for the `SupaLogger` warnings.

---

## 6. Risks / Linux-vs-macOS differences / redesign

1. **Terminal replacement (libghostty → xterm.js):** OSC 3008 is a custom code. xterm.js needs a registered OSC handler for `3008` (and must NOT swallow it elsewhere). It must split id/metadata exactly like libghostty (id = up to first `;`, metadata = rest) and forward raw bytes to Rust. Verify xterm.js delivers the full OSC payload up to its own buffer limit; the emit side caps notify metadata at ~2048 bytes assuming libghostty's buffer — confirm xterm.js's `StringSync`/OSC length limits and keep the same byte budgets (`notifyTitleByteBudget=160`, `notifyBodyByteBudget=1000`).

2. **Exact JSON byte-for-byte output:** `installState` for Copilot/OpenCode/Pi compares the on-disk file byte-for-byte to the freshly generated source, and the grouped/flat installers compare command-string SETS (more forgiving). Swift's `JSONEncoder` with `[.prettyPrinted, .sortedKeys]` uses 2-space indentation and escapes `/` (Copilot uses `.withoutEscapingSlashes`). `serde_json::to_string_pretty` differs (it does not escape `/`, uses 2-space indent, and key order needs `BTreeMap`/`preserve_order` off + sorting). For the **own-file** agents (Copilot/OpenCode/Pi) the format must match what the SAME app writes (self-consistent), so this is only a cross-version concern, not cross-app — but to keep a Swift-written file recognized after migrating to Rust, you may need to re-install once. Document that switching toolchains re-generates these files (acceptable: `.outdated` → user clicks Update). For the **merge** agents (Claude/Codex/Kiro) only the `command` strings are compared, so formatting drift is safe; but you still must reproduce the composite/emit shell strings **byte-for-byte** (every space, `printf` escape, `# supacode-managed-hook` sentinel) or every install will read as `.outdated`.

3. **`ps -o tty=` output differs (already handled):** macOS `ttys039`, Linux `pts/5`; the `ttyResolveSnippet` `case` adds `/dev/` and the `*[0-9]*` test works for `pts/5`. Keep verbatim. Hooks run under `sh`, so the snippet must stay POSIX-sh-compatible (it is).

4. **Login shell default:** Swift defaults to `/bin/zsh`. On Linux the right default is `/bin/bash` (or read `pw_shell`/`$SHELL`). Don't hardcode zsh.

5. **CLI install (`CLIInstaller`) is macOS-only** (`NSAppleScript … administrator privileges`, `/usr/local/bin`, app-bundle `Bundle.main.resourceURL/bin/supacode`, symlink-destination check). Full redesign for Linux: prefer a user-local symlink in `~/.local/bin` (no escalation) or `pkexec`/polkit for a system path; Tauri has no app bundle resource dir in the same form — ship the CLI next to the binary or in a known data dir. Treat `isInstalled` as "symlink → our binary".

6. **Socket path length:** `/tmp/supacode-<uid>/pid-<pid>` must fit `sun_path` (~108 bytes on Linux) — fine. `tokio::net::UnixListener` handles bind/listen; replicate the `0o700` dir, stale-prune (`kill(pid,0)`), `poll`/accept-timeout (`SO_RCVTIMEO` → use `tokio` read timeouts), `maxPayloadSize`, and the exact JSON response shapes. On Linux you can rely on `SO_PEERCRED` for extra auth if desired (Swift doesn't).

7. **`kill(pid, 0)` semantics identical on Linux** (EPERM still means alive). Keep the `pid > 0` guard everywhere — `kill(0,…)`/`kill(-N,…)` hit process groups and would pin permanent badges. The OSC parser, the JSON decoder, and the sweep all enforce positivity; reproduce all three.

8. **Codex `config.toml` rewrite:** Swift does a hand-rolled line walker (preserves comments/formatting, only touches `[features]`). `toml_edit` is cleaner but changes formatting; if you want to minimize diffs to a user's file, port the line walker. The two regexes and `tomlSectionName` (strip trailing `#` comment, require `[...]`, trim inner) are the contract.

9. **Async install ordering & rollback:** Codex/Kiro installs are async (spawn a process first). The integration's front-to-back install with reverse rollback and the uninstall reverse-order-first-error-rethrow must be preserved (Codex's feature-flag enable is part of the rollback unwind — disable-flag on uninstall).

10. **Notify decode loop is security-sensitive:** the `decodeNotifyValue` shed-loop (≤12 trailing bytes), the anti-splice duplicate-`event`/`kind` rejection, the control-char sanitizer (max scalar caps, C0/DEL stripping), and the "route by intent not parse success" all defend against terminal-injectable signals (anything that can write to the PTY can emit one). Port all of them; do not "simplify".

11. **`AgentHookEvent` legacy JSON envelope** is now only used in tests + as the in-app value carrier; you still need the value struct (agent/event/surfaceID/pid/ts/data + EventName incl. `notification`) but the socket no longer decodes it — don't wire the socket to presence.
