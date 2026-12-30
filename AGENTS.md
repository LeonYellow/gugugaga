<!-- gugugaga:start -->

# GuguGaga

GuguGaga is a pure Rust native AI development environment for macOS (AppKit) and Windows x64 (WebView2 surface + ConPTY), structured as a Cargo workspace (`native/Cargo.toml`, zero Electron). `native/gugugaga-core/` holds pure-Rust core logic (`#![forbid(unsafe_code)]`: document buffer, LSP codec, symbols, pricing, wire). `native/gugugaga-kit/` provides the declarative native UI kit (macOS AppKit / TextKit 1 and Windows WebView2 surface), terminal view, and TextMate grammar engine (low-level `unsafe` stays here). `native/gugugaga-app/` contains the desktop UI (`src/desk/`, `#![deny(unsafe_code)]`), standalone PTY/ConPTY terminal host, CLI (`gugugaga`), and local backend (`src/backend/`). `gugugaga/host/` builds the Windows WebView2 surface script (`surface.html`/`surface.js`) and offline viewer assets (Mermaid/KaTeX/PDF/Media).

## Start & Finish

1. Read `gugugaga/STATUS.md` first for current state, conventions, and gotchas.
2. Verify changes before finishing. For UI edits, capture and inspect a hidden screenshot via `shot`.
3. Update `gugugaga/STATUS.md` when state or conventions change.

## Commands

Use `node gugugaga/gugugaga.mjs <command>`. `setup` installs pinned Node/pnpm inside `.git/gugugaga-tools`; do not modify system versions or call system `pnpm` directly.

| Command                               | Purpose                                                                    |
| ------------------------------------- | -------------------------------------------------------------------------- |
| `setup`                               | Install pinned Node/pnpm and viewer dependencies                           |
| `build [--quick]`                     | Build offline viewer assets and native Rust binary                         |
| `shot out.png [--do=<step>] [--tree]` | Hidden launch with temp profile, capture screenshot, exit                  |
| `smoke` / `memory`                    | Run hidden end-to-end smoke flows or verify memory budgets                 |
| `check`                               | Pre-commit checks (harness, `oxfmt`, `oxlint`, `cargo fmt`)                |
| `exec <cmd>`                          | Run any command with the pinned toolchain                                  |
| `dev`                                 | Build and launch a visible window (only when asked by user)                |
| `pack` / `repack` / `clean`           | Package `dist/咕咕嘎嘎.app` (macOS) or `dist/GuguGaga-win64.zip` (Windows) |
| `harness`                             | Regenerate AI tool pointer files (`CLAUDE.md`, `GEMINI.md`)                |
| `doctor`                              | Inspect local environment                                                  |

## Rules

- Ask before committing, pushing, or repackaging releases.
- Use `GuguGaga` / `gugugaga` / `GUGUGAGA_` naming consistently across code, UI, configs, and scripts.
- Always run tests and screenshots hidden in the background (`GUGUGAGA_BACKGROUND_LAUNCH=1`); never steal desktop focus or pop up dialogs.
- Do not store GuguGaga credentials in macOS Keychain or add tests that touch the user's real clipboard or live provider accounts.
- Run only relevant unit tests and smoke flows; fix failures instead of using `--no-verify`.
- Localize UI strings with `self.say("中文", "English")`. Keep `src/desk/` free of `unsafe`.

## Skills

If your tool does not auto-load skills, read the file directly:

- `.agents/skills/gugugaga-change/SKILL.md`: Guide for editing, verifying, and handing off changes in GuguGaga.

<!-- gugugaga:end -->
