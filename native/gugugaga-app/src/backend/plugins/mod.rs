//! Plugins: colours, icons and grammars that others made. They are found in catalogs, installed from
//! Git or a folder, and only ever read: this app runs no code of theirs.

mod catalog;
mod content;
mod git;
mod manifest;
mod store;
mod tree;

use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::{preferences, wire, Answer, Backend, Call, Document, Reply};
use crate::host::lock;
use content::Source;
use store::Installed;

/// How often lists that the user added are looked at while nobody opens the page.
const ROUND: Duration = Duration::from_secs(6 * 60 * 60);

pub struct Plugins {
    /// Where installed plugins, lists and pictures are.
    folder: PathBuf,
    state: Document,
    catalogs: catalog::Catalogs,
    /// What is wrong with a plugin's content, by its hash.
    checked: Mutex<HashMap<String, Option<String>>>,
    /// What was updated without being asked, since the app started: plugins and their versions.
    updated: Mutex<serde_json::Map<String, Value>>,
    changing: Mutex<()>,
}

impl Plugins {
    pub fn open(data: &Path, state: &Path) -> Arc<Self> {
        let plugins = Self {
            folder: data.join("plugins"),
            state: Document::open(state, "plugins", || json!({})),
            catalogs: catalog::Catalogs::default(),
            checked: Mutex::default(),
            updated: Mutex::default(),
            changing: Mutex::default(),
        };
        plugins.clear_staging();
        Arc::new(plugins)
    }

    pub fn flush(&self) {
        self.state.flush();
    }
}

/// Keeps installed plugins as new as their lists: those of the app with the app, others with theirs.
pub fn start(backend: &Backend) {
    let backend = backend.clone();
    std::thread::spawn(move || {
        // The app itself comes first.
        std::thread::sleep(Duration::from_secs(20));
        loop {
            if backend.preferences.setting("pluginUpdatePolicy") != "manual" {
                backend.plugins.freshen(false);
                update(&backend);
            }
            std::thread::sleep(ROUND);
        }
    });
}

/// What the list a plugin came from has that is newer. Other lists do not count.
fn newer<'a>(plugin: &Installed, listings: &'a [Value]) -> Option<&'a Value> {
    let from = &plugin.record["source"]["marketplace"];
    let listing = listings.iter().find(|it| {
        from.is_object()
            && it["pluginKey"] == plugin.key.as_str()
            && it["marketplaceUrl"] == from["reference"]
    })?;
    let text = |it: &Value| it.as_str().unwrap_or_default().to_owned();
    let is_newer = manifest::is_newer(&text(&listing["version"]), &text(&plugin.record["version"]));
    is_newer.then_some(listing)
}

/// Whether a plugin comes from another repository now than the one that is installed.
fn has_moved(record: &Value, listing: &Value) -> bool {
    let url = |it: &Value| git::Place::of(it["url"].as_str().unwrap_or_default());
    url(&record["source"]) != url(&listing["source"])
}

/// Whether the user went back from this very release.
fn was_left(record: &Value, listing: &Value) -> bool {
    let left = &record["previous"]["contentHash"];
    left.is_string() && *left == listing["release"]["contentHash"]
}

fn update(backend: &Backend) {
    let plugins = &backend.plugins;
    let mut news = Vec::new();
    let listings = plugins.listings();
    for plugin in plugins.installed() {
        let Some(listing) = newer(&plugin, &listings) else {
            continue;
        };
        // What the user has to decide waits for them.
        if state_of(backend, &plugin) == "disabled"
            || has_moved(&plugin.record, listing)
            || was_left(&plugin.record, listing)
            || !listing["needs"].is_null()
        {
            continue;
        }
        let asked = json!({
            "marketplaceSourceId": listing["marketplaceSourceId"], "pluginKey": plugin.key,
            "marketplaceCommit": listing["marketplaceCommit"],
            "resolvedCommit": listing["release"]["commit"], "enableIfData": true,
        });
        match install_listed(backend, &asked) {
            Ok(_) => {
                lock(&plugins.updated).insert(plugin.key.clone(), listing["version"].clone());
                news.push(json!({
                    "pluginKey": plugin.key, "name": listing["name"], "version": listing["version"],
                }));
            }
            Err(error) => eprintln!("[plugins] {} was not updated: {error}", plugin.key),
        }
    }
    if !news.is_empty() {
        let event = json!([{ "state": updates(backend), "updated": news }]);
        backend.emit_all("plugins:autoUpdateChanged", &event);
    }
}

fn updates(backend: &Backend) -> Value {
    json!({ "updated": *lock(&backend.plugins.updated), "needsReview": {} })
}

fn strings(value: &Value) -> Vec<String> {
    let all = value.as_array().into_iter().flatten();
    all.filter_map(|it| it.as_str().map(ToOwned::to_owned))
        .collect()
}

/// Whether the user agreed to a plugin and has not switched it off.
fn is_on(backend: &Backend, plugin: &Installed) -> bool {
    state_of(backend, plugin) == "idle"
}

fn state_of(backend: &Backend, plugin: &Installed) -> &'static str {
    let Ok(manifest) = &plugin.manifest else {
        return "invalid";
    };
    let off = strings(&backend.preferences.setting("disabledPlugins"));
    if off.contains(&plugin.key) || backend.preferences.setting("pluginSystemEnabled") == false {
        return "disabled";
    }
    let agreed = &backend.preferences.setting("pluginConsents")[&plugin.key];
    if plugin.record.is_null() || *agreed == manifest.fingerprint().as_str() {
        "idle"
    } else {
        "pending"
    }
}

fn entry(backend: &Backend, plugin: &Installed) -> Value {
    let state = state_of(backend, plugin);
    let publisher = plugin.key.split('.').next().unwrap_or_default();
    let mut entry = json!({
        "pluginKey": plugin.key, "consentFingerprint": null, "name": plugin.key, "publisher": publisher,
        "version": plugin.record["version"].as_str().unwrap_or("0.0.0"), "status": state,
        "needsReconsent": false, "isDev": false, "official": false, "bundled": false, "capabilities": [],
        "panels": [], "customEditors": [], "newFiles": [], "fonts": [], "commands": [], "statusBarItems": [],
        "hooks": [], "hasWorker": false, "mcpServers": [], "vmRecipes": [], "restarts": 0,
        "source": store::origin(plugin),
    });
    let (Some(source), Ok(manifest)) = (plugin.source(), &plugin.manifest) else {
        entry["error"] = json!(plugin.manifest.as_ref().err());
        return entry;
    };
    for name in [
        "name",
        "version",
        "description",
        "execution",
        "license",
        "homepage",
        "repository",
    ] {
        if manifest.value[name].is_string() {
            entry[name] = manifest.value[name].clone();
        }
    }
    entry["bundled"] = json!(plugin.record.is_null());
    entry["official"] = json!(plugin.record.is_null() || manifest::is_reserved(&plugin.key));
    entry["types"] = json!(manifest.types());
    entry["consentFingerprint"] = json!(manifest.fingerprint());
    if let Some(version) = backend.plugins.rollback_version(&plugin.key) {
        entry["rollbackVersion"] = json!(version);
    }
    if let Some(problem) = backend.plugins.problem(plugin).filter(|_| state == "idle") {
        entry["status"] = json!("errored");
        entry["error"] = json!(problem);
    }
    let agreed = &backend.preferences.setting("pluginConsents")[&plugin.key];
    entry["needsReconsent"] = json!(state == "pending" && agreed.is_string());
    let address = |place: &str| content::address(&plugin.key, &plugin.hash, place);
    let mut images = json!({});
    for place in ["icon", "cover"] {
        if source.file(place).is_some() {
            images[place] = json!({ "url": address(place), "alt": manifest.value[place]["alt"].as_str().unwrap_or_default() });
        }
    }
    let shots = manifest.value["screenshots"]
        .as_array()
        .into_iter()
        .flatten();
    let shots: Vec<Value> = shots
        .enumerate()
        .map(|(at, it)| json!({ "url": address(&format!("screenshot-{at}")), "alt": it["alt"], "caption": it["caption"] }))
        .collect();
    if !shots.is_empty() {
        images["screenshots"] = json!(shots);
    }
    if images.as_object().is_some_and(|it| !it.is_empty()) {
        entry["images"] = images;
    }
    entry["fonts"] = manifest.adds("fonts").iter().enumerate().map(|(at, font)| {
        let faces = font["faces"].as_array().into_iter().flatten().enumerate();
        json!({ "family": font["family"], "faces": faces.map(|(face, it)| json!({
            "url": address(&format!("font-{at}-{face}")),
            "weight": it["weight"].as_str().unwrap_or("400"), "style": it["style"].as_str().unwrap_or("normal"),
        })).collect::<Value>() })
    }).collect();
    entry["newFiles"] = manifest
        .adds("newFiles")
        .iter()
        .map(|it| json!({ "id": it["id"], "title": it["title"], "extension": it["extension"] }))
        .collect();
    entry
}

fn list(backend: &Backend) -> Value {
    let all = backend.plugins.installed();
    let listings = backend.plugins.listings();
    let each = all.iter().map(|plugin| {
        let mut entry = entry(backend, plugin);
        if let Some(listing) = newer(plugin, &listings) {
            entry["update"] = json!({
                "version": listing["version"], "needs": listing["needs"],
                "marketplaceSourceId": listing["marketplaceSourceId"],
                "moved": has_moved(&plugin.record, listing), "left": was_left(&plugin.record, listing),
            });
        }
        entry
    });
    each.collect()
}

/// Tells every window that colours, icons or grammars may be others now.
fn changed(backend: &Backend) {
    backend.emit_all("plugins:changed", &json!([{ "contentPacksChanged": true }]));
}

fn agree(backend: &Backend, key: &str, fingerprint: Option<&str>) {
    let mut agreed = backend.preferences.setting("pluginConsents");
    if !agreed.is_object() {
        agreed = json!({});
    }
    let mut off = strings(&backend.preferences.setting("disabledPlugins"));
    off.retain(|it| it != key);
    match fingerprint {
        Some(fingerprint) => agreed[key] = json!(fingerprint),
        None => off.push(key.to_owned()),
    }
    let updates = json!({ "pluginConsents": agreed, "disabledPlugins": off });
    preferences::change_settings(backend, &updates, None);
}

fn forget(backend: &Backend, key: &str) {
    let mut agreed = backend.preferences.setting("pluginConsents");
    if let Some(agreed) = agreed.as_object_mut() {
        agreed.shift_remove(key);
    }
    let mut off = strings(&backend.preferences.setting("disabledPlugins"));
    off.retain(|it| it != key);
    let mut updates = json!({ "pluginConsents": agreed, "disabledPlugins": off });
    // Installed again, it would otherwise change the colours without being asked.
    let own = format!("plugin:{key}/");
    for (name, usual) in [
        ("pluginAppThemeDark", Value::Null),
        ("pluginAppThemeLight", Value::Null),
        ("pluginIconTheme", Value::Null),
        ("terminalThemeDark", json!("")),
        ("terminalThemeLight", json!("")),
    ] {
        let chosen = backend.preferences.setting(name);
        if chosen.as_str().is_some_and(|it| it.starts_with(&own)) {
            updates[name] = usual;
        }
    }
    let mut palettes = backend.preferences.setting("terminalPluginPalettes");
    if let Some(all) = palettes.as_array_mut() {
        all.retain(|it| !it["id"].as_str().is_some_and(|it| it.starts_with(&own)));
        updates["terminalPluginPalettes"] = palettes;
    }
    preferences::change_settings(backend, &updates, None);
}

/// Everything one kind of content offers, from all plugins that are on.
fn gather(backend: &Backend, read: impl Fn(&Source) -> Result<Vec<Value>, String>) -> Value {
    let all = backend.plugins.installed();
    // One broken file and nothing of that plugin is used; its card says why.
    let fine = |it: &&Installed| is_on(backend, it) && backend.plugins.problem(it).is_none();
    all.iter()
        .filter(fine)
        .filter_map(Installed::source)
        .filter_map(|it| read(&it).ok())
        .flatten()
        .collect()
}

/// One thing of whichever plugin that is on has it.
fn one<T>(
    backend: &Backend,
    id: &str,
    read: impl Fn(&Source) -> Option<Result<T, String>>,
) -> Result<Option<T>, String> {
    let key = id.trim_start_matches("plugin:").split('/').next();
    let plugin = backend.plugins.find(key.unwrap_or_default());
    let plugin = plugin.filter(|it| is_on(backend, it));
    plugin
        .as_ref()
        .and_then(Installed::source)
        .and_then(|it| read(&it))
        .transpose()
}

fn preview(backend: &Backend, source: &str, key: &str) -> Answer {
    let plugins = &backend.plugins;
    let listing = plugins.listing(source, key)?;
    let staged = plugins.stage(&listing)?;
    let mut preview = json!({
        "resolvedCommit": staged.commit, "contentHash": staged.hash,
        "consentFingerprint": staged.manifest.fingerprint(), "manifest": staged.manifest.value,
    });
    for name in [
        "marketplaceSourceId",
        "marketplaceName",
        "marketplaceOwner",
        "marketplaceCommit",
        "pluginKey",
        "source",
        "official",
        "bundled",
        "images",
    ] {
        if !listing[name].is_null() {
            preview[name] = listing[name].clone();
        }
    }
    if let Some(repository) = listing["repository"].as_str() {
        preview["authorRepository"] = json!(repository);
    }
    let known = plugins.find(key).filter(|it| !it.record.is_null());
    if known.is_some_and(|it| has_moved(&it.record, &listing)) {
        preview["repositoryMoved"] = json!(true);
    }
    Ok(preview)
}

/// Installs what a preview showed, and switches content on at once: it cannot do anything.
fn install_listed(backend: &Backend, asked: &Value) -> Answer {
    let plugins = &backend.plugins;
    let text = |name: &str| asked[name].as_str().unwrap_or_default();
    let mut listing = plugins.listing(text("marketplaceSourceId"), text("pluginKey"))?;
    if listing["marketplaceCommit"] != asked["marketplaceCommit"]
        || listing["release"]["commit"] != asked["resolvedCommit"]
    {
        return Err("marketplace changed after preview; review the plugin again".into());
    }
    let sources = plugins.sources();
    let source = sources
        .iter()
        .find(|it| it["id"] == text("marketplaceSourceId"));
    listing["marketplaceRef"] = source
        .map(|it| it["source"]["ref"].clone())
        .unwrap_or_default();
    let staged = plugins.stage(&listing)?;
    let fingerprint = staged.manifest.fingerprint();
    let shown = asked["expectedFingerprint"].as_str();
    let was_on = plugins
        .find(text("pluginKey"))
        .is_none_or(|it| it.manifest.is_err() || state_of(backend, &it) != "disabled");
    let mut answer = plugins.publish(&staged, store::listed(&listing))?;
    let agreed =
        was_on && asked["enableIfData"] == true && shown.is_none_or(|it| it == fingerprint);
    if agreed {
        agree(backend, text("pluginKey"), Some(&fingerprint));
    }
    answer["needsReview"] = json!(!agreed && was_on);
    changed(backend);
    Ok(answer)
}

fn install(backend: &Backend, asked: &Value) -> Answer {
    let plugins = &backend.plugins;
    let text = |name: &str| asked[name].as_str().unwrap_or_default().trim();
    let (staged, source) = if asked["kind"] == "local-path" {
        let staged = plugins.stage_folder(Path::new(text("path")))?;
        (
            staged,
            json!({ "kind": "local-path", "path": text("path") }),
        )
    } else {
        let commit = git::find(text("url"), text("ref"))?.commit;
        if asked["expectedCommit"]
            .as_str()
            .is_some_and(|it| it != commit)
        {
            return Err("the repository changed after it was reviewed".into());
        }
        let staged = plugins.stage_repository(text("url"), &commit)?;
        (
            staged,
            json!({ "kind": "git", "url": text("url"), "ref": text("ref") }),
        )
    };
    let fingerprint = staged.manifest.fingerprint();
    let answer = plugins.publish(&staged, source)?;
    agree(backend, &staged.manifest.key, Some(&fingerprint));
    changed(backend);
    Ok(answer)
}

/// The interface expects a refusal as a value, not as a failed request.
fn told(outcome: Answer) -> Answer {
    Ok(outcome.unwrap_or_else(|error| json!({ "ok": false, "error": error })))
}

pub fn answer(backend: &Backend, call: &Call) -> Option<Reply> {
    let what = call.channel.strip_prefix("plugins:")?;
    let own = backend.clone();
    let asked = call.arg(0).clone();
    let text = |name: &str| call.text(name).to_owned();
    let (key, source) = (text("pluginKey"), text("sourceId"));
    match what {
        "list" => Reply::later(move || Ok(list(&own))),
        "refresh" => Reply::later(move || {
            changed(&own);
            Ok(list(&own))
        }),
        "listThemes" => Reply::later(move || Ok(gather(&own, |it| it.themes()))),
        "listTerminalThemes" => Reply::later(move || Ok(gather(&own, |it| it.terminal_themes()))),
        "listIconThemes" => Reply::later(move || Ok(gather(&own, |it| it.icon_themes()))),
        "listSyntaxes" => Reply::later(move || Ok(gather(&own, |it| it.syntaxes()))),
        "loadIconTheme" => Reply::later(move || {
            let id = asked.as_str().unwrap_or_default();
            Ok(one(&own, id, |it| it.icons(id))?.unwrap_or_default())
        }),
        "loadSyntax" => Reply::later(move || {
            let id = asked.as_str().unwrap_or_default();
            Ok(one(&own, id, |it| it.grammar(id))?.unwrap_or_default())
        }),
        "readNewFileTemplate" => Reply::later(move || {
            let id = asked["newFileId"].as_str().unwrap_or_default();
            Ok(json!(one(&own, &key, |it| it.template(id))?))
        }),
        "listMarketplaces" => Reply::later(move || {
            own.plugins.freshen(false);
            Ok(json!(own.plugins.sources()))
        }),
        "listMarketplacePlugins" => Reply::later(move || {
            own.plugins.freshen(false);
            Ok(json!(own.plugins.listings()))
        }),
        "refreshMarketplaces" => Reply::later(move || {
            if source.is_empty() {
                own.plugins.freshen(true);
                Ok(json!(own.plugins.sources()))
            } else {
                Ok(json!([own.plugins.refresh(&source)?]))
            }
        }),
        "addMarketplace" => Reply::later(move || {
            let text = |name: &str| asked[name].as_str().unwrap_or_default();
            own.plugins.add_source(text("url"), text("ref"))
        }),
        "removeMarketplace" => Reply::later(move || {
            own.plugins.remove_source(&source);
            Ok(json!(own.plugins.sources()))
        }),
        "previewMarketplacePlugin" => Reply::later(move || {
            let source = asked["marketplaceSourceId"].as_str().unwrap_or_default();
            preview(&own, source, &key)
        }),
        "previewMarketplaceUpdate" => Reply::later(move || {
            let installed = own.plugins.find(&key);
            let from = installed.map(|it| it.record["source"]["marketplace"].clone());
            let from = from.unwrap_or_default();
            let same = |it: &&Value| {
                it["source"]["url"] == from["reference"] && it["source"]["ref"] == from["ref"]
            };
            let sources = own.plugins.sources();
            let source = sources.iter().find(same);
            let source = source.ok_or("the catalog this plugin came from is no longer there")?;
            let id = source["id"].as_str().unwrap_or_default();
            own.plugins.refresh(id)?;
            preview(&own, id, &key)
        }),
        "installMarketplacePlugin" => Reply::later(move || told(install_listed(&own, &asked))),
        "install" => Reply::later(move || told(install(&own, &asked))),
        "resolveGitSource" => Reply::later(move || {
            let text = |name: &str| asked[name].as_str().unwrap_or_default().trim();
            Ok(store::pin(text("url"), text("ref")))
        }),
        "getRollbackVersion" => Reply::ok(backend.plugins.previous(&key)["version"].clone()),
        "rollbackMarketplacePlugin" => Reply::later(move || {
            let outcome = own.plugins.go_back(&key);
            if let Ok(answer) = &outcome {
                agree(&own, &key, answer["consentFingerprint"].as_str());
                changed(&own);
            }
            told(outcome)
        }),
        "getInstalledManifest" => Reply::later(move || {
            let manifest = own.plugins.find(&key).and_then(|it| it.manifest.ok());
            Ok(manifest.map(|it| it.value).unwrap_or_default())
        }),
        "remove" => Reply::later(move || {
            own.plugins.remove(&key)?;
            forget(&own, &key);
            changed(&own);
            Ok(list(&own))
        }),
        "consent" => Reply::later(move || {
            let plugin = own.plugins.find(&key).ok_or("unknown plugin")?;
            let current = plugin.manifest?.fingerprint();
            let approves = asked["decision"] == "approve";
            if approves && asked["reviewedFingerprint"] != current.as_str() {
                return Err(format!(
                    "plugin {key} changed since its permissions were reviewed"
                ));
            }
            agree(&own, &key, approves.then_some(&current));
            changed(&own);
            Ok(list(&own))
        }),
        "setEnabled" => Reply::later(move || {
            let mut off = strings(&own.preferences.setting("disabledPlugins"));
            off.retain(|it| *it != key);
            if asked["enabled"] != true {
                off.push(key);
            }
            preferences::change_settings(&own, &json!({ "disabledPlugins": off }), None);
            changed(&own);
            Ok(list(&own))
        }),
        "suggestForFileType" => {
            let kind = asked.as_str().unwrap_or_default().to_owned();
            let editor = call.arg(1) == "editor";
            Reply::later(move || {
                let setting = |name: &str| own.preferences.setting(name);
                let no = strings(&setting("pluginDismissedFileTypes")).contains(&kind);
                if no || editor || setting("pluginFileTypeSuggestions") == false {
                    return Ok(Value::Null);
                }
                let installed = own.plugins.installed();
                let mut manifests = installed.iter().filter_map(|it| it.manifest.as_ref().ok());
                if manifests.any(|it| it.file_types().contains(&kind)) {
                    return Ok(Value::Null);
                }
                let keys: Vec<String> = installed.into_iter().map(|it| it.key).collect();
                Ok(own.plugins.suggestion(&kind, &keys).unwrap_or_default())
            })
        }
        "getAutoUpdateState" => Reply::ok(updates(backend)),
        "getLogs" => Reply::ok(json!([])),
        // Only plugins that run code have these.
        "readPanelEntry" | "readCustomEditorEntry" | "getSettings" | "panelImage" => {
            Reply::ok(Value::Null)
        }
        "editorSaveHook" => Reply::ok(json!({ "kind": "continue", "text": null })),
        "openPanelPush" | "closePanelPush" => Reply::ok(wire::undefined()),
        _ => None,
    }
}
