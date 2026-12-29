# `gugugaga-app`

GuguGaga's standalone macOS desktop application, CLI, terminal host, and backend in pure Rust. It owns windows, menus, dialogs, offline viewer `WKWebView` panels, and answers every IPC channel, runtime RPC method, and subscription stream directly without Electron or a JavaScript backend.

```
native UI (desk/ + gugugaga-kit) ── in-process ──> gugugaga-app (Rust backend + shell) ──> detached Rust PTY host
```

| Path                                                                          | Owns                                                                                                                               |
| ----------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------- |
| `main.rs`, `windows.rs`, `menu.rs`, `dialogs.rs`, `clipboard.rs`, `system.rs` | Event loop, native macOS windows, menus, dialogs, clipboard, display/theme/power                                                   |
| `router.rs`, `schemes.rs`, `assets.rs`                                        | Local page WebSocket and custom `gugugaga-app://` / `gugugaga-media://` schemes                                                    |
| `guests/`                                                                     | Offline `WKWebView` overlays for Markdown (Mermaid/KaTeX), PDF, and Media viewers                                                  |
| `terminals/`                                                                  | Detached Rust PTY host process, VT screen state (including DEC 2026 synchronized output), and seamless reconnect across restarts   |
| `cli/`                                                                        | The `gugugaga` command-line interface and agent guides                                                                             |
| `desk/`                                                                       | Native macOS UI (`#![deny(unsafe_code)]`) built on `../gugugaga-kit` talking to the backend in-process                             |
| `backend/mod.rs`, `runtime.rs`, `methods.rs`, `document.rs`, `wire.rs`        | Channel router, runtime RPC/streams, persisted JSON state, binary wire encoding (shared with `../gugugaga-core`)                   |
| `backend/projects/`                                                           | Projects, git worktrees, setup/archive hooks (`gugugaga.yaml`), project groups, folder workspaces, multi-repo projects, cleanup    |
| `backend/git.rs`, `files.rs`, `search.rs`, `watch.rs`                         | Local git source control, file I/O, ripgrep-style search, filesystem watching                                                      |
| `backend/lsp/`                                                                | Pure-Rust multi-language LSP bridge (diagnostics, hover, definition, references, completion)                                       |
| `backend/chat/`, `agents.rs`, `steering.rs`                                   | Multi-vendor structured chat (Claude, Codex, OpenCode, Antigravity), shadow Git turn checkpoints, `/goal` loop, agent status hooks |
| `backend/resources.rs`                                                        | Process-tree CPU and memory monitor for the app, terminal host, agents, and child processes                                        |
| `backend/attention.rs`, `notices.rs`                                          | Unread workspaces, Dock badge count, and native notifications                                                                      |
| `backend/history/`                                                            | Multi-agent transcript indexing/search/resume/handoff and cross-vendor token usage & quota tracking                                |
| `backend/plugins/`                                                            | Data-only plugin catalogs (built-in and Git), verified installs, updates, rollback (themes, icons, grammars, fonts; never runs JS) |

## Protocol

- Local viewer socket: `i <id> <channel>\n<JSON arguments>` invokes, `s 0 <channel>\n…` sends, `r <id> ok|error\n<JSON>` replies, `e 0 <channel>\n…` emits events. Non-JSON values travel as `{"$": kind, "v": …}` (`backend/wire.rs`).
- Only bundled `gugugaga-app://local` offline viewer pages with a random per-session token may connect.

## Environment

| Variable                              | Meaning                                                                                   |
| ------------------------------------- | ----------------------------------------------------------------------------------------- |
| `GUGUGAGA_INTERFACE_ROOT`             | Path to built offline viewer assets (`gugugaga.mjs` sets it when running from source)     |
| `GUGUGAGA_BACKGROUND_LAUNCH=1`        | Unattended run: windows stay hidden; Dock, focus, and clipboard are left untouched        |
| `GUGUGAGA_TEST_CONTROL=<socket path>` | Local Unix socket for hidden tests (`/tree` and `/do`)                                    |

## Checks

```bash
cargo fmt --check --manifest-path native/Cargo.toml --all
cargo test --manifest-path native/Cargo.toml --workspace --locked
```
