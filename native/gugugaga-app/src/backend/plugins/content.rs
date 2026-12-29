//! Turns the files of installed plugins into what the interface uses: colours, icons, grammars, fonts.

use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

use super::manifest::Manifest;
use super::tree::{self, Sha256};

const LARGEST_THEME: u64 = 256 << 10;
const LARGEST_GRAMMAR: u64 = 1 << 20;
const LARGEST_ICONS: usize = 4 << 20;
const LARGEST_ICON: u64 = 64 << 10;
const LARGEST_TEMPLATE: u64 = 256 << 10;
const MOST_ICONS: usize = 512;
const MOST_RULES: usize = 512;

/// A plugin that is installed and switched on.
#[derive(Clone, Copy)]
pub struct Source<'a> {
    pub folder: &'a Path,
    pub hash: &'a str,
    pub manifest: &'a Manifest,
}

enum Rule {
    /// The first of these that the theme has.
    Like(&'static [&'static str]),
    /// So many percent of the text's colour in the background's.
    Mix(u8),
}
use Rule::{Like, Mix};

/// What stands in for a colour the theme left out. Later ones build on earlier ones.
const DERIVED: [(&str, Rule); 33] = [
    ("--editor-surface", Like(&["--background"])),
    ("--card", Like(&["--background"])),
    ("--card-foreground", Like(&["--foreground"])),
    ("--popover", Like(&["--card"])),
    ("--popover-foreground", Like(&["--card-foreground"])),
    ("--primary", Like(&["--foreground"])),
    ("--primary-foreground", Like(&["--background"])),
    ("--muted", Like(&["--secondary"])),
    ("--secondary", Like(&["--muted"])),
    ("--muted-foreground", Mix(70)),
    ("--border", Mix(16)),
    ("--floating-border", Like(&["--border"])),
    ("--menu-separator", Like(&["--border"])),
    ("--accent", Mix(12)),
    ("--accent-foreground", Like(&["--foreground"])),
    ("--secondary-foreground", Like(&["--foreground"])),
    ("--input", Like(&["--border"])),
    ("--ring", Like(&["--primary"])),
    ("--sidebar", Mix(8)),
    ("--sidebar-foreground", Like(&["--foreground"])),
    ("--sidebar-primary", Like(&["--primary"])),
    (
        "--sidebar-primary-foreground",
        Like(&["--primary-foreground"]),
    ),
    ("--sidebar-accent", Like(&["--accent"])),
    (
        "--sidebar-accent-foreground",
        Like(&["--accent-foreground"]),
    ),
    ("--sidebar-border", Like(&["--border"])),
    ("--sidebar-ring", Like(&["--ring"])),
    ("--worktree-sidebar", Like(&["--sidebar"])),
    (
        "--worktree-sidebar-foreground",
        Like(&["--sidebar-foreground"]),
    ),
    ("--worktree-sidebar-accent", Like(&["--sidebar-accent"])),
    (
        "--worktree-sidebar-accent-foreground",
        Like(&["--sidebar-accent-foreground"]),
    ),
    ("--worktree-sidebar-border", Like(&["--sidebar-border"])),
    ("--worktree-sidebar-ring", Like(&["--sidebar-ring"])),
    ("--chart-1", Like(&["--primary"])),
];

/// Whether the interface lets a theme set this. It refuses a whole theme for one name it does not know.
fn is_token(name: &str) -> bool {
    const LIST: &str = include_str!("theme-tokens.txt");
    name.starts_with("--") && LIST.contains(&format!("  '{name}'"))
}

fn is_hex(text: &str) -> bool {
    text.strip_prefix('#').is_some_and(|it| {
        matches!(it.len(), 3 | 4 | 6 | 8) && it.chars().all(|it| it.is_ascii_hexdigit())
    })
}

/// Colours end up in style sheets, so nothing else may.
fn is_color(text: &str) -> bool {
    const NOT_COLORS: [&str; 8] = [
        "transparent",
        "currentcolor",
        "inherit",
        "initial",
        "unset",
        "revert",
        "revert-layer",
        "none",
    ];
    const FUNCTIONS: [&str; 10] = [
        "rgb",
        "rgba",
        "hsl",
        "hsla",
        "hwb",
        "lab",
        "lch",
        "oklab",
        "oklch",
        "color-mix",
    ];
    let text = text.trim().to_lowercase();
    if text.len() > 64 || NOT_COLORS.contains(&text.as_str()) {
        return false;
    }
    let called = text.strip_suffix(')').and_then(|it| it.split_once('('));
    let function = called.is_some_and(|(name, inside)| {
        let rest = ["deg", "turn", "rad"]
            .iter()
            .fold(inside.to_owned(), |rest, unit| rest.replace(unit, ""));
        FUNCTIONS[..9].contains(&name)
            && rest
                .chars()
                .all(|it| it.is_ascii_digit() || ".,%/ +-".contains(it))
    });
    let word = (3..=20).contains(&text.len()) && text.chars().all(|it| it.is_ascii_lowercase());
    is_hex(&text) || function || word
}

fn colors(theme: &Value) -> Result<Map<String, Value>, String> {
    let mut tokens = Map::new();
    for (name, value) in theme["tokens"].as_object().into_iter().flatten() {
        if !is_token(name) {
            continue;
        }
        let value = value.as_str().unwrap_or_default();
        // The one line a theme can take away.
        let gone = name == "--chat-inline-code-border" && value.trim() == "transparent";
        if !gone && !is_color(value) {
            return Err(format!("{name} must be a color value"));
        }
        tokens.insert(name.clone(), json!(value));
    }
    let text = |tokens: &Map<String, Value>, name: &str| {
        let value = tokens.get(name).and_then(Value::as_str);
        value.map(ToOwned::to_owned)
    };
    let (Some(back), Some(fore)) = (text(&tokens, "--background"), text(&tokens, "--foreground"))
    else {
        return Err("must define --background and --foreground".into());
    };
    for (name, rule) in &DERIVED {
        if tokens.contains_key(*name) {
            continue;
        }
        let value = match rule {
            Mix(percent) => Some(format!("color-mix(in srgb, {fore} {percent}%, {back})")),
            Like(others) => others.iter().find_map(|it| text(&tokens, it)),
        };
        if let Some(value) = value {
            tokens.insert((*name).into(), json!(value));
        }
    }
    Ok(tokens)
}

/// Code colours in VS Code's form. A rule that makes no sense is left out.
fn rules(theme: &Value) -> Vec<Value> {
    let is_scope = |it: &Value| it.as_str().is_some_and(|it| (1..=512).contains(&it.len()));
    let all = theme["tokenColors"].as_array().into_iter().flatten();
    all.take(MOST_RULES)
        .filter_map(|rule| {
            let (scope, given) = (&rule["scope"], rule["settings"].as_object()?);
            let list = scope.as_array();
            let several =
                list.is_some_and(|it| (1..=64).contains(&it.len()) && it.iter().all(is_scope));
            if !several && !is_scope(scope) {
                return None;
            }
            let mut settings = Map::new();
            if let Some(color) = given.get("foreground") {
                color.as_str().filter(|it| is_hex(it))?;
                settings.insert("foreground".into(), color.clone());
            }
            if let Some(style) = given.get("fontStyle") {
                let known =
                    |it: &str| matches!(it, "italic" | "bold" | "underline" | "strikethrough");
                let text = style.as_str()?;
                (text.is_empty() || text.split(' ').all(known)).then_some(())?;
                settings.insert("fontStyle".into(), style.clone());
            }
            Some(json!({ "scope": scope, "settings": settings }))
        })
        .collect()
}

fn revision(parts: &[&[u8]]) -> String {
    let hash = parts.iter().fold(Sha256::new(), |hash, it| hash.add(it));
    hash.hex()[..32].to_owned()
}

/// The address of a picture, film or font of an installed plugin; see [`file`].
pub fn address(key: &str, hash: &str, place: &str) -> String {
    format!("gugugaga-plugin-image://installed/{key}/{hash}/{place}")
}

impl Source<'_> {
    fn id(&self, item: &Value) -> String {
        let id = item["id"].as_str().unwrap_or_default();
        format!("plugin:{}/{id}", self.manifest.key)
    }

    fn text(&self, item: &Value, name: &str, most: u64) -> Result<String, String> {
        tree::text(self.folder, item[name].as_str().unwrap_or_default(), most)
    }

    fn parsed(&self, item: &Value, most: u64) -> Result<(Value, String), String> {
        let text = self.text(item, "path", most)?;
        let value = serde_json::from_str(&text)
            .map_err(|error| format!("{}: {error}", item["path"].as_str().unwrap_or_default()))?;
        Ok((value, text))
    }

    fn signed(&self, mut entry: Value, item: &Value, revision: String) -> Value {
        entry["id"] = json!(self.id(item));
        entry["revision"] = json!(revision);
        entry["pluginKey"] = json!(self.manifest.key);
        entry["pluginName"] = self.manifest.value["name"].clone();
        entry["label"] = item["title"].clone();
        entry
    }

    pub fn themes(&self) -> Result<Vec<Value>, String> {
        let each = |(at, item): (usize, &Value)| {
            let (theme, text) = self.parsed(item, LARGEST_THEME)?;
            let base = theme["base"].as_str().unwrap_or_default();
            if !matches!(base, "light" | "dark") {
                return Err("base must be light or dark".into());
            }
            let mut entry = json!({ "base": base, "tokens": colors(&theme)? });
            let rules = rules(&theme);
            if !rules.is_empty() {
                entry["tokenColors"] = json!(rules);
            }
            let mut entry = self.signed(entry, item, revision(&[text.as_bytes()]));
            let back = &theme["background"];
            if back["path"].is_string() {
                let place = |end: &str| {
                    json!(address(
                        &self.manifest.key,
                        self.hash,
                        &format!("theme-{at}{end}")
                    ))
                };
                let mut shown = json!({ "url": place("") });
                if back["videoPath"].is_string() {
                    shown["videoUrl"] = place("-video");
                }
                for name in ["opacity", "size", "position"] {
                    if !back[name].is_null() {
                        shown[name] = back[name].clone();
                    }
                }
                entry["background"] = shown;
            }
            Ok(entry)
        };
        self.manifest
            .adds("themes")
            .iter()
            .enumerate()
            .map(each)
            .collect()
    }

    pub fn terminal_themes(&self) -> Result<Vec<Value>, String> {
        const NAMES: [&str; 23] = [
            "foreground",
            "background",
            "cursor",
            "cursorAccent",
            "selectionBackground",
            "selectionForeground",
            "black",
            "red",
            "green",
            "yellow",
            "blue",
            "magenta",
            "cyan",
            "white",
            "brightBlack",
            "brightRed",
            "brightGreen",
            "brightYellow",
            "brightBlue",
            "brightMagenta",
            "brightCyan",
            "brightWhite",
            "bold",
        ];
        let each = |item: &Value| {
            let (theme, text) = self.parsed(item, LARGEST_THEME)?;
            let mut shades = Map::new();
            for name in NAMES {
                let Some(color) = theme["terminal"][name].as_str() else {
                    continue;
                };
                let digits = color.trim().trim_start_matches('#').to_lowercase();
                let digits = if digits.len() == 3 {
                    digits.chars().flat_map(|it| [it, it]).collect()
                } else {
                    digits
                };
                if digits.len() != 6 || !is_hex(&format!("#{digits}")) {
                    return Err(format!("{name} must be a hex color"));
                }
                shades.insert(name.into(), json!(format!("#{digits}")));
            }
            let ansi = NAMES[6..22].iter().any(|it| shades.contains_key(*it));
            if !ansi || !shades.contains_key("background") || !shades.contains_key("foreground") {
                return Err("a terminal theme needs background, foreground and ANSI colors".into());
            }
            let mode = theme["mode"]
                .as_str()
                .filter(|it| matches!(*it, "dark" | "light"));
            let entry = json!({ "mode": mode.unwrap_or("unknown"), "terminal": shades });
            Ok(self.signed(entry, item, revision(&[text.as_bytes()])))
        };
        self.manifest
            .adds("terminalThemes")
            .iter()
            .map(each)
            .collect()
    }

    pub fn icon_themes(&self) -> Result<Vec<Value>, String> {
        let each = |item: &Value| {
            let (theme, text) = self.parsed(item, LARGEST_THEME)?;
            if theme["schemaVersion"] != 1 {
                return Err("icon theme has an unknown format".into());
            }
            Ok(json!({
                "id": self.id(item), "pluginKey": self.manifest.key, "label": item["title"],
                "revision": revision(&[self.hash.as_bytes(), b"\0", text.as_bytes()]),
            }))
        };
        self.manifest.adds("iconThemes").iter().map(each).collect()
    }

    /// One icon theme with all its pictures, each once.
    pub fn icons(&self, id: &str) -> Option<Result<Value, String>> {
        let item = self.manifest.adds("iconThemes").iter();
        let item = item.clone().find(|it| self.id(it) == id)?;
        Some(self.read_icons(id, item))
    }

    fn read_icons(&self, id: &str, item: &Value) -> Result<Value, String> {
        const MAPS: [&str; 5] = [
            "icons",
            "fileNames",
            "fileExtensions",
            "folderNames",
            "folderNamesExpanded",
        ];
        let (theme, text) = self.parsed(item, LARGEST_THEME)?;
        let mut names: Vec<&str> = Vec::new();
        let mut pictures: Vec<String> = Vec::new();
        let mut size = 0;
        let mut shown = json!({
            "id": id, "pluginKey": self.manifest.key, "label": item["title"],
            "revision": revision(&[self.hash.as_bytes(), b"\0", text.as_bytes()]),
        });
        for map in MAPS {
            let mut places = Map::new();
            for (name, file) in theme[map].as_object().into_iter().flatten() {
                let known = ["file", "folder", "folder-open"].contains(&name.as_str());
                if map == "icons" && !known {
                    continue;
                }
                let file = file.as_str().unwrap_or_default();
                let at = match names.iter().position(|it| *it == file) {
                    Some(at) => at,
                    None => {
                        let svg = tree::text(self.folder, file, LARGEST_ICON)?;
                        let start = svg.trim_start();
                        size += svg.len();
                        if !(start.starts_with("<svg") || start.starts_with("<?xml"))
                            || svg.contains("<!DOCTYPE")
                            || svg.contains("<!ENTITY")
                        {
                            return Err(format!("{file}: not a single SVG document"));
                        }
                        if names.len() >= MOST_ICONS || size > LARGEST_ICONS {
                            return Err("the icon theme holds too many pictures".into());
                        }
                        names.push(file);
                        pictures.push(svg);
                        names.len() - 1
                    }
                };
                places.insert(name.to_lowercase(), json!(at));
            }
            shown[map] = Value::Object(places);
        }
        shown["svgs"] = json!(pictures);
        Ok(shown)
    }

    pub fn syntaxes(&self) -> Result<Vec<Value>, String> {
        let lower = |list: &Value| -> Value {
            let all = list.as_array().into_iter().flatten();
            all.filter_map(|it| Some(json!(it.as_str()?.to_lowercase())))
                .collect()
        };
        let each = |item: &Value| {
            let (grammar, text) = self.parsed(item, LARGEST_GRAMMAR)?;
            if grammar["scopeName"] != item["scopeName"] || !grammar["patterns"].is_array() {
                return Err(format!("syntax {}: not its grammar", self.id(item)));
            }
            let beside = self.beside(item)?;
            Ok(json!({
                "id": self.id(item), "pluginKey": self.manifest.key, "label": item["title"],
                "extensions": lower(&item["extensions"]), "filenames": lower(&item["filenames"]),
                "revision": revision(&[text.as_bytes(), b"\0", beside.as_bytes()]),
            }))
        };
        self.manifest.adds("syntaxes").iter().map(each).collect()
    }

    /// Brackets and comment marks of a language.
    fn beside(&self, item: &Value) -> Result<String, String> {
        if item["configuration"].is_string() {
            self.text(item, "configuration", LARGEST_ICON)
        } else {
            Ok("{}".into())
        }
    }

    /// A language's grammar first, then the plugin's others, which it may refer to.
    pub fn grammar(&self, id: &str) -> Option<Result<Value, String>> {
        let all = self.manifest.adds("syntaxes");
        let item = all.iter().find(|it| self.id(it) == id)?;
        let read = || {
            let (own, text) = self.parsed(item, LARGEST_GRAMMAR)?;
            let mut grammars = vec![own];
            for other in all.iter().filter(|it| self.id(it) != id) {
                grammars.push(self.parsed(other, LARGEST_GRAMMAR)?.0);
            }
            let beside = self.beside(item)?;
            let configuration: Value =
                serde_json::from_str(&beside).map_err(|error| error.to_string())?;
            Ok(json!({
                "id": id, "revision": revision(&[text.as_bytes(), b"\0", beside.as_bytes()]),
                "scopeName": item["scopeName"], "grammars": grammars, "configuration": configuration,
            }))
        };
        Some(read())
    }

    pub fn template(&self, id: &str) -> Option<Result<String, String>> {
        let all = self.manifest.adds("newFiles").iter();
        let item = all.clone().find(|it| it["id"] == id)?;
        Some(if item["template"].is_string() {
            self.text(item, "template", LARGEST_TEMPLATE)
        } else {
            Ok(String::new())
        })
    }

    /// The file behind [`address`]: `cover`, `theme-0`, `theme-0-video`, `font-0-1`…
    pub fn file(&self, place: &str) -> Option<PathBuf> {
        let manifest = &self.manifest.value;
        let mut parts = place.split('-');
        let (kind, at, last) = (parts.next()?, parts.next(), parts.next());
        let number = |it: Option<&str>| it.and_then(|it| it.parse::<usize>().ok());
        let named = match (kind, number(at)) {
            ("icon", _) => manifest["icon"]
                .as_str()
                .or_else(|| manifest["icon"]["path"].as_str())
                .map(ToOwned::to_owned),
            ("cover", _) => manifest["cover"]["path"].as_str().map(ToOwned::to_owned),
            ("screenshot", Some(at)) => manifest["screenshots"][at]["path"]
                .as_str()
                .map(ToOwned::to_owned),
            ("font", Some(at)) => {
                let faces = &self.manifest.adds("fonts").get(at)?["faces"];
                faces[number(last)?]["path"].as_str().map(ToOwned::to_owned)
            }
            ("theme", Some(at)) => {
                let item = self.manifest.adds("themes").get(at)?;
                let (theme, _) = self.parsed(item, LARGEST_THEME).ok()?;
                let name = if last.is_some() { "videoPath" } else { "path" };
                theme["background"][name].as_str().map(ToOwned::to_owned)
            }
            _ => None,
        };
        tree::inside(self.folder, &named?)
    }

    /// Why something it adds cannot be used, if so.
    pub fn problem(&self) -> Option<String> {
        self.themes()
            .err()
            .or_else(|| self.terminal_themes().err())
            .or_else(|| self.icon_themes().err())
            .or_else(|| self.syntaxes().err())
    }

    /// Colours to draw its themes with before it is installed.
    pub fn preview(&self) -> Vec<Value> {
        let Ok(themes) = self.themes() else {
            return Vec::new();
        };
        let shown = themes.iter().filter_map(|theme| {
            let color = |names: &[&str]| {
                let mut found = names.iter().filter_map(|it| theme["tokens"][*it].as_str());
                let hex = |it: &&str| is_hex(it) && it.len() == 7;
                found.find(hex).map(ToOwned::to_owned)
            };
            let back = color(&["--background"])?;
            Some(json!({
                "label": theme["label"], "base": theme["base"], "background": back,
                "foreground": color(&["--foreground"])?,
                "accent": color(&["--primary", "--foreground"])?,
                "surface": color(&["--sidebar", "--card", "--popover", "--background"])?,
            }))
        });
        shown.take(4).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gugugaga_kit::grammar::Grammar;

    #[test]
    fn accepts_nothing_but_colors() {
        for color in [
            "#abc",
            "#A1B2C3",
            "rgb(1 2 3 / 50%)",
            "hsl(20deg, 1%, 2%)",
            "tomato",
        ] {
            assert!(is_color(color), "{color}");
        }
        for other in [
            "red;background:url(x)",
            "var(--x)",
            "url(https://x)",
            "transparent",
            "#12",
            "calc(1px)",
            "rgb(var(--x))",
        ] {
            assert!(!is_color(other), "{other}");
        }
        assert!(is_token("--background") && !is_token("--secret") && !is_token("background"));
    }

    #[test]
    fn fills_in_what_a_theme_leaves_out() {
        let theme = json!({ "tokens": { "--background": "#000000", "--foreground": "#ffffff", "--x": "#111111" } });
        let colors = colors(&theme).unwrap();
        assert_eq!(
            colors["--border"],
            "color-mix(in srgb, #ffffff 16%, #000000)"
        );
        assert_eq!(colors["--worktree-sidebar-border"], colors["--border"]);
        assert!(!colors.contains_key("--x") && !colors.contains_key("--muted"));
    }

    #[test]
    fn reads_every_plugin_that_comes_with_the_app() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../gugugaga/plugins");
        let mut count = 0;
        for folder in std::fs::read_dir(root)
            .unwrap()
            .flatten()
            .map(|it| it.path())
        {
            let (manifest, _) = Manifest::open(&folder, None).unwrap();
            assert_eq!(manifest.unsupported(), None, "{}", manifest.key);
            let source = Source {
                folder: &folder,
                hash: "",
                manifest: &manifest,
            };
            assert_eq!(source.problem(), None, "{}", manifest.key);
            for theme in source.icon_themes().unwrap() {
                let shown = source
                    .icons(theme["id"].as_str().unwrap())
                    .unwrap()
                    .unwrap();
                assert!(!shown["svgs"].as_array().unwrap().is_empty());
            }
            for syntax in source.syntaxes().unwrap() {
                let id = syntax["id"].as_str().unwrap();
                let found = source.grammar(id).unwrap().unwrap();
                let grammar = Grammar::new(found["grammars"].as_array().unwrap()).unwrap();
                assert_eq!(grammar.nonsense(), Vec::<&str>::new(), "{id}");
            }
            count += 1;
        }
        assert!(count > 30);
    }
}
