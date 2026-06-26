# Supacode (Rust) — Architecture

This is a port of the macOS app **Supacode** (SwiftUI + The Composable
Architecture + libghostty) to a **Rust + Tauri v2 + Leptos** desktop app for
Linux. Supacode is a command center for running multiple terminal coding agents
(Claude Code, Codex, Copilot, Kiro, OpenCode, Pi) in parallel, each in its own
git worktree.

## Technology mapping

| Original (Swift/macOS) | Port (Rust/Linux) |
|---|---|
| SwiftUI views | **Leptos** (CSR, reactive signals), compiled to wasm, built with `trunk` |
| The Composable Architecture (reducers/effects) | Rust domain state + **Tauri commands** (actions) + **Tauri events** (effects/state push) |
| `swift-dependencies` "Clients" | Rust **traits** + a `Live` impl (+ in-memory test doubles) |
| libghostty (Metal terminal) | **PTY** (`portable-pty`) on the backend + **xterm.js** in the webview |
| `@Shared` persisted settings | serde structs persisted as JSON under `~/.supacode/` |
| Sparkle auto-update | (out of scope for the Linux port) |
| LLM / AI features | the **`rig`** crate (`rig-core`) |

## Workspace layout

```
supacode-rs/
├── crates/
│   ├── supacode-core      # pure, wasm-safe: domain value types, settings model
│   │                      #   types, deeplink grammar, pure logic. Shared by the
│   │                      #   Tauri backend AND the Leptos frontend.
│   ├── supacode-shell     # process + SSH execution (trait + tokio impl)
│   ├── supacode-git       # git worktree/branch/status client (trait + CLI impl)
│   ├── supacode-github    # PR status & checks (via `gh` CLI)
│   ├── supacode-settings  # settings persistence (~/.supacode/settings.json), paths,
│   │                      #   symlink-preserving atomic writes, agent-hook installers
│   ├── supacode-terminal  # PTY sessions, tabs, split-tree, layout snapshots
│   ├── supacode-agents    # coding-agent hook installers + unix-socket hook server
│   │                      #   + agent-presence (OSC) state machine
│   ├── supacode-ai        # rig-powered LLM features (worktree-name suggestion, …)
│   ├── supacode-ipc       # deeplink builder + control-socket wire protocol
│   └── supacode-cli       # the `supacode` CLI (talks to the app over a unix socket)
├── src-tauri/             # the desktop app (Tauri v2 backend, owns all clients,
│                          #   exposes Tauri commands + events)
└── frontend/              # the Leptos (CSR) UI, built with trunk
```

`supacode-core` is the only crate the wasm frontend depends on, so it is kept
strictly wasm-clean (no fs/process/network, minimal deps). All the native
"clients" depend on it; the Tauri app composes them.

## Data flow

```
Leptos view ──invoke(command)──▶ Tauri command ──▶ client trait (git/pty/…)
     ▲                                                      │
     └────────────  listen(event)  ◀── Tauri event  ◀───────┘  (state/progress)
```

The original TCA `Delegate` events map to named Tauri events
(`repositories-changed`, `selected-worktree-changed`, `sidebar-structure`,
`worktree-creation-progress`, `terminal-output`, `agent-presence`, …). The
sidebar render plan (`SidebarStructure`) is recomputed in Rust and pushed to
Leptos as a serializable snapshot, so the view does zero layout work.

## On-disk files (`~/.supacode/`)

| File | Owner | Contents |
|---|---|---|
| `settings.json` | `supacode-settings` | global settings + per-repo settings map + tracked repo roots |
| `sidebar.json` | repositories orchestration | curated sidebar layout (pinned/unpinned/archived buckets, order, collapse) |
| `layouts.json` | `supacode-terminal` | persisted terminal tab/split layout per worktree |
| `<repoRoot>/supacode.json` | `supacode-settings` | per-repository override file (scripts, base ref, …) |

Note: the Linux port designs clean serde JSON; it is **not** byte-compatible
with the macOS app's files (different OS, no shared install). Persisted *field
names* and *enum raw values* are preserved where free, but Apple-reference-epoch
dates, Carbon key codes, SF Symbols and AppKit colors are redesigned for Linux.

## Build & run

```bash
# native crates + Tauri backend
cargo check
cargo test

# the Leptos frontend (wasm)
cd frontend && trunk build

# full desktop app
cargo tauri dev      # or: cargo tauri build
```

## Phase plan

The port was executed in phases (see `docs/port-specs/` for the per-subsystem
porting specs extracted from the Swift source):

0. Analyze the Swift subsystems → porting specs.
1. Scaffold the workspace (Tauri + Leptos + crates), build green end-to-end.
2. Domain + settings models & persistence.
3. Shell + Git clients.
4. Terminal backend (PTY) + xterm.js frontend.
5. Agent integrations + presence + AI (rig).
6. Repositories orchestration + sidebar state.
7. Command palette + GitHub client.
8. CLI + unix-socket IPC + deeplinks.
9. Leptos UI shell + integration.
