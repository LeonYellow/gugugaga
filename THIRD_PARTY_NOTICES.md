# Third-Party Notices

GuguGaga incorporates and builds upon open-source software and assets under their respective licenses.

## Bundled Web / Offline Viewer Assets (`gugugaga/host/` & `package.json`)

- **KaTeX** — Fast math typesetting for offline Markdown rendering
  - License: MIT (`https://github.com/KaTeX/KaTeX`)
- **Pele** — Offline Mermaid diagram rendering bundle
  - License: MIT

## Bundled Theme Plugins (`resources/plugins/launch/`)

- **`leonyellow.gugugaga-github-vscode-theme`** — GitHub VS Code Theme definitions (adapted as data-only GuguGaga theme plugin)
  - License: MIT (GitHub Inc.)
- **`leonyellow.gugugaga-vscode-default-themes`** — VS Code Default Theme definitions (adapted as data-only GuguGaga theme plugin)
  - License: MIT (Microsoft Corporation)

## Rust Dependencies (`native/Cargo.toml`)

Full transitive dependency metadata is pinned in `native/Cargo.lock` across `gugugaga-core`, `gugugaga-kit`, and `gugugaga-app`. Major direct crates include:

- **objc2**, **objc2-app-kit**, **objc2-foundation**, **objc2-core-graphics**, **objc2-core-text**, **objc2-web-kit**, **block2**, **dispatch2** — MIT
- **tao**, **muda**, **dpi**, **keyboard-types**, **raw-window-handle** — Apache-2.0 / MIT
- **alacritty_terminal**, **vte**, **rustix**, **rustix-openpty** — Apache-2.0 / MIT
- **pulldown-cmark**, **similar**, **ignore**, **globset**, **grep-searcher**, **grep-regex**, **grep-matcher**, **bstr** — MIT / Unlicense
- **taffy**, **serde**, **serde_json**, **url**, **base64**, **png**, **notify**, **walkdir**, **encoding_rs**, **unicode-segmentation**, **unicode-width**, **libc** — MIT / Apache-2.0
