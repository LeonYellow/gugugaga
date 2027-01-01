# GuguGaga Status

Read this page before making changes. Keep it concise and under 80 lines.

## Current State (`v0.1.6`)

- **Standalone Open-Source Slim-Core Edition**: **咕咕嘎嘎 / GuguGaga** (pure Rust, macOS native AppKit + Windows x64 WebView2 surface & ConPTY, zero Electron, MIT License). Packed app bundles: `dist/咕咕嘎嘎.app` (macOS) and `dist/GuguGaga-win64.zip` (Windows portable).
- Unified Cargo workspace (`native/Cargo.toml`) with shared `.git/gugugaga-target` cache, minimal `objc2-*` features, `--quick` dev profile, atomic `.app` staging, Windows `build.rs` icon/manifest embedding, and `.woff2`-only KaTeX fonts.
- Unit tests & lint: `gugugaga-core` (19 passed), `gugugaga-kit` (90 passed), `gugugaga-app` (464 passed, 1 ignored); macOS passes `cargo clippy --workspace --all-targets -- -D warnings`, and `gugugaga-core`/`gugugaga-kit` pass `x86_64-pc-windows-gnu` cross-check.
- Removed non-core modules: Bots, Automations, Phone/LAN server, GitHub PR/Issue integration, Local Todos, SSH remote hosts, Built-in WebKit browser, and Ports panel.
- Crates:
  - `native/gugugaga-core/`: Pure-Rust `#![forbid(unsafe_code)]` core (document buffer, LSP codec, symbol indexer, pricing, wire helpers, shared `util` for SHA-256 / percent decode / HTML escape).
  - `native/gugugaga-kit/`: Declarative native UI kit (`src/win/*` Windows WebView2 surface + macOS AppKit/TextKit 1), terminal view (DEC 2026 synchronized output), TextMate grammar engine, PDF/thumbnail helpers, slab allocator (`unsafe` isolated here).
  - `native/gugugaga-app/`: Native UI (`src/desk/`, `#![deny(unsafe_code)]`), cross-platform layer (`src/platform.rs`, `src/guests/win.rs`, `build.rs`), local backend (`src/backend/`), standalone PTY/ConPTY terminal host, offline viewer host (`src/guests/`), and `gugugaga` CLI.
- Host assets (`gugugaga/host/`): Windows WebView2 surface (`surface.html`/`surface.js`) and offline viewers (`vendor/render.html`, `vendor/pdf.html`, `vendor/media.html`, `vendor/model3d.html`).
- Bundled data-only plugins (`resources/plugins/launch/`): `leonyellow.gugugaga-github-vscode-theme`, `leonyellow.gugugaga-vscode-default-themes`.
- Community & CI/CD files: `LICENSE`, `THIRD_PARTY_NOTICES.md`, bilingual `README.md` / `README.zh-CN.md`, `CONTRIBUTING.md`, `SECURITY.md`, `.github/workflows/{ci,release}.yml`, issue & PR templates.

## Core Features

- Multi-vendor AI chat (`Mode::Chat`, `⌘N` global standalone chat with context bind/unbind, live workspace handoff, on-demand Git worktree isolation, Models provider hub with OpenAI-compatible/Anthropic endpoints, `/models` scanning, Codex JSON-RPC provider injection, warm-driver reset & unbound model auto-routing, 5-column Agents settings table with live quota bars, Plan Mode cards, default-queue single-button steering morphing, `rerun`/`btw` side questions, offline Mermaid+KaTeX lightbox, 4-format secret-scanned export, multi-platform content distribute studio, context breakdown & one-click compaction, interactive task board, favorite models, ACP clickable `ask_question` cards, macOS/Windows IME & shortcut fixes, shadow Git checkpoints, `/goal` loop, `gugugaga chat` CLI, terminal chat reader `⇧⌘J`, slash commands, skills, native CLI MCP configs).
- Stage layout & Mission Control: Dynamic/Classic stage layout with Dynamic Island & inline approval, customizable dock, workspace Mission Control & Goal Room DAG canvas, deliverables gallery & per-turn changelog, workspace memory panel.
- Projects, Git worktree & folder workspaces, nested hierarchy, activity inbox, tabs/splits with atomic group swap/split/maximize, standalone PTY host (DEC 2026 synchronized output), quick commands, command palette (`⌘K`), quick open (`⌘P`).
- TextKit 1 code editor (TextMate grammars, pure-Rust multi-language LSP bridge, Vim mode, minimap, sticky scroll, folding, multi-cursor, symbols, format-on-save), rich document reader (block doc/serif/focus/slide presentation), CSV multi-view Kanban/table (`multitable`), pure-Rust OOXML `.docx`/`.xlsx`/`.pptx` & 3D `.gltf`/`.glb` inspection, document version snapshots (`v1..vN`), unified cross-media review drawer, and offline viewers (Markdown/Mermaid/KaTeX, PDF, `.ipynb` + `kernel-bridge.py`, image/SVG lightbox + annotation, audio/video).
- Local Git (Changes panel, editable inline & side-by-side diffs, review notes bar, Git graph, conflict resolver, branch picker, compare, rebase).
- Cross-vendor token usage analytics, live rate-limit/quota status bar, process-tree CPU/memory monitor modal, session history (`⌘⇧Y`), settings (`⌘,`), UI zoom, custom keybindings, onboarding guide, data-only plugin engine.

## Key Conventions

- `node gugugaga/gugugaga.mjs <cmd>` runs `setup`, `build [--quick]`, `pack [--quick|--clean]`, `repack`, `clean`, `shot`, `smoke`, `memory`, `check`, `harness`, `doctor`, `exec`.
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
