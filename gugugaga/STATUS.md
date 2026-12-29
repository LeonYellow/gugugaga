# GuguGaga Status

Read this page before making changes. Keep it concise and under 80 lines.

## Current State (`v0.1.0`)

- **Standalone Open-Source Slim-Core Edition**: **咕咕嘎嘎 / GuguGaga** (pure Rust + native macOS AppKit, zero Electron, MIT License). Packed app bundle: `dist/咕咕嘎嘎.app`.
- Unified Cargo workspace (`native/Cargo.toml`) with shared `.git/gugugaga-target` cache, minimal `objc2-*` features, `--quick` dev profile, atomic `.app` staging, and `.woff2`-only KaTeX fonts.
- Unit tests & lint: `gugugaga-core` (15 passed), `gugugaga-kit` (83 passed), `gugugaga-app` (395 passed, 1 ignored); all pass `cargo clippy --workspace --all-targets -- -D warnings`.
- Removed non-core modules: Bots, Automations, Phone/LAN server, GitHub PR/Issue integration, Local Todos, SSH remote hosts, Built-in WebKit browser, and Ports panel.
- Crates:
  - `native/gugugaga-core/`: Pure-Rust `#![forbid(unsafe_code)]` core (document buffer, LSP codec, symbol indexer, pricing, wire helpers).
  - `native/gugugaga-kit/`: Declarative AppKit controls, TextKit 1 editor core, terminal view (DEC 2026 synchronized output), TextMate grammar engine, PDF/thumbnail helpers, slab allocator (`unsafe` isolated here).
  - `native/gugugaga-app/`: Native UI (`src/desk/`, `#![deny(unsafe_code)]`), local backend (`src/backend/`), standalone PTY terminal host, offline viewer host (`src/guests/`), and `gugugaga` CLI.
- Offline viewers (`gugugaga/host/`): `vendor/render.html` (Mermaid/KaTeX), `vendor/pdf.html`, `vendor/media.html`.
- Bundled data-only plugins (`resources/plugins/launch/`): `leonyellow.gugugaga-github-vscode-theme`, `leonyellow.gugugaga-vscode-default-themes`.
- Community & CI/CD files: `LICENSE`, `THIRD_PARTY_NOTICES.md`, bilingual `README.md` / `README.zh-CN.md`, `CONTRIBUTING.md`, `SECURITY.md`, `.github/workflows/{ci,release}.yml`, issue & PR templates.

## Core Features

- Multi-vendor AI chat (`Mode::Chat`, `⌘N` global standalone chat with context bind/unbind, on-demand Git worktree isolation, all-workspace new session, unified searchable model picker with cross-provider switching & fail-closed permission downgrade, shadow Git index turn checkpoints & rollback preflight, `/goal` auto-verification loop with stall circuit breaker, side-by-side Queue/Steer controls with one-step ACP interrupt-and-send, ACP clickable `ask_question` cards & image-reply path fallback, streaming batching, `gugugaga chat` CLI, terminal chat reader `⇧⌘J`, slash commands, skills, native CLI MCP configs).
- Projects, Git worktree & folder workspaces, nested hierarchy, activity inbox, tabs/splits, standalone PTY host (DEC 2026 synchronized output), quick commands, command palette (`⌘K`), quick open (`⌘P`).
- TextKit 1 code editor (TextMate grammars, pure-Rust multi-language LSP bridge for diagnostics/hover/definition/references/completion, Vim mode, minimap, sticky scroll, folding, multi-cursor, symbols, format-on-save) and offline viewers (Markdown/Mermaid/KaTeX, PDF, CSV/TSV, `.ipynb` + `kernel-bridge.py`, image/SVG lightbox + annotation, audio/video).
- Local Git (Changes panel, editable inline & side-by-side diffs, review notes bar, Git graph, conflict resolver, branch picker, compare, rebase).
- Cross-vendor token usage analytics, live rate-limit/quota status bar, process-tree CPU/memory monitor modal, session history (`⌘⇧Y`), settings (`⌘,`), UI zoom, custom keybindings, onboarding guide, data-only plugin engine.

## Key Conventions

- `node gugugaga/gugugaga.mjs <cmd>` runs `setup`, `build [--quick]`, `pack [--quick]`, `shot`, `smoke`, `memory`, `check`, `harness`, `doctor`, `exec`.
- `desk/settings/table.rs` defines active settings (tested against `backend/defaults/settings.json`).
- `desk/commands.rs` registers commands and shortcuts (`~/.gugugaga/keybindings.json`).
- `desk/mod.rs::Desk::begin` restores `session:get` -> `desk.recall_drafts(&session["chatDrafts"])` on startup.
- `desk/link_peek.rs::close_link_peek()` must never set `self.unchanged = true`.
- Chat `Journal::grow` increments `revision`/`changed` and sends full entries so switching tabs cannot freeze rendering.
- Run external subprocesses via `backend/finish.rs` (avoid blocking `Command::output()`).
- Always run automated UI tests and screenshots hidden (`GUGUGAGA_BACKGROUND_LAUNCH=1`), never touching the user's real clipboard, macOS Keychain, or live provider accounts.

## Next Steps

- Signed and notarized macOS releases (currently unsigned ad-hoc `dist/咕咕嘎嘎.app`).
- Intel (`x86_64`) release artifact and richer plugin detail screenshots.
