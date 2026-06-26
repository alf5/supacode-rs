# Porting Spec 05 — Shell Client (process & SSH execution)

Source (Swift): `SupacodeSettingsShared/Clients/Shell/` and `SupacodeSettingsShared/Support/SSHCommand.swift`, plus the persisted model `SupacodeSettingsShared/Models/RemoteHost.swift`.

Target (Rust): a `ShellClient` trait with a live `tokio::process` implementation, an SSH-wrapping decorator, and a pure `ssh` command-builder module.

---

## 1. Purpose & responsibilities

The Shell client is Supacode's **run-to-completion + streaming process-execution abstraction**. Everything that shells out to an external program — git/worktree commands, remote-repo probes, blocking script runners, the `zmx` session helper — goes through a `ShellClient` rather than spawning `Process` directly, which makes the whole stack testable (a fake client) and transport-swappable. Its second job is the **SSH transport**: a single decorator (`ShellClient.ssh(host:)`) rewrites every local `(executable, args, cwd)` call into an `ssh <host> '<login-shell-wrapped remote command>'` invocation, so the same higher-level code (GitClient, etc.) runs unchanged against a remote host. It is **not** the interactive terminal — that is the PTY/libghostty surface path; this client is for discrete commands whose stdout/stderr/exit-code you collect or stream line-by-line.

Key invariant: this is a *command runner*, not a TTY. In the Rust port it maps to `tokio::process::Command` (run + line-streamed), **not** to the `portable-pty` + xterm.js path used for terminal surfaces.

---

## 2. Data types

All of these are small value types. Only `RemoteHost` is persisted (Codable); the rest are in-process / protocol types crossing the Tauri boundary as event/command payloads.

### 2.1 `ShellOutput` (`ShellOutput.swift`)
Run-to-completion result.

| Swift field | Type | Rust type |
|---|---|---|
| `stdout` | `String` | `String` |
| `stderr` | `String` | `String` |
| `exitCode` | `Int32` | `i32` |

- `Equatable, Sendable`. Not Codable in Swift, but in the Rust port make it `#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]` since it must cross the Tauri command/event boundary to the Leptos UI. Suggested JSON keys: `stdout`, `stderr`, `exitCode` (camelCase to match Swift naming) — pick a convention in `serde(rename_all = "camelCase")` and keep it consistent across all UI-facing payloads in the workspace.
- Note: `stdout`/`stderr` here are **already line-normalized** (see §3.5): lines joined with `\n`, then whitespace+newlines trimmed from both ends.

### 2.2 `ShellStreamSource` (`ShellStreamEvent.swift`)
Which pipe a streamed line came from.

- Swift `enum { case stdout; case stderr }`, `Equatable, Sendable`.
- Rust: `enum ShellStreamSource { Stdout, Stderr }`. For JSON, lower-case tags: `#[serde(rename_all = "lowercase")]` → `"stdout"` / `"stderr"`.

### 2.3 `ShellStreamLine` (`ShellStreamEvent.swift`)
One streamed line.

| field | Type | Rust type |
|---|---|---|
| `source` | `ShellStreamSource` | `ShellStreamSource` |
| `text` | `String` | `String` |

`Equatable, Sendable`. The `text` is a single line **with the trailing newline already stripped** (and a trailing `\r` of a CRLF dropped — see §3.6).

### 2.4 `ShellStreamEvent` (`ShellStreamEvent.swift`)
The streamed event union.

- Swift: `enum { case line(ShellStreamLine); case finished(ShellOutput) }`, `Equatable, Sendable`.
- Rust: `enum ShellStreamEvent { Line(ShellStreamLine), Finished(ShellOutput) }`.
- Serde tagging suggestion (for Tauri events): adjacently or internally tagged, e.g. `#[serde(tag = "type", content = "data", rename_all = "lowercase")]` → `{"type":"line","data":{...}}` / `{"type":"finished","data":{...}}`. Choose one and document it as the event-payload contract for xterm.js-adjacent consumers.
- Behavior contract: on success the stream emits zero-or-more `Line` events, then exactly one `Finished`, then ends. On a non-zero exit the stream emits the `Line` events then **ends with an error** (`ShellClientError`) and emits **no** `Finished`. (See §3.4.)

### 2.5 `ShellClientError` (`ShellClientError.swift`)
The failure type. `LocalizedError, Equatable, Sendable`.

| field | Type | Rust type |
|---|---|---|
| `command` | `String` | `String` |
| `stdout` | `String` | `String` |
| `stderr` | `String` | `String` |
| `exitCode` | `Int32` | `i32` |

- `command` is the human-readable command line: `([executable.path] + arguments).joined(" ")` (space-joined; **not** shell-quoted — display only).
- `errorDescription` builds a multi-line message: starts with `"Command failed: <command>"`, then appends `"stdout:\n<stdout>"` only if stdout non-empty, then `"stderr:\n<stderr>"` only if stderr non-empty, joined by `\n`. Reproduce this in a Rust `Display`/`thiserror` impl verbatim for parity in surfaced error text.
- Rust: `#[derive(Debug, Clone, PartialEq, thiserror::Error)]` with a custom `Display` matching the above. This is also the error returned by the run/stream APIs, so the trait's error type should be (or wrap) this. Consider an outer enum `ShellError { Spawn(io::Error), Failed(ShellClientError), MissingFinished{command} }` to also carry spawn/IO failures (Swift surfaces those as the raw thrown error).

### 2.6 `ShellClient` (`ShellClient.swift`) — the abstraction
In Swift this is a **struct of four closures** (the swift-dependencies "Client" pattern), not a protocol:

```
run:                 (URL, [String], URL?) async throws -> ShellOutput
runLoginImpl:        (URL, [String], URL?, Bool) async throws -> ShellOutput
runStream:           (URL, [String], URL?) -> AsyncThrowingStream<ShellStreamEvent, Error>
runLoginStreamImpl:  (URL, [String], URL?, Bool) -> AsyncThrowingStream<ShellStreamEvent, Error>
```

Parameters in order: `executableURL`, `arguments`, `currentDirectoryURL` (optional cwd), and for the login variants a `Bool log` flag.

Public ergonomic wrappers:
- `runLogin(_:_:_:log:)` (default `log = true`) → calls `runLoginImpl`.
- `runLoginStream(_:_:_:log:)` (default `log = true`) → calls `runLoginStreamImpl`.

Convenience defaulting in `init`: if `runStream`/`runLoginStreamImpl` are not provided, they are synthesized from `run`/`runLoginImpl` by spawning a task, awaiting the run-to-completion result, yielding a single `.finished(output)` and finishing (or finishing-throwing on error). i.e. **streaming defaults to "no incremental lines, just one final event"** when only the blocking closure is supplied. The live client provides real streaming closures, so this default only matters for fakes.

**Static instances** (`DependencyKey` conformance):
- `live` / `liveValue`: real implementation (§3).
- `testValue`: every entry returns/yields `ShellOutput(stdout: "", stderr: "", exitCode: 0)` (stream variants yield one `.finished` of that and finish). Use for unit tests.

→ Rust mapping: a **trait** (object-safe), plus a `LiveShellClient` struct. See §5.

### 2.7 `SSHCommand` (`Support/SSHCommand.swift`) — pure command builder
A stateless namespace (`enum SSHCommand`) of pure functions/consts. **No I/O.** Two output shapes:
- `invocation(...)` → `(executableURL: /usr/bin/ssh, arguments: [String])` for `Process`/`ShellClient` (remote command passed as a *single* argv element → one quoting level, done remote-side).
- `commandLine(...)` → a single `String` for a parent `/bin/sh -c` (Ghostty surface command) → the remote command is additionally shell-quoted for the *local* shell (two quoting levels).

Constants & functions (exhaustive — see §3.7 for exact construction):
- `sshExecutablePath = "/usr/bin/ssh"`
- `defaultControlPath = "~/.ssh/supacode-%C"` (ssh expands `~` and `%C` itself; `%C` = ssh's hash of local/remote/port/user, short enough to stay under the `sun_path` socket-name limit).
- `controlOptions(controlPath = defaultControlPath) -> [String]`
- `backgroundProbeOptions: [String]` (const)
- `shellQuote(String) -> String`
- `remoteCommand(executable, arguments, workingDirectory) -> String`
- `loginShellWrapped(String) -> String`
- `loginShellWrapped(String, positionalArguments, environment = [:]) -> String`
- `environmentPrefix(...)` (private)
- `invocation(host, executable, arguments, workingDirectory, allocateTTY = false, controlPath = default, extraOptions = []) -> (URL, [String])`
- `commandLine(host, remoteCommand, allocateTTY = true, controlPath = default) -> String`
- `commandLine(host, remoteScript, positionalArguments, environment = [:], allocateTTY = true, controlPath = default) -> String`

### 2.8 `RemoteHost` (`Models/RemoteHost.swift`) — **persisted**
Describes an SSH destination a worktree can live on. A `nil` RemoteHost everywhere means "local" (the plain Process path). `Codable, Hashable, Sendable`.

| field | Swift type | Rust type | Default | JSON key | Notes |
|---|---|---|---|---|---|
| `alias` | `String` | `String` | — (required) | `alias` | whatever `ssh` accepts: a `~/.ssh/config` alias or bare hostname/IP |
| `username` | `String?` | `Option<String>` | `nil` | `username` | optional override; **absent in JSON when nil** |
| `port` | `Int?` | `Option<i32>` | `nil` | `port` | optional override; **absent in JSON when nil** |

**Persisted-shape contract (file/protocol compatibility):** Swift's synthesized `Codable` encodes optionals with `encodeIfPresent`, so `nil` `username`/`port` are **omitted** keys, not `null`. To match exactly, the Rust struct must use `#[serde(skip_serializing_if = "Option::is_none", default)]` on `username` and `port`. A bare host serializes as `{"alias":"devbox"}`. Decoding must accept missing keys as `None`.

Derived (computed, not stored) accessors — port these as methods:
- `sshDestination -> String`: `"<username>@<alias>"` when `username` is non-nil **and non-empty**, else bare `alias`. Host stays **bare even for IPv6** (ssh CLI wants `user@::1`, not bracketed).
- `bracketedDestination` (private) `-> String`: like `sshDestination` but the host is wrapped in `[...]` when `alias.contains(":")` (IPv6 literal), so a following `:port` is unambiguous.
- `displayAuthority -> String`: `bracketedDestination` plus `":<port>"` **only when port is set and != 22**. Human-facing.
- `authority -> String`: `bracketedDestination` plus `":<port>"` whenever `port` is set (**always** includes port, even 22). Used to brand remote ids / settings keys; "always shell/url safe". Two hosts differing only by port get distinct ids.
- `sshOptionArguments -> [String]`: `["-p", "<port>"]` when port set, else `[]`. Shell-safe tokens.
- `init?(authority:)`: inverse parser of `authority`/`displayAuthority` — parse `[user@]host[:port]`:
  1. Trim whitespace; empty → `nil`.
  2. Split user by **last** `@` (`user` may be empty → treated as no user).
  3. If `hostPort` starts with `[`, host = substring inside the first `]`; an optional `:port` follows the `]`.
  4. Else if there's a `:` (use **last** `:`) and the tail parses as `Int`, split host/port there.
  5. Else whole thing is host, no port.
  6. Empty host → `nil`. Empty parsed user → `None`.

This round-trips with `authority` (IPv6 keeps colons inside brackets).

---

## 3. Key behaviors / algorithms / invariants

### 3.1 `run` (run-to-completion, local live)
`live.run(executable, args, cwd)` → `runProcess(...)`:
1. Build a streaming process (`runProcessStream`, §3.3).
2. Compute `command = ([executable.path] + args).joined(" ")` for error messages.
3. `collectOutput(from:command:)`: iterate the stream; keep the payload of the last `.finished` event seen. If the stream throws, the error propagates. If the stream ends with **no** `.finished` event and no throw, throw `ShellClientError(command, "", "", exitCode: -1)`.

### 3.2 `runLogin` / `runLoginStream` (login-shell wrapping, local live)
For commands that need the user's full interactive PATH/env (e.g. tools installed by a shell-profile-managed package manager), wrap the target command in a one-shot **login shell**:
1. `shellURL = defaultShellPath()` resolved (§3.8), passed to `loginShellInvocation` (§3.9) → returns `(shell, execCommand)`.
2. Build argv: `["-l", "-c", execCommand, "--", executable.path] + arguments`.
3. If `log` (default true), emit a debug log line:
   - `runLogin`: `"runLogin cwd=<cwd or 'nil'> cmd=<shell.path> <argv joined by space>"`.
   - stream variant logs `"runLoginStream ..."`. Same content otherwise.
4. Run/stream the process with `executableURL = shellURL`, the built argv, and the original `cwd`.

The `--` separates the rc-snippet's `-c` script from the **positional args** that become `$0, $1, …` for the script (see §3.9 why this matters).

### 3.3 `runProcessStream` (the core engine)
`AsyncThrowingStream` produced from a detached task:
1. Create `Process`; set `executableURL`, `arguments`, `currentDirectoryURL` (may be nil).
2. **stdin = `/dev/null`** (`FileHandle.nullDevice`) — commands never read from a TTY; this prevents hangs waiting on input.
3. stdout/stderr each get a `Pipe`.
4. `command` string computed as in §3.1 for the error.
5. `try process.run()`. On spawn failure, `continuation.finish(throwing: error)` (raw error).
6. **Cancellation handling** (critical): capture child `pid`. Register `continuation.onTermination`: **only** when termination reason is `.cancelled` and `pid > 0`, send `SIGTERM`, then after a 2-second grace (detached task) check `kill(pid, 0) == 0` and if still alive send `SIGKILL`. Rationale: a stalled `ssh` can leave `waitUntilExit()` blocking forever; SIGTERM→(grace)→SIGKILL guarantees the consuming task can be cancelled (e.g. a remote-probe timeout). On *normal* completion the process already exited, so signalling a possibly-reused pid is deliberately avoided.
7. Spawn two reader tasks, one per pipe, each consuming `lineStream(from:)` (§3.6). For each line: append to a `ShellOutputAccumulator` tagged with source, and `yield(.line(ShellStreamLine(source, text)))`.
8. `process.waitUntilExit()`, then `await` both reader tasks (drain to EOF), then build `output = accumulator.output(exitCode: process.terminationStatus)`.
9. If `terminationStatus != 0`: `continuation.finish(throwing: ShellClientError(command, output.stdout, output.stderr, output.exitCode))` and return — **no `.finished` event**.
10. Else: `yield(.finished(output))`, then `finish()`.

### 3.4 Exit-code contract
- Exit 0 → `.finished(ShellOutput)` then clean end.
- Exit != 0 → stream errors with `ShellClientError` carrying the accumulated stdout/stderr/exit code; no `.finished`.
- Spawn/IO failure → stream errors with the raw error.

### 3.5 `ShellOutputAccumulator` + normalization
An actor accumulating `stdoutLines: [String]` and `stderrLines: [String]` separately. `output(exitCode:)` produces a `ShellOutput` whose stdout/stderr are each **normalized**: `lines.joined(separator: "\n")` then `.trimmingCharacters(in: .whitespacesAndNewlines)` (trim leading/trailing whitespace incl. newlines). So the final blocking result is line-joined-with-LF and end-trimmed; **the per-line stream events are not trimmed** (only newline-split). The Rust port must trim with an equivalent of Unicode whitespace-and-newline trim on both ends (`str::trim()` is close; Swift's `.whitespacesAndNewlines` ≈ trimming Unicode whitespace + newline chars).

### 3.6 Line splitting (`lineStream` / `consumeLines`)
Reads raw bytes from a pipe and yields complete lines:
- Accumulate bytes into a buffer. `consumeLines`: while a `0x0A` (LF) exists, take the slice up to it; if that slice's last byte is `0x0D` (CR), drop it (CRLF→stripped); decode the slice as UTF-8 (invalid → empty string `""`), append as a line; remove through the LF. Lines are yielded **without** their terminating newline.
- On EOF (empty chunk): if any bytes remain in the buffer (a final line with no trailing newline), decode and yield it as a final line; then finish.
- UTF-8 decode failures degrade to `""` rather than erroring.

### 3.7 SSH command construction (`SSHCommand`) — exact algorithms
- `shellQuote(v)`: `"'" + v.replacing("'", with: "'\\''") + "'"`. (POSIX single-quote; an embedded `'` becomes `'\''`.) e.g. `echo hi` → `'echo hi'`; `echo 'hi'` → `'echo '\''hi'\'''`.
- `controlOptions(path)`: `["-o","ControlMaster=auto", "-o","ControlPath=<path>", "-o","ControlPersist=10m"]`. Shared so N git calls + the terminal reuse **one multiplexed connection** (one auth/FIDO touch, no per-call handshake).
- `backgroundProbeOptions`: `["-o","BatchMode=yes", "-o","ConnectTimeout=10", "-o","ServerAliveInterval=5", "-o","ServerAliveCountMax=2"]`. Fail-fast non-interactive profile for launch-time probes; a live ControlMaster bypasses auth so the warm case is fast.
- `remoteCommand(executable, arguments, workingDirectory)`: `invocation = ([executable]+arguments).map(shellQuote).joined(" ")`. If no wd → return `invocation`. If wd → `"cd -- <shellQuote(wd.path)> && exec <invocation>"`. (`exec` replaces the shell so signals/exit map through.)
- `loginShellWrapped(script)`: `"exec \"$SHELL\" -l -c " + shellQuote(script)`. ssh's default `$SHELL -c` is non-login/non-interactive, so a login shell is forced to restore the full PATH (profile-sourced). `$SHELL` is expanded by ssh's own outer shell; `exec` passes signals/status through.
- `loginShellWrapped(script, positionalArguments, environment)`: `"exec " + environmentPrefix(environment) + "\"$SHELL\" -l -c " + shellQuote(script)` then for each positional arg append `" " + shellQuote(arg)`. The positionals become `$0,$1,…` in the `-c` script so an arbitrary payload rides as `$1` instead of being concatenated into the script text.
- `environmentPrefix(env)`: `""` when empty; else `"env " + env.sorted(byKey).map { "<key>=<shellQuote(value)>" }.joined(" ") + " "` (trailing space). Keys are fixed identifiers (left unquoted); values quoted. Applied via `env` so vars are set **before** `$SHELL` sources its profile (a `-c`-internal `export` would run after profile load).
- `invocation(host, executable, arguments, workingDirectory, allocateTTY=false, controlPath, extraOptions=[])`:
  - `args = controlOptions(controlPath) + extraOptions + (allocateTTY ? ["-tt"] : []) + host.sshOptionArguments + [host.sshDestination] + [loginShellWrapped(remoteCommand(executable, arguments, workingDirectory))]`.
  - returns `(URL(fileURLWithPath: sshExecutablePath), args)`. The remote command is a **single** argv element (ssh re-parses it once, on the remote login shell).
- `commandLine(host, remoteCommand, allocateTTY=true, controlPath)`: tokens = `[sshExecutablePath] + controlOptions + (allocateTTY?["-tt"]:[]) + host.sshOptionArguments + [host.sshDestination] + [shellQuote(loginShellWrapped(remoteCommand))]`, joined by `" "`. Note the wrapped command is **shell-quoted again** (two quoting levels) because this string is fed to a local `/bin/sh -c`. The fixed option tokens stay unquoted so ssh still expands `~`/`%C`.
- `commandLine(host, remoteScript, positionalArguments, environment=[:], allocateTTY=true, controlPath)`: same but last token = `shellQuote(loginShellWrapped(remoteScript, positionalArguments, environment))`.

### 3.8 `defaultShellPath()`
Resolve the user's login shell:
1. If env `SHELL` is set and non-empty → use it (logs `"Using SHELL env: <v>"`).
2. Else `getpwuid_r(getuid(), …)` and read `pw_shell`; if non-empty → use it (logs `"Using passwd shell: <v>"`). Buffer sized via `sysconf(_SC_GETPW_R_SIZE_MAX)` (fallback 1024).
3. Else fallback `"/bin/zsh"` (logs `"Using fallback: /bin/zsh"`).

### 3.9 `loginShellInvocation(userShell)` and the rc snippet
Builds the `(shell, "-c" command)` for a one-shot login-shell command. Only shells with a **known-correct rc snippet** are driven: `{"zsh","bash","fish"}` (matched on `lastPathComponent`). Any other shell (nushell, sh/dash/ksh, pwsh, …) **falls back to `/bin/zsh`** which can parse the snippet, so the command still runs (issue #100). (The *interactive* terminal still uses the user's real shell.)
- `fish`: `"test -f ~/.config/fish/config.fish; and source ~/.config/fish/config.fish >/dev/null 2>&1; exec $argv"`.
- `bash`: `posixLoginCommand(rcFile: "~/.bashrc")`.
- default (zsh/anything-else→zsh): `posixLoginCommand(rcFile: "~/.zshrc")`.

`posixLoginCommand(rcFile)` returns:
`__supacode_login_argv=("$@"); set --; [ -f <rcFile> ] && . <rcFile> >/dev/null 2>&1; exec "${__supacode_login_argv[@]}"`

Why each step (port the comments as rationale, they encode bug fixes):
1. **Capture** `$@` into an array first — sourcing shares `$@` with the caller, so an rc doing `set --` would otherwise wipe the command before `exec` (#441).
2. **Clear** `$@` with `set --` *before* sourcing — keeps the target command out of the rc's view so a dual-mode script dispatching on `$1` (e.g. `fzf-git.sh`) can't hit its own `exit` and kill the probe shell before `exec` (#477).
3. **Source** the rc file if present (silenced).
4. **exec** from the saved array.

### 3.10 SSH transport decorator (`ShellClient.ssh`)
`ShellClient.ssh(host:base = .live, extraOptions = [])` returns a new `ShellClient` where every entry rewrites the call:
- For `run`/`runLoginImpl`/`runStream`/`runLoginStreamImpl`: build `inv = SSHCommand.invocation(host, executable.path, arguments, workingDirectory = cwd, extraOptions)` and delegate to **`base.run`/`base.runStream`** with `(inv.executableURL, inv.arguments, nil)` — cwd is `nil` locally because the working directory became a *remote* `cd --`.
- **Invariant:** the login variants route to `base.run`/`base.runStream` (the **plain** entries), **not** `base.runLogin*`. ssh already runs the remote command through the user's login shell (`loginShellWrapped`), so re-wrapping would double-wrap. The `log` flag is ignored by the SSH override.
- `extraOptions` injects per-call `ssh -o` flags (e.g. `backgroundProbeOptions` for launch probes) on top of the shared multiplexing options.

### 3.11 Observed caller usage (for fidelity)
- `GitClientDependency`: `make(shell: .live)` for local; `make(shell: .ssh(host:))` for remote. `GitClient(shell:)` issues git/worktree commands through `shell.run`/`runStream`. Local-only filesystem probes (`isGitRepository`, `rootDirectoryExists`) bypass the shell.
- Remote-repo probing (`RepositoriesFeature+Remote`): `.ssh(host:, extraOptions: SSHCommand.backgroundProbeOptions)`; runs e.g. `shell.run(/bin/sh, ["-c", script, "sh", trimmed], nil)` (note positional args after the script).
- Blocking script runner / Zmx use the `commandLine(...)` string form for the Ghostty/PTY surface command.

---

## 4. External interactions

- **Processes spawned (local live):** arbitrary `executableURL` with `arguments`; for login variants the user's shell (`zsh`/`bash`/`fish` or `/bin/zsh`) with `-l -c <snippet> -- <exe> <args…>`; for SSH the `ssh` binary at **`/usr/bin/ssh`**.
- **stdin:** always `/dev/null`.
- **Working directory:** `currentDirectoryURL` (optional) sets the child's cwd locally; for SSH it is encoded as a remote `cd -- <dir> && exec …` and the local cwd is `nil`.
- **Files / paths referenced:** `/dev/null` (stdin); rc files `~/.zshrc`, `~/.bashrc`, `~/.config/fish/config.fish`; SSH control socket path template `~/.ssh/supacode-%C` (created/reused by ssh, not by this code); ssh binary `/usr/bin/ssh`; `/bin/zsh` fallback; `/etc/passwd` via `getpwuid_r`.
- **Env vars read:** `SHELL` (shell resolution). The SSH builder can *set* remote env via the `env NAME=…` prefix (e.g. observed `SUPACODE_SCRIPT_KIND`, `SUPACODE_BLOCKING_SCRIPT`, and `SUPACODE_SURFACE_ID` from the Zmx layer — those originate in callers, not here).
- **Syscalls:** `kill(pid, SIGTERM)`, `kill(pid, 0)` (liveness), `kill(pid, SIGKILL)`; `getuid`, `getpwuid_r`, `sysconf`.
- **SSH connection multiplexing:** `ControlMaster=auto`, `ControlPath=~/.ssh/supacode-%C`, `ControlPersist=10m` shared across all calls; background probes add `BatchMode=yes`, `ConnectTimeout=10`, `ServerAliveInterval=5`, `ServerAliveCountMax=2`.
- **Logging:** `SupaLogger("Shell")` — debug/info lines. In DEBUG prints `"[Shell] <msg>"`; in release uses `os.Logger`. Map to `tracing` with target `"shell"`.

---

## 5. Recommended Rust mapping

**Crate / module:** a library crate `supacode-shell` (or module `shell` in a shared `supacode-core`/`clients` crate), depended on by the git/remote/zmx crates and surfaced to the UI via Tauri commands. Keep `SSHCommand` as a **pure, dependency-free** sub-module (`shell::ssh`) so it is unit-testable without spawning anything — mirror the Swift test suite (`RemoteSSHCommandTests`) exactly.

**Trait (the DI seam):**
```rust
#[async_trait::async_trait]
pub trait ShellClient: Send + Sync {
    async fn run(&self, exe: &Path, args: &[String], cwd: Option<&Path>)
        -> Result<ShellOutput, ShellError>;
    async fn run_login(&self, exe: &Path, args: &[String], cwd: Option<&Path>, log: bool)
        -> Result<ShellOutput, ShellError>;
    fn run_stream(&self, exe: &Path, args: &[String], cwd: Option<&Path>)
        -> Pin<Box<dyn Stream<Item = Result<ShellStreamEvent, ShellError>> + Send>>;
    fn run_login_stream(&self, exe: &Path, args: &[String], cwd: Option<&Path>, log: bool)
        -> Pin<Box<dyn Stream<Item = Result<ShellStreamEvent, ShellError>> + Send>>;
}
```
Provide default `run`/`run_login` that drain `*_stream` (matching Swift's `collectOutput`), and a default for the stream methods that wraps the blocking ones in a one-`Finished`-event stream (matching Swift's `init` defaulting) — pick one direction as canonical; the live impl overrides the streamers.

**Implementations:**
- `LiveShellClient` — uses `tokio::process::Command` (`stdin(Stdio::null())`, piped stdout/stderr). Spawn two reader tasks over `tokio::io::AsyncBufRead`/a hand-rolled LF splitter (to reproduce CRLF-strip + lossy-UTF-8 + trailing-partial-line behavior of §3.6 — `lines()` is close but verify trailing-newline/partial semantics). Accumulate per-source `Vec<String>`, normalize on finish (join `\n`, then trim). Drive cancellation with `Child::kill`/`nix::sys::signal::kill` SIGTERM then SIGKILL after 2s; use `kill_on_drop(true)` or an explicit drop guard / `CancellationToken` so dropping the returned stream tears the child down. Stream type via `async_stream::try_stream!` or a `tokio::sync::mpsc` channel + `ReceiverStream`.
- `SshShellClient { host: RemoteHost, base: Arc<dyn ShellClient>, extra_options: Vec<String> }` — decorator implementing the trait by calling `ssh::invocation(...)` and delegating to `base.run`/`base.run_stream`; login methods delegate to the **plain** base methods (the double-wrap-avoidance invariant). Constructor `SshShellClient::new(host, base, extra_options)` with `base` defaulting to a shared `LiveShellClient`.
- `FakeShellClient` (test) — canned `ShellOutput { exitCode: 0 }`, plus a recorder variant for asserting argv (the Swift tests inject a recorder).

**Free functions / consts (`shell::ssh`):** `ssh_executable_path()`, `default_control_path()`, `control_options(control_path)`, `background_probe_options()`, `shell_quote(&str)`, `remote_command(exe, args, cwd)`, `login_shell_wrapped(script)`, `login_shell_wrapped_with(script, positionals, env)`, `environment_prefix(env)`, `invocation(host, exe, args, cwd, allocate_tty, control_path, extra_options) -> (PathBuf, Vec<String>)`, `command_line(...) -> String` (two overloads).

**`RemoteHost`** → `#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]` with `skip_serializing_if`/`default` on `username`/`port`; methods `ssh_destination()`, `display_authority()`, `authority()`, `ssh_option_arguments()`, and `from_authority(&str) -> Option<RemoteHost>`. Port the BTreeMap-style sorted env and the IPv6 bracket logic precisely.

**Crates:** `tokio` (process, io, sync), `async-trait`, `futures`/`async-stream`, `tracing`, `serde`/`serde_json`, `thiserror`, `nix` (signals) or rely on `tokio::process::Child::kill`, `libc`/`nix` for the `getpwuid_r` shell lookup (or the `whoami`/`pwd` crate), `tokio-util` (`CancellationToken`, `ReceiverStream`).

**Tauri surface:** expose `shell_run`/`shell_run_login` commands returning `ShellOutput`/`ShellError`, and for streaming push `ShellStreamEvent` over a Tauri `Channel` or per-invocation event name (the §2.4 serde shape is the wire contract). Most consumers (git, remote probes) are backend-internal and won't need a UI command.

---

## 6. Risks / Linux-vs-macOS differences / redesign notes

1. **Not the terminal.** Don't conflate this with the PTY/xterm.js path. This client never allocates a TTY locally (stdin=/dev/null, captured pipes). The only TTY concept is `allocateTTY`→`-tt` inside the *SSH command builder*, which is used by the surface/Zmx callers that feed `commandLine(...)` into the PTY — not by `run`/`runStream`.
2. **`/bin/zsh` fallback is macOS-centric.** On Linux the default shell is usually bash, and zsh may be absent. The login-shell fallback (`loginShellInvocation` and `defaultShellPath`) should fall back to `/bin/bash` (or `/bin/sh`) on Linux and pick the rc accordingly; verify `~/.bashrc` snippet semantics under bash. Keep `{zsh,bash,fish}` as the drivable set but change the non-drivable fallback target. Decide whether `runLogin` is even needed on Linux (its macOS rationale — Homebrew PATH via `~/.zprofile` — is weaker), but keep it for users with profile-managed PATHs.
3. **`getpwuid_r`** exists on Linux (libc) — straightforward via `nix`/`libc`, but handle the buffer-resize/ERANGE case. The `whoami`/`pwd` crates can simplify.
4. **Signal/cancellation semantics.** Swift's `kill(pid, SIGTERM)` then `SIGKILL` after 2s only fires on *cancellation*. In Rust, tie this to stream drop / future cancellation (a drop guard or `CancellationToken`), not to normal completion (avoid signalling a reused pid). Note Rust's `Child::id()` becomes `None` after `wait`, so capture the pid up front. Killing the local `ssh` process does **not** kill the remote command (only severs the channel) — same as Swift; acceptable.
5. **CRLF / lossy UTF-8 / trailing-partial-line.** The hand-rolled splitter (strip a single trailing `\r`, lossy-decode invalid UTF-8 to `""`, flush a final newline-less line) must be reproduced; `tokio::io::Lines` differs in edge cases (it errors on invalid UTF-8 and its trailing-line handling needs checking). Also reproduce the final **trim** (`whitespacesAndNewlines`) on the joined blocking output — but note per-line stream events are **not** trimmed.
6. **Output normalization changes bytes.** Because the blocking `ShellOutput` is line-joined-with-`\n` and end-trimmed, exotic line endings and trailing whitespace are lost. Any caller parsing git porcelain output relies on this normalized form — keep it identical to avoid breaking parsers.
7. **Quoting parity is a security/correctness contract.** `shell_quote` and the two-level local/remote quoting must match the Swift tests byte-for-byte (`'echo '\''hi'\'''`, the `env K='v'` sorted prefix, positional-arg quoting). Port `RemoteSSHCommandTests` as Rust tests to lock this down. A quoting bug here is a remote shell-injection risk.
8. **`RemoteHost` JSON omits nil keys.** If you serialize `null` instead of omitting, you change the persisted/settings file shape and ids derived from `authority`. Use `skip_serializing_if`.
9. **`AsyncThrowingStream` → Rust Stream impedance.** Swift interleaves "yield lines, then either one `Finished` or an error." Preserve the contract: error path emits the line events then ends with `Err(ShellClientError)` and **no** `Finished`. Consumers (and the `collect`/`run` adapter) depend on "last `Finished` wins; missing `Finished` without error ⇒ synthetic exit-code `-1` error."
10. **Login-shell rc snippet bug-fixes.** The `__supacode_login_argv` capture / `set --` / source / `exec` ordering encodes fixes for issues #100/#441/#477. Port verbatim (including `--` separating the `-c` script from positionals) — "simplifying" it will reintroduce those bugs.
