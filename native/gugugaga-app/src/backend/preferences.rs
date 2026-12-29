//! Settings, how the interface was last arranged, and shortcuts.

use serde_json::{json, Map, Value};
use std::path::Path;

use super::{Backend, Call, Document, Reply};

/// Settings a page may show but never change through the general request.
const PROTECTED: &[&str] = &[
    "pluginConsents",
    "disabledPlugins",
    "telemetry",
    "allowedUncHosts",
];

pub struct Preferences {
    settings: Document,
    ui: Document,
    onboarding: Document,
    /// What applies where the user chose nothing. Only their own choices are saved.
    default_settings: Map<String, Value>,
    default_ui: Map<String, Value>,
}

fn object(text: &str) -> Map<String, Value> {
    serde_json::from_str(text).unwrap_or_default()
}

fn merged(defaults: &Map<String, Value>, chosen: &Value) -> Value {
    let mut all = defaults.clone();
    if let Some(chosen) = chosen.as_object() {
        all.extend(chosen.clone());
    }
    Value::Object(all)
}

impl Preferences {
    pub fn open(state: &Path, home: &Path) -> Self {
        let mut default_settings = object(include_str!("defaults/settings.json"));
        default_settings.insert(
            "workspaceDir".into(),
            json!(home.join("gugugaga/workspaces")),
        );
        let empty = || json!({});
        // Somebody who starts the app for the first time is shown around by the native interface.
        let known = ["settings", "ui", "projects", "onboarding"];
        let is_new = !known
            .iter()
            .any(|it| state.join(it).with_extension("json").exists());
        let preferences = Self {
            settings: Document::open(state, "settings", empty),
            ui: Document::open(state, "ui", empty),
            onboarding: Document::open(state, "onboarding", || {
                json!({
                    "flowVersion": 4,
                    "closedAt": super::now(),
                    "outcome": "completed",
                    "lastCompletedStep": 5,
                    "checklist": {},
                })
            }),
            default_settings,
            default_ui: object(include_str!("defaults/ui.json")),
        };
        if is_new {
            let onboarding = &preferences.onboarding;
            onboarding.change(|it| it["guide"] = json!("due"));
        }
        preferences
    }

    pub fn settings(&self) -> Value {
        merged(&self.default_settings, &self.settings.read())
    }

    pub fn setting(&self, name: &str) -> Value {
        let chosen = self.settings.read().get(name).cloned();
        chosen
            .or_else(|| self.default_settings.get(name).cloned())
            .unwrap_or_default()
    }

    pub fn ui(&self) -> Value {
        merged(&self.default_ui, &self.ui.read())
    }

    pub fn change_ui(&self, updates: &Value) {
        self.ui.change(|ui| extend(ui, updates));
    }

    /// Takes over what the user has seen of what agents did, pane by pane.
    fn change_marks(&self, patch: &Value) {
        self.ui.change(|ui| mark(ui, patch, super::now()));
    }

    pub fn flush(&self) {
        for document in [&self.settings, &self.ui, &self.onboarding] {
            document.flush();
        }
    }
}

/// When the user looked at a pane, when they put it away, and the turns they want to come back to.
const READ: &str = "acknowledgedAgentsByPaneKey";
const MARKS: [&str; 3] = [
    READ,
    "activityClearedAtByPaneKey",
    "manuallyUnreadTurnsByPaneKey",
];
/// With more marks than this, the oldest go until so many are left.
const MOST: usize = 500;
const LEFT: usize = 450;

fn mark(ui: &mut Value, patch: &Value, now: u64) {
    for name in MARKS {
        let Some(changes) = patch[name].as_object() else {
            continue;
        };
        if !ui[name].is_object() {
            ui[name] = json!({});
        }
        let Some(all) = ui[name].as_object_mut() else {
            continue;
        };
        for (pane, at) in changes {
            let Some(at) = at.as_u64().filter(|it| *it > 0) else {
                all.remove(pane);
                continue;
            };
            // A clock that is ahead must not hide what is still to come, and nobody looks less than
            // they did already.
            let before = all
                .get(pane)
                .and_then(Value::as_u64)
                .filter(|_| name == READ);
            let at = at.min(now).max(before.unwrap_or(0).min(now));
            all.insert(pane.clone(), json!(at));
        }
        if all.len() > MOST {
            let mut ages: Vec<u64> = all.values().filter_map(Value::as_u64).collect();
            ages.sort_unstable();
            let oldest = ages[ages.len() - LEFT];
            all.retain(|_, at| at.as_u64().is_some_and(|it| it >= oldest));
        }
    }
}

fn extend(document: &mut Value, updates: &Value) {
    if let (Some(all), Some(updates)) = (document.as_object_mut(), updates.as_object()) {
        for (name, value) in updates {
            all.insert(name.clone(), value.clone());
        }
    }
}

pub fn answer(backend: &Backend, call: &Call) -> Option<Reply> {
    let preferences = &backend.preferences;
    Reply::ok(match call.channel.as_str() {
        "settings:get" | "settings:get-sync" => preferences.settings(),
        "settings:set" => {
            let mut updates = call.arg(0).clone();
            if let Some(updates) = updates.as_object_mut() {
                updates.retain(|name, _| !PROTECTED.contains(&name.as_str()));
            }
            change_settings(backend, &updates, Some(call.window));
            preferences.settings()
        }
        "settings:set-active-runtime-environment-preference" => {
            let id = call.arg(0)["environmentId"].clone();
            change_settings(
                backend,
                &json!({ "activeRuntimeEnvironmentId": id }),
                Some(call.window),
            );
            preferences.settings()
        }
        "settings:listFonts" => return Reply::later(|| Ok(json!(super::shell::fonts()))),
        "settings:file-status" => Value::Null,
        "settings:get-agent-hook-rows" => json!([]),
        "ui:get" => preferences.ui(),
        "ui:set" => {
            preferences.change_ui(call.arg(0));
            backend.emit_all("ui:stateChanged", &json!([preferences.ui()]));
            return Reply::done();
        }
        "ui:patchActivityMarks" => {
            preferences.change_marks(call.arg(0));
            let told = json!([preferences.ui()]);
            backend.emit_others(call.window, "ui:stateChanged", &told);
            return Reply::done();
        }
        "ui:recordFeatureInteraction" => {
            let id = call.arg(0).as_str().unwrap_or_default().to_owned();
            let mut interactions = preferences.ui()["featureInteractions"].clone();
            let count = interactions[&id]["interactionCount"].as_u64().unwrap_or(0);
            interactions[&id] = json!({
                "firstInteractedAt": interactions[&id]["firstInteractedAt"].as_u64().unwrap_or_else(super::now),
                "interactionCount": count + 1,
            });
            preferences.change_ui(&json!({ "featureInteractions": interactions }));
            preferences.ui()
        }
        "onboarding:get" => preferences.onboarding.read().clone(),
        "onboarding:update" => {
            preferences
                .onboarding
                .change(|onboarding| extend(onboarding, call.arg(0)));
            preferences.onboarding.read().clone()
        }
        _ => return None,
    })
}

/// Saves settings and tells every window but the one that already shows them.
pub fn change_settings(backend: &Backend, updates: &Value, origin: Option<u32>) {
    backend
        .preferences
        .settings
        .change(|settings| extend(settings, updates));
    if let Some(theme) = updates["theme"].as_str() {
        backend.tell_shell(json!({ "op": "app.theme", "name": theme }));
    }
    backend.emit_others(origin.unwrap_or(0), "settings:changed", &json!([updates]));
    super::keybindings::settings_changed(backend, updates);
    if updates["notifications"].is_object() {
        super::attention::count(backend);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembers_what_was_seen() {
        let mut ui = json!({});
        mark(&mut ui, &json!({ READ: { "a": 5, "b": 90 } }), 50);
        // Not later than now, and never earlier than before.
        assert_eq!(ui[READ], json!({ "a": 5, "b": 50 }));
        mark(&mut ui, &json!({ READ: { "a": 3, "b": null } }), 60);
        assert_eq!(ui[READ], json!({ "a": 5 }));
        let cleared = MARKS[1];
        mark(&mut ui, &json!({ cleared: { "a": 9 } }), 60);
        mark(&mut ui, &json!({ cleared: { "a": 4 } }), 60);
        assert_eq!(ui[cleared], json!({ "a": 4 }));
        let many: Map<String, Value> = (1..=MOST).map(|it| (it.to_string(), json!(it))).collect();
        mark(&mut ui, &json!({ READ: many }), 9000);
        let left = ui[READ].as_object().unwrap();
        assert!(left.len() <= LEFT && left.contains_key("500") && !left.contains_key("1"));
    }

    #[test]
    fn saves_only_what_was_chosen() {
        let folder = std::env::temp_dir().join(format!("gugugaga-test-{}", super::super::new_id()));
        let preferences = Preferences::open(&folder, Path::new("/home"));
        assert_eq!(preferences.setting("theme"), "system");
        preferences
            .settings
            .change(|settings| extend(settings, &json!({ "theme": "dark" })));
        preferences.flush();
        let again = Preferences::open(&folder, Path::new("/home"));
        assert_eq!(again.setting("theme"), "dark");
        assert_eq!(again.settings()["terminalFontSize"], 14);
        assert_eq!(*again.settings.read(), json!({ "theme": "dark" }));
        std::fs::remove_dir_all(folder).unwrap();
    }
}
