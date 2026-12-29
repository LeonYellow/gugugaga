//! What can be installed: the plugins that come with the app, and those that Git repositories list.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use super::super::now;
use super::content::Source;
use super::git::{self, Commit, Place};
use super::manifest::{self, Manifest};
use super::tree::{self, Sha256};
use super::Plugins;
use crate::host::{lock, plugins_root};

pub const OWN: &str = "gugugaga";
const OWN_URL: &str = "https://github.com/LeonYellow/gugugaga.git";
/// A list older than this is fetched again when somebody looks at it.
const STALE_MS: u64 = 6 * 60 * 60 * 1000;
const LARGEST_CATALOG: u64 = 32 << 20;
/// How long the page waits for lists that are being fetched.
const PATIENCE: Duration = Duration::from_secs(8);

/// A plugin that comes with the app.
pub struct Own {
    pub folder: PathBuf,
    pub hash: String,
    pub manifest: Manifest,
    /// There from the start, and cannot be removed.
    pub installed: bool,
}

impl Own {
    pub fn source(&self) -> Source<'_> {
        Source {
            folder: &self.folder,
            hash: &self.hash,
            manifest: &self.manifest,
        }
    }
}

/// The app's own plugins. They change only with the app, so they are read once.
pub fn own() -> &'static [Own] {
    static OWN: OnceLock<Vec<Own>> = OnceLock::new();
    OWN.get_or_init(|| {
        let root = plugins_root();
        let mut found = Vec::new();
        for (place, installed) in [("installed", true), ("offered", false)] {
            let folders = std::fs::read_dir(root.join(place)).into_iter().flatten();
            for folder in folders
                .flatten()
                .map(|it| it.path())
                .filter(|it| it.is_dir())
            {
                match read_own(&folder) {
                    Ok((hash, manifest)) => found.push(Own {
                        folder,
                        hash,
                        manifest,
                        installed,
                    }),
                    Err(error) => eprintln!("[plugins] {}: {error}", folder.display()),
                }
            }
        }
        found.sort_by(|a, b| a.manifest.key.cmp(&b.manifest.key));
        found
    })
}

fn read_own(folder: &Path) -> Result<(String, Manifest), String> {
    let (manifest, word) = Manifest::open(folder, None)?;
    if let Some(reason) = manifest.unsupported() {
        return Err(reason.into());
    }
    Ok((tree::hash(folder, word)?, manifest))
}

/// Git catalogs name commits; the app's own plugins have none, so their content stands in for one.
fn stand_in(hash: &str) -> String {
    hash[..40].to_owned()
}

fn own_commit() -> String {
    static COMMIT: OnceLock<String> = OnceLock::new();
    let all = || {
        let hash = own()
            .iter()
            .fold(Sha256::new(), |hash, it| hash.add(it.hash.as_bytes()));
        stand_in(&hash.hex())
    };
    COMMIT.get_or_init(all).clone()
}

fn categories(manifest: &Manifest) -> Vec<&'static str> {
    let names = manifest.types().into_iter().map(|it| match it {
        "app-theme" => "themes",
        "terminal-theme" => "terminal-themes",
        "icon-theme" => "icons",
        _ => "syntax",
    });
    names.collect()
}

fn own_listings() -> &'static [Value] {
    static LISTINGS: OnceLock<Vec<Value>> = OnceLock::new();
    LISTINGS.get_or_init(|| {
        let each = |plugin: &Own| {
            let manifest = &plugin.manifest;
            let folder = plugin.folder.file_name().unwrap_or_default().to_string_lossy();
            let mut release = json!({
                "version": manifest.value["version"], "commit": stand_in(&plugin.hash),
                "contentHash": plugin.hash, "execution": "data",
                "minimumGugugaga": manifest.value["engines"]["gugugaga"].as_str()
                    .unwrap_or_default().trim_start_matches(">="),
                "types": manifest.types(), "name": manifest.value["name"],
                "contributes": manifest.summary(),
            });
            for name in ["license", "repository", "homepage"] {
                if manifest.value[name].is_string() {
                    release[name] = manifest.value[name].clone();
                }
            }
            let shown = plugin.source().preview();
            if !shown.is_empty() {
                release["themePreview"] = json!(shown);
            }
            let types = manifest.file_types();
            if !types.is_empty() {
                release["fileTypes"] = json!(types);
            }
            let entry = json!({
                "id": manifest.key, "description": manifest.value["description"],
                "categories": categories(manifest),
                "source": { "kind": "git", "url": OWN_URL, "ref": "main", "path": format!("gugugaga/plugins/{folder}") },
                "releases": [release],
            });
            let mut listing = listing(&own_source(), &entry, true)?;
            listing["bundled"] = json!(plugin.installed);
            Some(listing)
        };
        own().iter().filter_map(each).collect()
    })
}

fn own_source() -> Value {
    json!({
        "id": OWN, "source": { "kind": "git", "url": OWN_URL, "ref": "main" }, "addedAt": 0,
        "marketplace": { "name": "GuguGaga", "owner": "leonyellow", "resolvedCommit": own_commit(), "fetchedAt": now() },
        "stale": false, "official": true,
    })
}

/// An entry of a catalog as the interface shows it, with the newest release this app can run.
fn listing(source: &Value, entry: &Value, official: bool) -> Option<Value> {
    let releases = entry["releases"].as_array()?;
    let runs = |it: &&Value| manifest::runs(it["minimumGugugaga"].as_str().unwrap_or_default());
    let release = releases.iter().find(runs).or_else(|| releases.first())?;
    let mut listing = json!({
        "marketplaceSourceId": source["id"], "marketplaceUrl": source["source"]["url"],
        "marketplaceName": source["marketplace"]["name"], "marketplaceOwner": source["marketplace"]["owner"],
        "marketplaceCommit": source["marketplace"]["resolvedCommit"],
        "pluginKey": entry["id"], "source": entry["source"], "categories": entry["categories"],
        "official": official, "bundled": false, "version": release["version"],
    });
    if !runs(&release) {
        listing["needs"] = release["minimumGugugaga"].clone();
    }
    if let Some(about) = entry["description"].as_str() {
        listing["description"] = json!(manifest::plain(about));
    }
    for name in [
        "name",
        "license",
        "repository",
        "homepage",
        "updatedAt",
        "changelog",
    ] {
        if release[name].is_string() {
            listing[name] = release[name].clone();
        }
    }
    let dates = releases.iter().filter_map(|it| it["updatedAt"].as_str());
    if let Some(first) = dates.min().filter(|_| !official) {
        listing["addedAt"] = json!(first);
    }
    let picture = |it: &Value| {
        let hash = it["sha256"].as_str()?;
        Some(json!({
            "url": format!("gugugaga-plugin-image://sha/{hash}"), "alt": it["alt"],
            "width": it["width"], "height": it["height"],
        }))
    };
    let mut images = json!({});
    for name in ["icon", "cover"] {
        if let Some(picture) = picture(&release["images"][name]) {
            images[name] = picture;
        }
    }
    let shots = release["images"]["screenshots"]
        .as_array()
        .into_iter()
        .flatten();
    let shots: Vec<Value> = shots.filter_map(picture).collect();
    if !shots.is_empty() {
        images["screenshots"] = json!(shots);
    }
    if images.as_object().is_some_and(|it| !it.is_empty()) {
        listing["images"] = images;
    }
    let mut shown = release.clone();
    if let Some(shown) = shown.as_object_mut() {
        shown.shift_remove("images");
    }
    listing["release"] = shown;
    Some(listing)
}

/// Puts a catalog in the words this app uses, and drops what it cannot read or use.
fn read(text: &str, word: &str) -> Result<Value, String> {
    let catalog: Value = serde_json::from_str(text).map_err(|error| error.to_string())?;
    let version = catalog["catalogVersion"].as_u64().unwrap_or(0);
    if version != 2 {
        return Err(format!(
            "uses catalog format {version}, which this app cannot read"
        ));
    }
    let name = manifest::plain(catalog["name"].as_str().unwrap_or_default());
    let owner = catalog["owner"].as_str().unwrap_or_default();
    if name.is_empty() || owner.is_empty() {
        return Err("the catalog has no name or owner".into());
    }
    let minimum = format!("minimum{}", manifest::capital(word));
    let mut seen = std::collections::HashSet::new();
    let each = |entry: &Value| {
        let key = entry["id"].as_str().filter(|it| manifest::is_key(it))?;
        let source = &entry["source"];
        let place = source["path"].as_str().unwrap_or_default();
        let fine = !manifest::is_reserved(key)
            && Place::of(source["url"].as_str()?).is_some()
            && (place.is_empty() || !tree::unsafe_path(place))
            && seen.insert(key.to_owned());
        let release = |it: &Value| {
            let hash = it["contentHash"].as_str()?;
            let whole = hash.len() == 64 && hash.chars().all(|it| it.is_ascii_hexdigit());
            let fine = manifest::is_usable(it)
                && git::is_commit(it["commit"].as_str()?)
                && whole
                && it["version"].is_string();
            let mut release = it.clone();
            let needs = release.as_object_mut()?.shift_remove(&minimum)?;
            release["minimumGugugaga"] = needs;
            fine.then_some(release)
        };
        let releases = entry["releases"].as_array()?.iter().filter_map(release);
        let releases: Vec<Value> = releases.take(8).collect();
        (fine && !releases.is_empty()).then(|| {
            let categories = entry["categories"].as_array().cloned().unwrap_or_default();
            json!({
                "id": key, "source": source, "description": entry["description"],
                "categories": categories, "releases": releases,
            })
        })
    };
    let plugins = catalog["plugins"].as_array().into_iter().flatten();
    let plugins: Vec<Value> = plugins.take(4096).filter_map(each).collect();
    Ok(json!({ "name": name, "owner": owner, "word": word, "plugins": plugins }))
}

#[derive(Default)]
pub struct Catalogs {
    /// What each repository listed last.
    read: Mutex<HashMap<String, Arc<Value>>>,
    busy: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

impl Plugins {
    fn catalog_file(&self, id: &str) -> PathBuf {
        self.folder.join("catalogs").join(format!("{id}.json"))
    }

    /// Kept, so that pictures can be fetched when they are looked at.
    fn catalog_folder(&self, id: &str) -> PathBuf {
        self.folder.join("catalogs").join(id)
    }

    fn added(&self) -> Vec<Value> {
        let state = self.state.read();
        state["sources"].as_array().cloned().unwrap_or_default()
    }

    fn catalog(&self, id: &str) -> Option<Arc<Value>> {
        let mut read = lock(&self.catalogs.read);
        if let Some(known) = read.get(id) {
            return Some(Arc::clone(known));
        }
        let text = std::fs::read(self.catalog_file(id)).ok()?;
        let catalog = Arc::new(serde_json::from_slice::<Value>(&text).ok()?);
        read.insert(id.to_owned(), Arc::clone(&catalog));
        Some(catalog)
    }

    fn state_of(&self, source: &Value) -> Value {
        let id = source["id"].as_str().unwrap_or_default();
        let catalog = self.catalog(id);
        let mut state = json!({
            "id": id, "source": { "kind": "git", "url": source["url"], "ref": source["ref"] },
            "addedAt": source["addedAt"], "marketplace": null,
            "stale": source["error"].is_string(), "official": false,
        });
        if let Some(catalog) = catalog {
            state["marketplace"] = json!({
                "name": catalog["name"], "owner": catalog["owner"],
                "resolvedCommit": catalog["commit"], "fetchedAt": source["fetchedAt"],
            });
        }
        if source["error"].is_string() {
            state["error"] = source["error"].clone();
        }
        state
    }

    pub fn sources(&self) -> Vec<Value> {
        let added = self.added();
        let others = added.iter().map(|it| self.state_of(it));
        std::iter::once(own_source()).chain(others).collect()
    }

    pub fn listings(&self) -> Vec<Value> {
        let mut all = own_listings().to_vec();
        for source in self.added() {
            let state = self.state_of(&source);
            let id = source["id"].as_str().unwrap_or_default();
            if let Some(catalog) = self.catalog(id) {
                let entries = catalog["plugins"].as_array().into_iter().flatten();
                all.extend(entries.filter_map(|it| listing(&state, it, false)));
            }
        }
        all
    }

    pub fn listing(&self, source: &str, key: &str) -> Result<Value, String> {
        let found = |it: &Value| it["marketplaceSourceId"] == source && it["pluginKey"] == key;
        let mut all = self.listings().into_iter();
        all.find(found)
            .ok_or_else(|| format!("plugin {key} is not listed by marketplace {source}"))
    }

    pub fn add_source(&self, url: &str, wanted: &str) -> Result<Value, String> {
        let place = Place::of(url).ok_or("git URL must use HTTPS or SSH")?;
        let same = |it: &Value| {
            Place::of(it["url"].as_str().unwrap_or_default()).as_ref() == Some(&place)
                && it["ref"] == wanted
        };
        if let Some(known) = self.added().iter().find(|it| same(it)) {
            return self.refresh(known["id"].as_str().unwrap_or_default());
        }
        let id = super::super::new_id();
        let source = json!({ "id": id, "url": url.trim(), "ref": wanted, "addedAt": now() });
        // Nothing of a repository that turns out to be no catalog stays.
        let catalog = self
            .fetch(&source)
            .inspect_err(|_| self.remove_source(&id))?;
        self.keep(&id, catalog)?;
        self.state.change(|state| {
            let mut source = source;
            source["fetchedAt"] = json!(now());
            match state["sources"].as_array_mut() {
                Some(sources) => sources.push(source),
                None => state["sources"] = json!([source]),
            }
        });
        let added = self.added();
        let source = added.iter().find(|it| it["id"] == id.as_str());
        Ok(self.state_of(source.unwrap_or(&Value::Null)))
    }

    pub fn remove_source(&self, id: &str) {
        self.state.change(|state| {
            if let Some(sources) = state["sources"].as_array_mut() {
                sources.retain(|it| it["id"] != id);
            }
        });
        lock(&self.catalogs.read).remove(id);
        let _ = std::fs::remove_file(self.catalog_file(id));
        let _ = std::fs::remove_dir_all(self.catalog_folder(id));
    }

    fn keep(&self, id: &str, catalog: Value) -> Result<(), String> {
        let text = catalog.to_string();
        super::super::document::write_whole(&self.catalog_file(id), text.as_bytes())
            .map_err(|error| error.to_string())?;
        lock(&self.catalogs.read).insert(id.to_owned(), Arc::new(catalog));
        Ok(())
    }

    fn fetch(&self, source: &Value) -> Result<Value, String> {
        let text = |name: &str| source[name].as_str().unwrap_or_default().to_owned();
        let (id, url) = (text("id"), text("url"));
        let commit = git::resolve(&url, &text("ref"))?;
        if let Some(known) = self
            .catalog(&id)
            .filter(|it| it["commit"] == commit.as_str())
        {
            return Ok((*known).clone());
        }
        let folder = self.catalog_folder(&id);
        let repository = Commit::fetch(&url, &commit, Some(&folder), &self.folder)?;
        let mut problem = String::new();
        for word in manifest::words() {
            match repository.read(&format!("{word}-catalog.json")) {
                Ok(bytes) if bytes.len() as u64 <= LARGEST_CATALOG => {
                    let mut catalog = read(&String::from_utf8_lossy(&bytes), word)?;
                    catalog["commit"] = json!(commit);
                    return Ok(catalog);
                }
                Ok(_) => return Err("the catalog is too large".into()),
                Err(error) if problem.is_empty() => problem = error,
                Err(_) => {}
            }
        }
        Err(problem)
    }

    /// Asks a repository again. What it listed before stays when that fails.
    pub fn refresh(&self, id: &str) -> Result<Value, String> {
        if id == OWN {
            return Ok(own_source());
        }
        let turn = {
            let mut busy = lock(&self.catalogs.busy);
            Arc::clone(busy.entry(id.to_owned()).or_default())
        };
        let _turn = lock(&turn);
        let find = || self.added().into_iter().find(|it| it["id"] == id);
        let source = find().ok_or("marketplace source is no longer configured")?;
        let outcome = self.fetch(&source).and_then(|it| self.keep(id, it));
        self.state.change(|state| {
            let mut sources = state["sources"].as_array_mut().into_iter().flatten();
            if let Some(source) = sources.find(|it| it["id"] == id) {
                source["fetchedAt"] = json!(now());
                source["error"] = json!(outcome.as_ref().err());
            }
        });
        Ok(self.state_of(&find().unwrap_or_default()))
    }

    /// Fetches old lists again, and waits a little for those that were never read.
    pub fn freshen(self: &Arc<Self>, all: bool) {
        let old = |it: &&Value| {
            all || now().saturating_sub(it["fetchedAt"].as_u64().unwrap_or(0)) > STALE_MS
        };
        let (done, finished) = std::sync::mpsc::channel::<()>();
        let mut waits = all;
        for source in self.added().iter().filter(old) {
            let id = source["id"].as_str().unwrap_or_default().to_owned();
            waits |= self.catalog(&id).is_none();
            let (own, done) = (Arc::clone(self), done.clone());
            std::thread::spawn(move || {
                let _ = own.refresh(&id);
                drop(done);
            });
        }
        drop(done);
        if waits {
            // Ends when the last one is done, because then nobody is left to send.
            let patience = if all {
                Duration::from_secs(60)
            } else {
                PATIENCE
            };
            let _ = finished.recv_timeout(patience);
        }
    }

    /// A plugin of ours that colours files of a kind nothing installed knows.
    pub fn suggestion(&self, kind: &str, installed: &[String]) -> Option<Value> {
        let mut own = own_listings().iter();
        let found = own.find(|it| {
            let mut types = it["release"]["fileTypes"].as_array().into_iter().flatten();
            let there = it["pluginKey"].as_str().unwrap_or_default();
            types.any(|it| it == kind) && !installed.iter().any(|it| it == there)
        })?;
        Some(json!({
            "marketplaceSourceId": OWN, "pluginKey": found["pluginKey"], "fileType": kind, "name": found["name"],
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_only_what_can_be_installed() {
        let release = json!({
            "version": "1.0.0", "commit": "a".repeat(40), "contentHash": "b".repeat(64),
            "execution": "data", "minimumOther": "1.4.0", "contributes": [{ "kind": "themes", "name": "Dusk" }],
        });
        let entry = |id: &str, url: &str, change: Value| {
            let mut release = release.clone();
            for (name, value) in change.as_object().unwrap() {
                release[name] = value.clone();
            }
            json!({ "id": id, "source": { "kind": "git", "url": url, "ref": "main" }, "releases": [release] })
        };
        let url = "https://github.com/acme/dusk.git";
        let catalog = json!({ "catalogVersion": 2, "name": "Acme", "owner": "acme", "plugins": [
            entry("acme.dusk", url, json!({})),
            entry("acme.dusk", url, json!({ "version": "2.0.0" })),
            entry("acme.worker", url, json!({ "execution": "trusted-worker" })),
            entry("acme.panel", url, json!({ "contributes": [{ "kind": "panels", "name": "P" }] })),
            entry("leonyellow.dusk", url, json!({})),
            entry("acme.shell", "ext::sh -c id", json!({})),
            entry("acme.loose", url, json!({ "commit": "main" })),
            json!("nonsense"),
        ] });
        let read = read(&catalog.to_string(), "other").unwrap();
        let plugins = read["plugins"].as_array().unwrap();
        assert_eq!(plugins.len(), 1);
        assert_eq!(plugins[0]["releases"][0]["version"], "1.0.0");
        assert_eq!(plugins[0]["releases"][0]["minimumGugugaga"], "1.4.0");
    }
}
