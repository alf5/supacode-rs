# Supacode (Rust / Tauri / Leptos)

A native command center for terminal coding agents — a Rust + [Tauri](https://tauri.app)
+ [Leptos](https://leptos.dev) port of the macOS [Supacode](https://www.supacode.sh)
app. Run many coding agents (Claude Code, Codex, Copilot, Kiro, OpenCode, Pi) in
parallel, each in its own git worktree, with a shared terminal, sidebar, command
palette, and AI-assisted worktree naming.

> Status: in-progress port. See [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md)
> for the design and [`docs/port-specs/`](docs/port-specs) for the per-subsystem
> porting specs extracted from the original Swift source.

## Stack

- **Backend:** Rust, Tauri v2 (webkit2gtk on Linux), `portable-pty` terminals.
- **Frontend:** Leptos (CSR/wasm), built with `trunk`, terminals via xterm.js.
- **AI/LLM:** the [`rig`](https://github.com/0xPlaygrounds/rig) crate.

## Prerequisites

- Rust (stable), `wasm32-unknown-unknown` target: `rustup target add wasm32-unknown-unknown`
- [`trunk`](https://trunkrs.dev): `cargo install trunk`
- [`tauri-cli`](https://tauri.app): `cargo install tauri-cli`
- System libs (Linux): `webkit2gtk-4.1`, `javascriptcoregtk-4.1`
- `git` on `PATH`; optionally `gh` for GitHub PR status.
- Optional: `ANTHROPIC_API_KEY` (or `OPENAI_API_KEY`) for AI worktree naming;
  without one, naming falls back to the offline `adjective-animal-NNN` generator.

## Develop

```bash
cargo check          # native crates + Tauri backend
cargo test           # unit tests across the workspace

# The frontend is EMBEDDED into the app binary at compile time, so build it first:
cd frontend && trunk build && cd ..
cargo run -p supacode-app     # or ./target/debug/supacode-app — self-contained, no dev server

cargo tauri build             # release bundle (also runs trunk build)
```

The binary loads its embedded UI over Tauri's asset protocol — no dev server
needed. Re-run `trunk build` then rebuild the app whenever the frontend changes.

## Layout

| Path | What |
|---|---|
| `crates/supacode-core` | pure, wasm-safe domain + settings types (shared front/back) |
| `crates/supacode-{shell,git,github}` | process / git / GitHub clients |
| `crates/supacode-settings` | settings persistence + agent-hook installers |
| `crates/supacode-terminal` | PTY sessions, tabs, splits, layout snapshots |
| `crates/supacode-agents` | agent hooks + presence detection |
| `crates/supacode-ai` | rig-powered LLM features |
| `crates/supacode-ipc` | deeplink + control-socket protocol |
| `crates/supacode-cli` | the `supacode` CLI |
| `src-tauri` | the desktop app (Tauri commands + events) |
| `frontend` | the Leptos UI |

## License

MIT
