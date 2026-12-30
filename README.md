# GuguGaga (咕咕嘎嘎)

English | [简体中文](./README.zh-CN.md)

**GuguGaga (咕咕嘎嘎)** is a lightweight, native AI development environment built in **pure Rust** (native macOS AppKit & Windows WebView2 surface) — no Electron, no bundled Chromium, fast cold start, and low memory usage.

It brings multi-vendor AI coding agents, Git worktree workspaces, a pure Rust code editor, offline document viewers, local Git workflows, and a standalone PTY/ConPTY terminal host into one native desktop app for **macOS and Windows**.

![GuguGaga Workspace](./docs/images/workspace.png)

![GuguGaga AI Chat](./docs/images/chat.png)

## Highlights

- **Pure Rust & Native UI**: Built directly on macOS AppKit/CoreText/TextKit 1 (and native Windows WebView2 surface + ConPTY) — zero Electron, ~33 MB app bundle, and low memory footprint.
- **Multi-Vendor AI Chat (`⌘N`)**:
  - Works with **Claude Code**, **Codex**, **OpenCode**, and **Antigravity** using your local CLI installations.
  - Global standalone chat (`⌘N`) with on-demand project/folder context binding, on-demand Git worktree isolation, plus workspace-scoped chats.
  - Unified searchable model picker with **mid-session cross-provider switching and incremental context handoff**.
  - Turn-level **Shadow Git Index checkpoints** with rollback preflight, **`/goal` auto-verification loop** with stall circuit breaker, terminal chat reader (`⇧⌘J`), queued prompts, slash commands, skills discovery, and native CLI MCP configs.
- **Workspaces & Terminals**:
  - Projects, Git worktree workspaces, folder workspaces, nested hierarchy, activity inbox, tabs & splits.
  - Standalone PTY terminal host (built on `alacritty_terminal`) with **DEC 2026 synchronized output**, scrollback search, quick commands, command palette (`⌘K`), and quick open (`⌘P`).
- **Code Editor & Offline Viewers**:
  - Pure Rust TextKit 1 editor with TextMate/Oniguruma syntax highlighting, **multi-language LSP bridge** (diagnostics, hover, definition, references, completion), Vim mode, minimap, sticky scroll, code folding, multi-cursor editing, symbol outline, and format-on-save.
  - Offline Markdown preview with **Mermaid** and **KaTeX** rendering, inline PDF viewer, CSV/TSV table editor, Jupyter `.ipynb` viewer with Python kernel bridge, image/SVG lightbox with annotation, and audio/video player.
- **Local Git Workflows**:
  - Changes panel, editable inline & side-by-side diffs with review notes bar, interactive Git graph & commit history, conflict resolver, branch picker, compare, and rebase.
- **Usage, Quotas & Customization**:
  - Cross-vendor token usage analytics, live status bar rate-limit / quota tracking, and a **process-tree CPU & memory monitor** with child process inspection.
  - Settings (`⌘,`), UI zoom (`⌘+` / `⌘-`), custom keybindings, onboarding guide, and a **data-only plugin system** for themes, icon themes, and TextMate grammars.

## Architecture

| Path                    | Role                                                                                                                                   |
| ----------------------- | -------------------------------------------------------------------------------------------------------------------------------------- |
| `native/gugugaga-core/` | Pure-Rust `#![forbid(unsafe_code)]` core: document buffer, LSP codec, symbol indexer, pricing, wire helpers                            |
| `native/gugugaga-kit/`  | Declarative native UI kit (macOS AppKit/TextKit 1 & Windows WebView2 surface), terminal view, TextMate engine                          |
| `native/gugugaga-app/`  | Main desktop binary: native UI (`src/desk/`, `#![deny(unsafe_code)]`), backend (`src/backend/`), PTY/ConPTY host, CLI                  |
| `gugugaga/host/`        | Asset builder for Windows WebView2 surface (`surface.html`/`surface.js`) and offline viewers (`render.html`, `pdf.html`, `media.html`) |
| `resources/plugins/`    | Bundled data-only VS Code Default & GitHub theme plugins                                                                               |
| `gugugaga/`             | Unified CLI runner (`gugugaga.mjs`), build/pack scripts, hidden screenshot & smoke test harness                                        |

## Requirements

- **macOS 13.4+** (Apple Silicon recommended; Intel supported) **or Windows 10/11 x64** (with Edge WebView2 Runtime)
- **macOS**: Xcode Command Line Tools (`xcode-select --install`); **Windows**: Visual Studio Build Tools (MSVC C++ workload)
- **Rust** stable toolchain (`rustup`, with `rustfmt` and `clippy`)
- **Node.js** (used solely for `node gugugaga/gugugaga.mjs`; pinned Node/pnpm toolchains are installed locally inside `.git/gugugaga-tools`)

## Build & Pack

```bash
git clone https://github.com/LeonYellow/gugugaga.git
cd gugugaga

# Install pinned local Node/pnpm tooling and viewer assets
node gugugaga/gugugaga.mjs setup

# Build surface/offline viewer assets and native Rust binary
node gugugaga/gugugaga.mjs build

# Package dist/咕咕嘎嘎.app (macOS) or dist/GuguGaga-win64.zip (Windows)
node gugugaga/gugugaga.mjs pack
```

### Common Development Commands

All commands run through `node gugugaga/gugugaga.mjs`:

| Command                                   | Description                                                                 |
| ----------------------------------------- | --------------------------------------------------------------------------- |
| `node gugugaga/gugugaga.mjs setup`        | Install pinned toolchain and dependencies                                   |
| `node gugugaga/gugugaga.mjs build`        | Build offline viewer assets and native Rust binary (`--quick` for fast dev) |
| `node gugugaga/gugugaga.mjs pack`         | Package `dist/咕咕嘎嘎.app` and verify hidden launch (`--quick` supported)  |
| `node gugugaga/gugugaga.mjs dev`          | Build and launch a visible window for interactive use                       |
| `node gugugaga/gugugaga.mjs shot out.png` | Hidden launch, capture screenshot with temp config, exit                    |
| `node gugugaga/gugugaga.mjs smoke [name]` | Run hidden end-to-end smoke flows                                           |
| `node gugugaga/gugugaga.mjs memory`       | Measure live process memory against budgets                                 |
| `node gugugaga/gugugaga.mjs check`        | Run harness, `oxfmt`, `oxlint`, and `cargo fmt --check`                     |

## Built-in CLI

GuguGaga exposes a local CLI (`gugugaga`) for scripting and agent workflows:

```bash
gugugaga status
gugugaga repo list
gugugaga worktree list
gugugaga worktree create feat --base-branch main
gugugaga chat list
gugugaga chat read --id <chat_id>
gugugaga terminal list
gugugaga terminal send --terminal term_1 --text "cargo test" --enter
gugugaga file open --path src/main.rs --line 42
```

## Contributing

Contributions are welcome! Please read [CONTRIBUTING.md](./CONTRIBUTING.md) and ensure `node gugugaga/gugugaga.mjs check` and relevant tests pass before opening a pull request.

## Security

Please see [SECURITY.md](./SECURITY.md) for how to report security vulnerabilities.

## License

GuguGaga is licensed under the [MIT License](./LICENSE). See [THIRD_PARTY_NOTICES.md](./THIRD_PARTY_NOTICES.md) for third-party dependency attributions.
