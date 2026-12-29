# Contributing to GuguGaga

Thanks for helping improve GuguGaga!

## Repository Layout

- `native/gugugaga-kit/` — Shared declarative AppKit controls, TextKit 1 editor core, terminal view, TextMate grammar engine, and PDF/thumbnail utilities. All low-level `unsafe` code belongs here.
- `native/gugugaga-app/src/desk/` — Native desktop UI. Must remain `#![deny(unsafe_code)]`.
- `native/gugugaga-app/src/backend/` — Local backend, Git integration, PTY host, multi-vendor chat drivers, history/usage indexing, and plugin loader.
- `gugugaga/host/` — Offline viewer HTML/assets builder (Mermaid/KaTeX, PDF, media).
- `resources/plugins/` — Bundled data-only themes.
- `gugugaga/` — Unified developer CLI (`node gugugaga/gugugaga.mjs`), packaging, and hidden smoke test harness.

## Local Verification

Always run UI verification and automated tests in hidden background mode (`GUGUGAGA_BACKGROUND_LAUNCH=1`, enabled automatically by `shot`, `smoke`, `memory`, and `pack`) so tests never steal desktop focus or pop up dialogs.

```bash
node gugugaga/gugugaga.mjs setup
node gugugaga/gugugaga.mjs build

# Unit tests & lint
cargo clippy --manifest-path native/gugugaga-kit/Cargo.toml --all-targets -- -D warnings
cargo clippy --manifest-path native/gugugaga-app/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path native/gugugaga-kit/Cargo.toml
cargo test --manifest-path native/gugugaga-app/Cargo.toml

# Screenshot & smoke flows (hidden)
node gugugaga/gugugaga.mjs shot /tmp/gugugaga-shot.png
node gugugaga/gugugaga.mjs smoke 终端 标签 文件

# Formatting, harness & lint check
node gugugaga/gugugaga.mjs check
```

## Coding Guidelines

- Keep `native/gugugaga-app/src/desk/` free of `unsafe`.
- Run external subprocesses via `backend/finish.rs` instead of blocking `Command::output()`.
- Localize UI strings using `self.say("中文", "English")`.
- Never use `--no-verify` to bypass `node gugugaga/gugugaga.mjs check`.
- Do not add tests that touch the user's real clipboard, macOS Keychain, or live provider accounts.
- Update `gugugaga/STATUS.md` when behavior or architecture changes significantly.

## Pull Requests

Keep pull requests focused, explain what changed and how you verified it (attach a screenshot for UI changes), and make sure CI passes.
