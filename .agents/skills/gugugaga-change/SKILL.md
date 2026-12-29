---
name: gugugaga-change
description: Guide for making changes, fixing bugs, and adding features in GuguGaga (where code lives, how to verify hidden, and how to hand off).
---

# Changing GuguGaga

## 1. Where Code Lives

1. **Plugins**: Data-only themes, icon themes, and TextMate grammars. Bundled defaults live in `resources/plugins/launch/`.
2. **Core Crate** `native/gugugaga-core/`: Pure-Rust `#![forbid(unsafe_code)]` logic (document buffer, LSP codec, symbol indexer, pricing, wire helpers).
3. **Native Kit** `native/gugugaga-kit/`: Declarative AppKit controls, TextKit 1 editor core, terminal view, TextMate grammar engine, PDF/thumbnail utilities, and slab allocator (`unsafe` lives here).
4. **Rust Main App** `native/gugugaga-app/`: Native desktop UI (`src/desk/`, `#![deny(unsafe_code)]`), window/menu/dialog management, standalone PTY host, `gugugaga` CLI, and local backend (`src/backend/`).
5. **Offline Viewer Assets** `gugugaga/host/`: Minimal builder for `vendor/render.html` (Mermaid/KaTeX), `vendor/pdf.html`, and `vendor/media.html`. Do not add backend logic here.

## 2. Implementation Notes

- Follow existing local patterns before adding abstractions.
- Localize UI strings with `self.say("中文", "English")`.
- Run external commands via `backend/finish.rs` instead of blocking `Command::output()`.
- Keep edits focused; avoid unrelated refactors or dependency bumps.

## 3. Verification

1. `node gugugaga/gugugaga.mjs build`
2. For UI changes: `node gugugaga/gugugaga.mjs shot /tmp/gugugaga-shot.png` (supports `--do=<step>`, `--tree`, `--log`) and inspect the image with your own eyes.
3. For logic changes: run `cargo test --manifest-path native/Cargo.toml --workspace` and `cargo clippy --manifest-path native/Cargo.toml --workspace --all-targets -- -D warnings`.
4. Run relevant hidden flows: `node gugugaga/gugugaga.mjs smoke <flow>`.
5. `node gugugaga/gugugaga.mjs check`

Fix any failing check rather than skipping it.

## 4. Handoff

Update `gugugaga/STATUS.md` when status or conventions change. Report what changed, what was verified, and ask before committing or pushing.
