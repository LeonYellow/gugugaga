//! What a plugin says about itself: `gugugaga-plugin.json`, checked and with every list filled in.

use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Map, Value};
use std::path::Path;

use super::super::VERSION;
use super::tree::{self, Sha256};

/// Everything a manifest can add. The interface expects each list to be there.
const POINTS: [&str; 17] = [
    "panels",
    "commands",
    "events",
    "hooks",
    "languagePacks",
    "keybindings",
    "vmRecipes",
    "themes",
    "terminalThemes",
    "iconThemes",
    "fonts",
    "syntaxes",
    "customEditors",
    "newFiles",
    "settings",
    "statusBarItems",
    "mcpServers",
];
/// What this app can put to use: content that is only read, never run.
const CONTENT: [&str; 6] = [
    "themes",
    "terminalThemes",
    "iconThemes",
    "fonts",
    "syntaxes",
    "newFiles",
];
/// Names only the app's own plugins may carry.
const RESERVED: [&str; 5] = ["leonyellow", "official", "anthropic", "openai", "github"];
const LARGEST: u64 = 256 << 10;
pub const CODE: &str = "This plugin runs code, which GuguGaga does not support yet.";

/// The plugin format prefix supported by GuguGaga (`gugugaga-plugin.json`, `gugugaga-catalog.json`).
pub fn words() -> &'static [&'static str] {
    &["gugugaga"]
}

pub fn capital(word: &str) -> String {
    let mut letters = word.chars();
    letters
        .next()
        .map(|first| first.to_uppercase().chain(letters).collect())
        .unwrap_or_default()
}

/// A part of a plugin's name: lower case words joined by dashes.
pub fn is_slug(text: &str) -> bool {
    text.len() <= 64
        && !matches!(text, "constructor" | "prototype")
        && text.split('-').all(|part| {
            !part.is_empty()
                && part
                    .chars()
                    .all(|it| it.is_ascii_lowercase() || it.is_ascii_digit())
        })
}

pub fn is_key(key: &str) -> bool {
    key.split_once('.')
        .is_some_and(|(publisher, id)| is_slug(publisher) && is_slug(id))
}

pub fn is_reserved(key: &str) -> bool {
    let (publisher, id) = key.split_once('.').unwrap_or_default();
    publisher.starts_with("gugugaga")
        || RESERVED.contains(&publisher)
        || id.starts_with("gugugaga-")
}

fn numbers(version: &str) -> Option<[u64; 3]> {
    let core = version.split(['-', '+']).next()?;
    let mut parts = core.split('.').map(|it| it.parse().ok());
    let numbers = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(numbers)
}

pub fn is_newer(version: &str, than: &str) -> bool {
    matches!((numbers(version), numbers(than)), (Some(version), Some(than)) if version > than)
}

/// Whether this app is new enough for a plugin made for `minimum`.
pub fn runs(minimum: &str) -> bool {
    matches!((numbers(minimum), numbers(VERSION)), (Some(minimum), Some(own)) if minimum <= own)
}

/// Text for the interface without the characters that could disguise it.
pub fn plain(text: &str) -> String {
    let hidden = |it: &char| {
        it.is_control()
            || matches!(*it as u32, 0x200b..=0x200f | 0x202a..=0x202e | 0x2060..=0x206f | 0xfeff)
    };
    let text: String = text
        .chars()
        .map(|it| if hidden(&it) { ' ' } else { it })
        .collect();
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub struct Manifest {
    pub key: String,
    /// As the interface reads it.
    pub value: Value,
}

impl Manifest {
    /// Reads the manifest of the plugin in a folder, and the word its format uses.
    pub fn open(folder: &Path, publisher: Option<&str>) -> Result<(Self, &'static str), String> {
        let named = |word: &&&str| folder.join(format!("{word}-plugin.json")).is_file();
        let &word = words()
            .iter()
            .find(named)
            .ok_or("missing gugugaga-plugin.json")?;
        let text = tree::text(folder, &format!("{word}-plugin.json"), LARGEST)?;
        let manifest = Self::read(&text, word, publisher)?;
        manifest.check_files(folder)?;
        Ok((manifest, word))
    }

    pub fn read(text: &str, word: &str, publisher: Option<&str>) -> Result<Self, String> {
        let mut value: Value =
            serde_json::from_str(text).map_err(|error| format!("invalid manifest: {error}"))?;
        let bad = |what: &str| format!("invalid manifest: {what}");
        if value["manifestVersion"] != 2 {
            return Err(bad("manifestVersion must be 2"));
        }
        let id = value["id"].as_str().filter(|it| is_slug(it));
        let id = id.ok_or_else(|| bad("id"))?.to_owned();
        let publisher = publisher
            .or_else(|| value["publisher"].as_str())
            .unwrap_or("local");
        if !is_slug(publisher) {
            return Err(bad("publisher"));
        }
        let key = format!("{publisher}.{id}");
        let publisher = json!(publisher);
        let name = plain(value["name"].as_str().unwrap_or_default());
        if name.is_empty() || name.chars().count() > 256 {
            return Err(bad("name"));
        }
        if value["version"].as_str().and_then(numbers).is_none() {
            return Err(bad("version"));
        }
        let engine = value["engines"][word]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let minimum = engine.strip_prefix(">=").unwrap_or_default().to_owned();
        if numbers(&minimum).is_none() {
            return Err(bad("engines"));
        }
        if !runs(&minimum) {
            return Err(format!("requires GuguGaga {engine} (this is {VERSION})"));
        }
        value["name"] = json!(name);
        value["publisher"] = publisher;
        value["engines"] = json!({ "gugugaga": engine });
        if let Some(about) = value["description"].as_str() {
            value["description"] = json!(plain(about));
        }
        let given = value["contributes"].take();
        let mut points = Map::new();
        for point in POINTS {
            let mut items = given[point].as_array().cloned().unwrap_or_default();
            for item in &mut items {
                if !item.is_object() {
                    return Err(bad(point));
                }
                if let Some(title) = item["title"].as_str() {
                    item["title"] = json!(plain(title));
                }
                if matches!(point, "syntaxes" | "customEditors") {
                    for list in ["extensions", "filenames"] {
                        if !item[list].is_array() {
                            item[list] = json!([]);
                        }
                    }
                }
            }
            points.insert(point.into(), Value::Array(items));
        }
        value["contributes"] = Value::Object(points);
        if !value["capabilities"].is_array() {
            value["capabilities"] = json!([]);
        }
        Ok(Self { key, value })
    }

    pub fn text(&self, name: &str) -> &str {
        self.value[name].as_str().unwrap_or_default()
    }

    pub fn adds(&self, point: &str) -> &[Value] {
        self.value["contributes"][point]
            .as_array()
            .map_or(&[], Vec::as_slice)
    }

    /// Why the app cannot use this plugin.
    pub fn unsupported(&self) -> Option<&'static str> {
        let only_content = self.text("execution") == "data"
            && POINTS
                .iter()
                .all(|point| CONTENT.contains(point) || self.adds(point).is_empty());
        (!only_content).then_some(CODE)
    }

    /// Every file it names has to be there, and to lie inside the plugin.
    fn check_files(&self, folder: &Path) -> Result<(), String> {
        let mut named: Vec<&Value> = Vec::new();
        for point in CONTENT {
            for item in self.adds(point) {
                named.extend([&item["path"], &item["configuration"], &item["icon"]]);
                let faces = item["faces"].as_array().into_iter().flatten();
                named.extend(faces.map(|it| &it["path"]));
            }
        }
        named.extend([&self.value["icon"], &self.value["cover"]["path"]]);
        for name in named.into_iter().filter_map(Value::as_str) {
            if tree::inside(folder, name).is_none() {
                return Err(format!("invalid declared artifact: {name}"));
            }
        }
        Ok(())
    }

    /// What the user agrees to. Content asks for nothing, so its approval outlasts updates.
    pub fn fingerprint(&self) -> String {
        let asked = json!([self.text("execution"), self.value["capabilities"]]);
        let subject = if self.unsupported().is_none() {
            "content".to_owned()
        } else {
            asked.to_string()
        };
        let hash = Sha256::new().add(subject.as_bytes()).bytes();
        format!("sha256-{}", STANDARD.encode(hash))
    }

    /// The kinds the plugins page filters by.
    pub fn types(&self) -> Vec<&'static str> {
        let kinds = [
            ("themes", "app-theme"),
            ("terminalThemes", "terminal-theme"),
            ("iconThemes", "icon-theme"),
            ("syntaxes", "syntax"),
        ];
        kinds
            .into_iter()
            .filter(|(point, _)| !self.adds(point).is_empty())
            .map(|it| it.1)
            .collect()
    }

    /// What it adds, item by item, as a catalog lists it.
    pub fn summary(&self) -> Vec<Value> {
        let mut all = Vec::new();
        for point in CONTENT {
            for item in self.adds(point) {
                let name = item["title"].as_str().or_else(|| item["family"].as_str());
                let mut entry = json!({ "kind": point, "name": name.unwrap_or_default() });
                let files = ["extensions", "filenames"].iter();
                let files: Vec<&str> = files
                    .flat_map(|list| item[*list].as_array().into_iter().flatten())
                    .filter_map(Value::as_str)
                    .collect();
                if !files.is_empty() {
                    entry["detail"] = json!(files.join(", "));
                }
                all.push(entry);
            }
        }
        all
    }

    /// Endings of the files it colours, without the dot.
    pub fn file_types(&self) -> Vec<String> {
        let all = self.adds("syntaxes").iter();
        let mut types: Vec<String> = all
            .flat_map(|it| it["extensions"].as_array().into_iter().flatten())
            .filter_map(|it| Some(it.as_str()?.trim_start_matches('.').to_lowercase()))
            .filter(|it| !it.contains('.'))
            .collect();
        types.dedup();
        types
    }
}

/// Whether a release a catalog lists is something this app can use, as far as the catalog says.
pub fn is_usable(release: &Value) -> bool {
    let adds = release["contributes"].as_array().into_iter().flatten();
    let mut kinds = adds.filter_map(|it| it["kind"].as_str());
    release["execution"] == "data" && kinds.all(|it| CONTENT.contains(&it))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(change: impl Fn(&mut Value)) -> Result<Manifest, String> {
        let mut manifest = json!({
            "manifestVersion": 2, "id": "dusk", "name": "Dusk", "version": "1.0.0", "execution": "data",
            "engines": { "gugugaga": ">=0.1.0" },
            "contributes": { "themes": [{ "id": "dusk", "title": "Dusk", "path": "dusk.json" }] },
        });
        change(&mut manifest);
        Manifest::read(&manifest.to_string(), "gugugaga", Some("acme"))
    }

    #[test]
    fn takes_the_publisher_from_where_a_plugin_comes_from() {
        let manifest = read(|it| it["publisher"] = json!("leonyellow")).unwrap();
        assert_eq!(manifest.key, "acme.dusk");
        assert!(manifest.unsupported().is_none());
        assert_eq!(manifest.value["contributes"]["panels"], json!([]));
        assert!(is_reserved("leonyellow.dusk") && is_reserved("acme.gugugaga-dusk"));
        assert!(!is_reserved("acme.dusk"));
    }

    #[test]
    fn refuses_what_it_cannot_trust_or_run() {
        assert!(read(|it| it["id"] = json!("../dusk")).is_err());
        assert!(read(|it| it["version"] = json!("one")).is_err());
        assert!(read(|it| it["engines"]["gugugaga"] = json!(">=99.0.0")).is_err());
        let runs = read(|it| {
            it["execution"] = json!("trusted-worker");
            it["main"] = json!("main.js");
        });
        assert_eq!(runs.unwrap().unsupported(), Some(CODE));
        // Says it is content, but adds something that is run.
        let sly =
            read(|it| it["contributes"]["panels"] = json!([{ "id": "p", "entry": "p.html" }]));
        assert_eq!(sly.unwrap().unsupported(), Some(CODE));
    }

    #[test]
    fn hides_nothing_in_names() {
        assert_eq!(plain("Du\u{202e}sk\n theme"), "Du sk theme");
    }
}
