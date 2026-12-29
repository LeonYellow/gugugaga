# `gugugaga-kit`

The parts GuguGaga's native interface is made of, on AppKit through `objc2`. It knows nothing of projects, agents or chats; those are in `native/gugugaga-app/src/desk/`. All `unsafe` stays in here.

| File                                  | Owns                                                                                                |
| ------------------------------------- | --------------------------------------------------------------------------------------------------- |
| `boxes.rs`                            | Blocks and frame lines of a terminal, drawn so that they meet across cells                          |
| `element.rs`                          | How a page is described: rows, columns, text, fields, lists, and what happens when they are used    |
| `tree.rs`                             | Compares descriptions, changes only the views that differ, lays them out with `taffy`               |
| `views.rs`, `text.rs`, `menu.rs`      | The view classes, fonts and text, the system's menus                                                |
| `list.rs`                             | Lists of any length, with views only for the rows in sight                                          |
| `markdown.rs`, `prose.rs`             | Markdown taken apart, and shown block by block                                                      |
| `code.rs`, `lines.rs`                 | What each part of code is: for common languages, and for those a grammar teaches                    |
| `grammar/`                            | Grammars for TextMate, with their patterns (Oniguruma), read as VS Code reads them                  |
| `theme.rs`, `ink.rs`                  | The colours of the app, and those of code after a theme for VS Code                                 |
| `editor/`                             | The code editor                                                                                     |
| `rich.rs`, `thumb.rs`, `art.rs`       | Text to read, select and click links in; small versions of pictures; pictures shown again and again |
| `terminal.rs`, `glyphs.rs`, `keys.rs` | A terminal: `alacritty_terminal` keeps the grid, CoreText draws it, input methods work in it        |
| `native.rs`                           | Views too heavy to describe anew, kept by their owner                                               |
| `chrome.rs`, `clipboard.rs`           | The window's buttons and keys, the clipboard                                                        |
| `guard.rs`                            | Turns exceptions of AppKit into errors, which Rust cannot catch by itself                           |
| `drive.rs`, `picture.rs`, `memory.rs` | Tests: real events for a hidden window, pictures of it, and what it takes                           |

## Memory

Two things double or triple what macOS keeps for a window, and are easy to miss:

- The window's colour space has to be sRGB. In the screen's wider one every view with colours takes 8 bytes a pixel.
- A view that draws itself has to clip to its bounds. Otherwise macOS keeps a picture as large as the window.

## Checks

```bash
cargo test
cargo run --release --example gallery -- /tmp/gallery.png [light]   # every control, driven by real events
cargo run --release --example sample -- memory|stress|typing
cargo run --release --example prose -- /tmp/prose.png [light]       # every kind of block, and the memory it takes
cargo run --release --example editor -- /tmp/editor.png [large]     # what keys do in the code editor, or what a large file takes
cargo run --release --example grammar -- time a.json -- a.hs        # what a grammar makes of a file, and how fast
```
