//! What plugins bring besides colours for the app: grammars for more languages, and pictures for files.

use gugugaga_kit::code::{self, Lesson, Offer};
use gugugaga_kit::element::*;
use gugugaga_kit::grammar::Grammar;
use gugugaga_kit::menu::Art;
use gugugaga_kit::theme::Theme;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::rc::Rc;

use super::home::split;
use super::Desk;
use crate::backend::Backend;
use crate::UserEvent;

/// Pictures for files and folders, by their names. Where there is none, a symbol of the system's stands
/// in.
#[derive(Default)]
pub struct FileIcons {
    arts: Vec<Option<Art>>,
    file: Option<usize>,
    folder: Option<usize>,
    open_folder: Option<usize>,
    files: HashMap<String, usize>,
    endings: HashMap<String, usize>,
    folders: HashMap<String, usize>,
    open_folders: HashMap<String, usize>,
}

/// Whether a picture only consists of shapes. It never has a reason to name anything outside of itself.
fn is_harmless(svg: &str) -> bool {
    let text = svg.to_lowercase();
    let mut names = text.match_indices("href=").map(|it| &text[it.0 + 5..]);
    ![
        "<script",
        "<image",
        "<foreignobject",
        "<iframe",
        "javascript:",
    ]
    .iter()
    .any(|it| text.contains(it))
        && names.all(|it| it.trim_start_matches(['"', '\'']).starts_with('#'))
        && !text.match_indices("url(").any(|(at, it)| {
            let inside = text[at + it.len()..].trim_start_matches([' ', '"', '\'']);
            !inside.starts_with('#')
        })
}

/// Whether it has no colours of its own, and so takes that of the words beside it.
fn is_plain(svg: &str) -> bool {
    let text = svg.to_lowercase();
    ["fill", "stroke", "stop-color"].iter().all(|name| {
        let mut values = text.match_indices(name).filter_map(|(at, _)| {
            let rest = text[at + name.len()..].trim_start();
            let rest = rest.strip_prefix([':', '='])?;
            let rest = rest.trim_start_matches([' ', '"', '\'']);
            rest.split(['"', '\'', ';', ' ', '>']).next()
        });
        values.all(|it| matches!(it, "currentcolor" | "none" | "transparent"))
    })
}

impl FileIcons {
    fn read(theme: &Value) -> Self {
        let art = |svg: &Value| {
            let svg = svg.as_str().filter(|it| is_harmless(it))?;
            Some(Art {
                data: Rc::new(svg.as_bytes().to_vec()),
                plain: is_plain(svg),
            })
        };
        let arts: Vec<Option<Art>> = theme["svgs"]
            .as_array()
            .into_iter()
            .flatten()
            .map(art)
            .collect();
        let at = |it: &Value| {
            let at = it.as_u64()? as usize;
            arts.get(at)?.as_ref().map(|_| at)
        };
        let map = |name: &str| {
            let all = theme[name].as_object().into_iter().flatten();
            all.filter_map(|it| Some((it.0.clone(), at(it.1)?)))
                .collect()
        };
        Self {
            file: at(&theme["icons"]["file"]),
            folder: at(&theme["icons"]["folder"]),
            open_folder: at(&theme["icons"]["folder-open"]),
            files: map("fileNames"),
            endings: map("fileExtensions"),
            folders: map("folderNames"),
            open_folders: map("folderNamesExpanded"),
            arts,
        }
    }

    /// By its whole name, then by the longest ending, and else what stands for any file.
    fn of_file(&self, path: &str) -> Option<&Art> {
        let name = split(path).1.to_lowercase();
        let ending = || {
            let mut endings = name.match_indices('.').map(|it| &name[it.0 + 1..]);
            endings.find_map(|it| self.endings.get(it))
        };
        let at = self
            .files
            .get(&name)
            .or_else(ending)
            .or(self.file.as_ref())?;
        self.arts[*at].as_ref()
    }

    fn of_folder(&self, path: &str, open: bool) -> Option<&Art> {
        let name = split(path).1.to_lowercase();
        let opened = || self.open_folders.get(&name).or(self.open_folder.as_ref());
        let at = open.then(opened).flatten();
        let at = at
            .or_else(|| self.folders.get(&name))
            .or(self.folder.as_ref())?;
        self.arts[*at].as_ref()
    }

    /// The sign of a file, in a room that is as wide for all of them.
    pub fn file(&self, theme: &Theme, path: &str, size: f64) -> Element {
        self.drawn(theme, self.of_file(path), file_sign(split(path).1), size)
    }

    pub fn folder(&self, theme: &Theme, path: &str, open: bool, size: f64) -> Element {
        let usual = if open { "folder.fill" } else { "folder" };
        self.drawn(theme, self.of_folder(path, open), usual, size)
    }

    fn drawn(&self, theme: &Theme, art: Option<&Art>, usual: &str, size: f64) -> Element {
        let sign = match art {
            Some(art) => {
                let made = picture("file", Rc::clone(&art.data), size + 3.0);
                if art.plain {
                    made.tint(theme.muted_foreground)
                } else {
                    made
                }
            }
            None => icon(usual, size, theme.muted_foreground),
        };
        row([sign]).justify(Align::Center).width(size + 4.0)
    }
}

/// The symbol of a file.
fn file_sign(name: &str) -> &'static str {
    let name = name.to_lowercase();
    match name.as_str() {
        "package.json" | "package-lock.json" | "pnpm-lock.yaml" | "yarn.lock" | "bun.lock"
        | "cargo.toml" | "cargo.lock" | "go.mod" | "go.sum" | "gemfile" | "pyproject.toml"
        | "requirements.txt" | "pom.xml" => return "shippingbox",
        "license" | "copying" | "notice" => return "signature",
        _ => {}
    }
    let ending = name.rsplit_once('.').map_or("", |it| it.1);
    match ending {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "ico" | "avif" | "svg" | "heic" | "bmp"
        | "tiff" | "psd" => "photo",
        "mp4" | "mov" | "webm" | "mkv" | "m4v" | "avi" => "film",
        "mp3" | "wav" | "m4a" | "ogg" | "flac" | "aac" => "waveform",
        "zip" | "gz" | "tar" | "tgz" | "xz" | "7z" | "dmg" | "bz2" | "rar" => "archivebox",
        "csv" | "tsv" | "xls" | "xlsx" | "ods" => "tablecells",
        "db" | "sqlite" | "sqlite3" | "sql" | "duckdb" | "prisma" => "cylinder.split.1x2",
        "ttf" | "otf" | "woff" | "woff2" | "eot" => "textformat",
        "pem" | "key" | "crt" | "cer" | "pub" | "gpg" | "p12" => "key",
        "lock" => "lock",
        "diff" | "patch" => "plus.forwardslash.minus",
        "obj" | "stl" | "glb" | "gltf" | "fbx" | "blend" => "cube",
        "md" | "mdx" | "txt" | "markdown" | "rtf" | "pdf" | "docx" | "log" | "rst" => "doc.text",
        "json" | "yml" | "yaml" | "toml" | "ini" | "env" | "conf" => "gearshape",
        "sh" | "zsh" | "bash" | "fish" => "terminal",
        "" => "doc",
        _ => "chevron.left.forwardslash.chevron.right",
    }
}

/// Reads the grammar of a language and makes it ready.
fn lesson(backend: &Backend, id: &str) -> Option<Lesson> {
    let found = backend.request("plugins:loadSyntax", json!(id));
    let found = found
        .map_err(|error| eprintln!("[desk] {id}: {error}"))
        .ok()?;
    let comment = &found["configuration"]["comments"]["lineComment"];
    // Newer ones can say how it is set in, too.
    let comment = comment.as_str().or_else(|| comment["comment"].as_str());
    Some(Lesson {
        grammar: Grammar::new(found["grammars"].as_array()?)?,
        comment: comment.filter(|it| !it.is_empty()).map(Into::into),
    })
}

fn offer(value: &Value) -> Option<Offer> {
    let text = |name: &str| value[name].as_str().map(ToOwned::to_owned);
    let list = |name: &str| {
        let all = value[name].as_array().into_iter().flatten();
        all.filter_map(|it| Some(it.as_str()?.to_owned())).collect()
    };
    Some(Offer {
        id: text("id")?,
        revision: text("revision")?,
        title: text("label").unwrap_or_default(),
        endings: list("extensions"),
        names: list("filenames"),
    })
}

impl Desk {
    /// Looks what plugins bring, at the beginning and whenever they changed.
    pub(super) fn look_what_was_brought(&mut self) {
        let (what, all) = ("languages".to_owned(), "plugins:listSyntaxes");
        self.ask_anew(what, all, Value::Null, |desk, all| {
            let all = all.unwrap_or_default();
            let offers = all.as_array().into_iter().flatten().filter_map(offer);
            let (backend, proxy) = (desk.backend.clone(), desk.proxy.clone());
            let ask = move |id: &str| {
                let (backend, proxy, id) = (backend.clone(), proxy.clone(), id.to_owned());
                std::thread::spawn(move || {
                    code::teach(&id, lesson(&backend, &id));
                    let news = move |desk: &mut Self| desk.read_language_again(Some(&id));
                    let _ = proxy.send_event(UserEvent::Desk(Box::new(news)));
                });
            };
            if code::offer(offers.collect(), ask) {
                desk.read_language_again(None);
            }
        });
        self.load_file_icons();
    }

    /// Files in a language that was just learned are shown in its colours. With none it may be any.
    fn read_language_again(&mut self, id: Option<&str>) {
        self.speak_again(id);
        self.color_differences_again(id);
    }

    pub(super) fn load_file_icons(&mut self) {
        let chosen = self.settings["pluginIconTheme"]
            .as_str()
            .map(ToOwned::to_owned);
        let Some(chosen) = chosen else {
            self.icons = Rc::default();
            return;
        };
        let (what, load) = ("file icons".to_owned(), "plugins:loadIconTheme");
        self.ask_anew(what, load, json!(chosen.clone()), move |desk, theme| {
            if desk.settings["pluginIconTheme"] == chosen.as_str() {
                desk.icons = Rc::new(FileIcons::read(&theme.unwrap_or_default()));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_picture_of_a_file() {
        let icons = FileIcons::read(&json!({
            "svgs": ["<svg>0</svg>", "<svg>1</svg>", "<svg>2</svg>", "<svg>3</svg>",
                "<svg>4</svg>", "<svg><script/></svg>"],
            "icons": { "file": 0, "folder": 1, "folder-open": 2 },
            "fileNames": { "package.json": 3, "bad": 5 },
            "fileExtensions": { "ts": 3, "d.ts": 4, "gz": 1, "json": 4 },
            "folderNames": { "src": 3 },
            "folderNamesExpanded": {},
        }));
        let is = |art: Option<&Art>, number: &str| {
            let text = art.map(|it| String::from_utf8_lossy(&it.data).into_owned());
            assert_eq!(text, Some(format!("<svg>{number}</svg>")));
        };
        is(icons.of_file("a/package.json"), "3");
        is(icons.of_file("a/B.JSON"), "4");
        is(icons.of_file("a/x.d.ts"), "4");
        is(icons.of_file("a/x.test.ts"), "3");
        is(icons.of_file("x.tar.gz"), "1");
        is(icons.of_file("x"), "0");
        is(icons.of_file("bad"), "0");
        is(icons.of_folder("a/src", false), "3");
        is(icons.of_folder("a/src", true), "2");
        is(icons.of_folder("a/other", false), "1");
        assert!(FileIcons::default().of_file("a.ts").is_none());
    }

    #[test]
    fn takes_only_shapes() {
        assert!(is_harmless(
            r##"<svg><path fill="url(#a)"/><use href="#b"/></svg>"##
        ));
        for bad in [
            "<svg><script>x</script></svg>",
            "<svg><image href=\"#a\"/></svg>",
            "<svg><use xlink:href=\"https://x\"/></svg>",
            "<svg><path style=\"fill:url( 'http://x')\"/></svg>",
        ] {
            assert!(!is_harmless(bad), "{bad}");
        }
        assert!(is_plain(
            r#"<svg fill="none"><path stroke="currentColor"/></svg>"#
        ));
        assert!(!is_plain(
            r##"<svg><path fill="#fff" stroke="currentColor"/></svg>"##
        ));
        assert!(!is_plain("<svg><path style=\"fill: red\"/></svg>"));
    }
}
