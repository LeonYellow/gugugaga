//! What is installed: each plugin in a folder named after its content, and the one before it, to go back to.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};

use super::super::{new_id, now, VERSION};
use super::catalog::{self, OWN};
use super::content::Source;
use super::git::{self, Commit, Place};
use super::manifest::{self, Manifest};
use super::{tree, Plugins};
use crate::host::lock;

/// A plugin whose files are there, wherever they are.
pub struct Installed {
    pub key: String,
    pub folder: PathBuf,
    pub hash: String,
    /// Where it came from, as saved; null for what came with the app.
    pub record: Value,
    pub manifest: Result<Manifest, String>,
}

impl Installed {
    pub fn source(&self) -> Option<Source<'_>> {
        Some(Source {
            folder: &self.folder,
            hash: &self.hash,
            manifest: self.manifest.as_ref().ok()?,
        })
    }
}

/// Files on their way to become a plugin.
pub struct Staged {
    pub folder: PathBuf,
    pub hash: String,
    pub commit: Option<String>,
    pub manifest: Manifest,
}

impl Drop for Staged {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

impl Plugins {
    fn place(&self, key: &str) -> PathBuf {
        self.folder.join("installed").join(key)
    }

    /// Everything installed, the app's own first.
    pub fn installed(&self) -> Vec<Installed> {
        let own = catalog::own().iter().filter(|it| it.installed);
        let mut all: Vec<Installed> = own
            .map(|it| Installed {
                key: it.manifest.key.clone(),
                folder: it.folder.clone(),
                hash: it.hash.clone(),
                record: Value::Null,
                manifest: Ok(Manifest {
                    key: it.manifest.key.clone(),
                    value: it.manifest.value.clone(),
                }),
            })
            .collect();
        let saved = self.state.read()["installed"].clone();
        let mut others: Vec<(String, Value)> = saved
            .as_object()
            .map(|it| it.clone().into_iter().collect())
            .unwrap_or_default();
        others.sort_by_key(|it| it.1["installedAt"].as_u64());
        for (key, record) in others {
            let hash = record["contentHash"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            let folder = self.place(&key).join(&hash);
            let publisher = key.split('.').next();
            let manifest = Manifest::open(&folder, publisher).map(|it| it.0);
            let manifest = manifest.and_then(|it| {
                if it.key == key {
                    Ok(it)
                } else {
                    Err("the manifest names another plugin".into())
                }
            });
            all.push(Installed {
                key,
                folder,
                hash,
                record,
                manifest,
            });
        }
        all
    }

    pub fn find(&self, key: &str) -> Option<Installed> {
        self.installed().into_iter().find(|it| it.key == key)
    }

    /// Why something a plugin adds cannot be used, if so. Its files never change, so it is asked once.
    pub fn problem(&self, installed: &Installed) -> Option<String> {
        if let Some(known) = lock(&self.checked).get(&installed.hash) {
            return known.clone();
        }
        let problem = installed.source().and_then(|it| it.problem());
        lock(&self.checked).insert(installed.hash.clone(), problem.clone());
        problem
    }

    fn staging(&self) -> PathBuf {
        self.folder.join("staging").join(new_id())
    }

    /// Fetches what a catalog lists and checks that it is what the catalog promised.
    pub fn stage(&self, listing: &Value) -> Result<Staged, String> {
        let text = |name: &str| listing[name].as_str().unwrap_or_default();
        let release = &listing["release"];
        let promised = release["contentHash"].as_str().unwrap_or_default();
        let commit = release["commit"].as_str().unwrap_or_default();
        if text("marketplaceSourceId") == OWN {
            let mut all = catalog::own().iter();
            let own = all.find(|it| it.manifest.key == text("pluginKey"));
            let folder = self.staging();
            tree::copy(&own.ok_or("the plugin is not there")?.folder, &folder)?;
            return self.inspect(folder, None, Some(commit.into()), Some(promised));
        }
        let minimum = release["minimumGugugaga"].as_str().unwrap_or_default();
        if !manifest::runs(minimum) {
            return Err(format!("requires GuguGaga >={minimum} (this is {VERSION})"));
        }
        let source = &listing["source"];
        let url = source["url"].as_str().unwrap_or_default();
        let below = source["path"].as_str().unwrap_or_default();
        let publisher = text("pluginKey").split('.').next();
        let folder = self.staging();
        let repository = Commit::fetch(url, commit, None, &self.folder.join("staging"))?;
        repository.write(below, &folder)?;
        let staged = self.inspect(folder, publisher, Some(commit.into()), Some(promised))?;
        if staged.manifest.key != text("pluginKey") {
            return Err("the plugin does not match the catalog release".into());
        }
        if staged.manifest.value["version"] != release["version"] {
            return Err("manifest version does not match the catalog release".into());
        }
        Ok(staged)
    }

    /// The files in `folder` as a plugin, if they are one this app can use.
    fn inspect(
        &self,
        folder: PathBuf,
        publisher: Option<&str>,
        commit: Option<String>,
        promised: Option<&str>,
    ) -> Result<Staged, String> {
        let read = || {
            let (manifest, word) = Manifest::open(&folder, publisher)?;
            let hash = tree::hash(&folder, word)?;
            if promised.is_some_and(|it| it != hash) {
                return Err("plugin bytes do not match the catalog release".into());
            }
            if let Some(reason) = manifest.unsupported() {
                return Err(reason.into());
            }
            let source = Source {
                folder: &folder,
                hash: &hash,
                manifest: &manifest,
            };
            match source.problem() {
                Some(problem) => Err(problem),
                None => Ok((hash, manifest)),
            }
        };
        match read() {
            Ok((hash, manifest)) => Ok(Staged {
                folder,
                hash,
                commit,
                manifest,
            }),
            Err(error) => {
                let _ = std::fs::remove_dir_all(&folder);
                Err(error)
            }
        }
    }

    pub fn stage_folder(&self, path: &Path) -> Result<Staged, String> {
        if !path.is_absolute() || !path.is_dir() {
            return Err("the plugin folder does not exist".into());
        }
        let folder = self.staging();
        tree::copy(path, &folder)?;
        let staged = self.inspect(folder, None, None, None)?;
        free(&staged.manifest.key)?;
        Ok(staged)
    }

    pub fn stage_repository(&self, url: &str, commit: &str) -> Result<Staged, String> {
        let place = Place::of(url).ok_or("git URL must use HTTPS or SSH")?;
        let folder = self.staging();
        let repository = Commit::fetch(url, commit, None, &self.folder.join("staging"))?;
        repository.write("", &folder)?;
        let publisher = place.publisher();
        let staged = self.inspect(folder, Some(&publisher), Some(repository.id.clone()), None)?;
        free(&staged.manifest.key)?;
        Ok(staged)
    }

    /// Moves staged files into place and remembers where they came from.
    pub fn publish(&self, staged: &Staged, source: Value) -> Result<Value, String> {
        let _turn = lock(&self.changing);
        let key = &staged.manifest.key;
        let place = self.place(key);
        let target = place.join(&staged.hash);
        std::fs::create_dir_all(&place).map_err(|error| error.to_string())?;
        // The same content may be there from before, perhaps no longer whole.
        let _ = std::fs::remove_dir_all(&target);
        std::fs::rename(&staged.folder, &target).map_err(|error| error.to_string())?;
        let record = json!({
            "version": staged.manifest.value["version"], "contentHash": staged.hash,
            "resolvedCommit": staged.commit, "source": source, "installedAt": now(),
        });
        self.record(key, record);
        Ok(json!({
            "ok": true, "pluginKey": key, "version": staged.manifest.value["version"],
            "contentHash": staged.hash, "consentFingerprint": staged.manifest.fingerprint(),
            "resolvedCommit": staged.commit,
        }))
    }

    /// Makes a version the current one, and keeps the one it replaces.
    fn record(&self, key: &str, mut record: Value) {
        self.state.change(|state| {
            let old = state["installed"][key].clone();
            if old.is_object() {
                // Its place in the list is where it was first installed.
                record["installedAt"] = old["installedAt"].clone();
                record["previous"] = if old["contentHash"] == record["contentHash"] {
                    old["previous"].clone()
                } else {
                    let mut old = old;
                    if let Some(old) = old.as_object_mut() {
                        old.shift_remove("previous");
                    }
                    old
                };
            }
            if !state["installed"].is_object() {
                state["installed"] = json!({});
            }
            state["installed"][key] = record;
        });
        self.state.flush();
        self.tidy(key);
    }

    /// Removes versions nothing refers to.
    fn tidy(&self, key: &str) {
        let record = self.state.read()["installed"][key].clone();
        let kept = [&record["contentHash"], &record["previous"]["contentHash"]];
        let kept: Vec<&str> = kept.iter().filter_map(|it| it.as_str()).collect();
        let place = self.place(key);
        for folder in std::fs::read_dir(&place).into_iter().flatten().flatten() {
            if !kept.iter().any(|it| folder.file_name() == *it) {
                let _ = std::fs::remove_dir_all(folder.path());
            }
        }
        if kept.is_empty() {
            let _ = std::fs::remove_dir(place);
        }
    }

    pub fn remove(&self, key: &str) -> Result<(), String> {
        let _turn = lock(&self.changing);
        let removed = self.state.change(|state| {
            let installed = state["installed"].as_object_mut();
            installed.and_then(|it| it.shift_remove(key))
        });
        if removed.is_none() {
            return Err(format!(
                "cannot remove protected or non-installed plugin {key}"
            ));
        }
        self.state.flush();
        self.tidy(key);
        Ok(())
    }

    pub fn previous(&self, key: &str) -> Value {
        self.state.read()["installed"][key]["previous"].clone()
    }

    pub fn rollback_version(&self, key: &str) -> Option<String> {
        let previous = self.previous(key);
        let hash = previous["contentHash"].as_str()?;
        if hash.is_empty() || !self.place(key).join(hash).is_dir() {
            return None;
        }
        Some(
            previous["version"]
                .as_str()
                .filter(|it| !it.is_empty())
                .unwrap_or("previous")
                .to_owned(),
        )
    }

    pub fn go_back(&self, key: &str) -> Result<Value, String> {
        let _turn = lock(&self.changing);
        let previous = self.previous(key);
        let hash = previous["contentHash"].as_str().unwrap_or_default();
        let folder = self.place(key).join(hash);
        if hash.is_empty() || !folder.is_dir() {
            return Err("there is no earlier version to go back to".into());
        }
        let manifest = Manifest::open(&folder, key.split('.').next())?.0;
        let answer = json!({
            "ok": true, "pluginKey": key, "version": manifest.value["version"], "contentHash": hash,
            "consentFingerprint": manifest.fingerprint(), "resolvedCommit": previous["resolvedCommit"],
        });
        self.record(key, previous.clone());
        Ok(answer)
    }

    /// Left behind when the app ended in the middle of something.
    pub fn clear_staging(&self) {
        let _ = std::fs::remove_dir_all(self.folder.join("staging"));
    }
}

/// Only the app's own list may hand out the app's own names.
fn free(key: &str) -> Result<(), String> {
    if manifest::is_reserved(key) {
        return Err(format!("{key} is a reserved name"));
    }
    Ok(())
}

/// How the interface names the place a plugin came from.
pub fn origin(installed: &Installed) -> Value {
    let record = &installed.record;
    if record.is_null() {
        return json!({
            "kind": "bundled", "reference": format!("bundled:{}", installed.key),
            "resolvedCommit": null, "contentHash": installed.hash,
        });
    }
    let source = &record["source"];
    let mut origin = json!({
        "kind": source["kind"], "resolvedCommit": record["resolvedCommit"],
        "contentHash": installed.hash, "reference": source["path"],
    });
    if source["url"].is_string() {
        origin["url"] = source["url"].clone();
        origin["reference"] = match source["path"].as_str() {
            Some(path) => json!(format!(
                "{} ({path})",
                source["url"].as_str().unwrap_or_default()
            )),
            None => source["url"].clone(),
        };
        if source["path"].is_string() {
            origin["path"] = source["path"].clone();
        }
    }
    if source["marketplace"].is_object() {
        origin["marketplace"] = source["marketplace"].clone();
    }
    origin
}

/// What is saved about a plugin that a catalog lists.
pub fn listed(listing: &Value) -> Value {
    let mut source = json!({
        "kind": "marketplace", "url": listing["source"]["url"],
        "marketplace": {
            "reference": listing["marketplaceUrl"], "ref": listing["marketplaceRef"],
            "resolvedCommit": listing["marketplaceCommit"],
        },
    });
    if listing["source"]["path"].is_string() {
        source["path"] = listing["source"]["path"].clone();
    }
    source
}

/// What an address in the install dialog stands for.
pub fn pin(url: &str, wanted: &str) -> Value {
    if Place::of(url).is_none() {
        return json!({ "ok": false, "reason": "unreachable", "error": "git URL must use HTTPS or SSH" });
    }
    match git::find(url, wanted) {
        Ok(found) => json!({
            "ok": true, "url": url, "kind": found.kind, "commit": found.commit, "ref": found.name,
        }),
        Err(error) if error == "ref-not-found" => {
            json!({ "ok": false, "reason": "ref-not-found", "ref": wanted })
        }
        Err(error) => json!({ "ok": false, "reason": "unreachable", "error": error }),
    }
}
