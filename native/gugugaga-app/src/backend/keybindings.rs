//! The user's shortcuts, in a file they may also edit themselves. What a key does is decided in the
//! page (`gugugaga/host/src/page/shortcuts.ts`), which is told whenever this changes.

use serde_json::{json, Map, Value};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::SystemTime;

use super::{shell, Backend, Call, Reply};
use crate::host::lock;

/// Settings that change what a key does.
const SETTINGS: [&str; 5] = [
    "terminalShortcutPolicy",
    "voice",
    "floatingWorkspaceInSettings",
    "floatingTerminalEnabled",
    "mobileEmulatorEnabled",
];

pub struct Keybindings {
    path: PathBuf,
    generation: AtomicU64,
    /// When the file was changed last, as far as it is known here.
    seen: Mutex<Option<SystemTime>>,
}

impl Keybindings {
    pub fn at(home: &std::path::Path) -> Self {
        Self {
            path: home.join(".gugugaga/keybindings.json"),
            generation: AtomicU64::new(1),
            seen: Mutex::default(),
        }
    }

    fn read(&self) -> Result<Value, String> {
        match std::fs::read_to_string(&self.path) {
            Ok(text) => match serde_json::from_str(text.trim_start_matches('\u{feff}')) {
                Ok(Value::Object(file)) => Ok(Value::Object(file)),
                Ok(_) => Err("The file must contain a JSON object.".into()),
                Err(error) => Err(error.to_string()),
            },
            Err(_) => Ok(json!({
                "version": 1, "keybindings": {}, "platforms": { "darwin": {}, "linux": {}, "win32": {} },
            })),
        }
    }

    fn write(&self, file: &Value) -> Result<(), String> {
        let text = serde_json::to_string_pretty(file).map_err(|error| error.to_string())? + "\n";
        let folder = self.path.parent().unwrap_or(&self.path);
        let part = self.path.with_extension("json.tmp");
        std::fs::create_dir_all(folder)
            .and_then(|()| std::fs::write(&part, text))
            .and_then(|()| std::fs::rename(&part, &self.path))
            .map_err(|error| error.to_string())
    }

    fn ensure(&self) -> Result<(), String> {
        if self.path.exists() {
            Ok(())
        } else {
            self.write(&self.read()?)
        }
    }

    /// Sets the shortcuts of an action on this computer, or goes back to its own.
    fn set(&self, action: &str, bindings: &Value) -> Result<(), String> {
        let mut file = self.read()?;
        for section in ["keybindings", "platforms"] {
            if !file[section].is_object() {
                file[section] = Value::Object(Map::new());
            }
        }
        let plat = crate::platform::PLATFORM;
        if !file["platforms"][plat].is_object() {
            file["platforms"][plat] = Value::Object(Map::new());
        }
        if bindings.is_null() {
            let plat_ptr = format!("/platforms/{plat}");
            for section in [plat_ptr.as_str(), "/keybindings"] {
                let section = file.pointer_mut(section).and_then(Value::as_object_mut);
                let _ = section.and_then(|it| it.shift_remove(action));
            }
        } else {
            file["platforms"][plat][action] = bindings.clone();
        }
        self.write(&file)
    }

    fn snapshot(&self, floating: bool) -> Value {
        let read = self.read();
        let problem = read.as_ref().err().map(|reason| json!({
            "severity": "error", "message": format!("Could not read keybindings file: {reason}"),
        }));
        let file = read.unwrap_or_default();
        let part = |value: &Value| value.as_object().cloned().unwrap_or_default();
        let platform = |name: &str| part(&file["platforms"][name]);
        let plat = crate::platform::PLATFORM;
        let common = part(&file["keybindings"]);
        let mut overrides = common.clone();
        overrides.extend(platform(plat));
        // One shortcut may be written without its list.
        for bindings in overrides.values_mut() {
            if bindings.is_string() {
                *bindings = json!([bindings.take()]);
            }
        }
        json!({
            "path": self.path,
            "platform": plat,
            "exists": self.path.exists(),
            "floatingWorkspaceShortcutsActive": floating,
            "overrides": overrides,
            "defaultOverrides": {},
            "commonOverrides": common,
            "platformOverrides": {
                "darwin": platform("darwin"), "linux": platform("linux"), "win32": platform("win32"),
            },
            "diagnostics": problem.into_iter().collect::<Vec<_>>(),
            "generation": self.generation.load(Ordering::Relaxed),
        })
    }
}

fn snapshot(backend: &Backend) -> Value {
    let on = |name: &str| backend.preferences.setting(name) == true;
    let floating = on("floatingWorkspaceInSettings") && on("floatingTerminalEnabled");
    backend.keybindings.snapshot(floating)
}

/// What the page needs to decide about a key.
fn known(backend: &Backend) -> Value {
    let snapshot = snapshot(backend);
    let setting = |name: &str| backend.preferences.setting(name);
    json!({
        "overrides": snapshot["overrides"],
        "floating": snapshot["floatingWorkspaceShortcutsActive"],
        "simulators": setting("mobileEmulatorEnabled") != false,
        "policy": setting("terminalShortcutPolicy"),
        "voice": setting("voice"),
    })
}

fn publish(backend: &Backend) -> Value {
    backend
        .keybindings
        .generation
        .fetch_add(1, Ordering::Relaxed);
    let snapshot = snapshot(backend);
    backend.emit_all("keybindings:changed", &json!([snapshot]));
    backend.emit_all("gugugaga:shortcuts", &json!([known(backend)]));
    snapshot
}

/// The user may have written in the file with another program while the window was not in front.
pub fn look_again(backend: &Backend) {
    let own = &backend.keybindings;
    let changed = std::fs::metadata(&own.path).and_then(|it| it.modified());
    let changed = changed.ok();
    if std::mem::replace(&mut *lock(&own.seen), changed) != changed {
        publish(backend);
    }
}

pub fn settings_changed(backend: &Backend, updates: &Value) {
    if SETTINGS.iter().any(|it| updates.get(it).is_some()) {
        publish(backend);
    }
}

pub fn answer(backend: &Backend, call: &Call) -> Option<Reply> {
    let own = &backend.keybindings;
    let changed = |done: Result<(), String>| Reply::Now(done.map(|()| publish(backend)));
    Some(match call.channel.as_str() {
        "gugugaga:shortcuts" => Reply::Now(Ok(known(backend))),
        "keybindings:get" => Reply::Now(Ok(snapshot(backend))),
        "keybindings:reload" => changed(Ok(())),
        "keybindings:ensureFile" => changed(own.ensure()),
        "keybindings:setAction" => {
            changed(own.set(call.text("actionId"), &call.arg(0)["bindings"]))
        }
        "keybindings:openFile" | "keybindings:revealFile" => {
            let made = own.ensure().map(|()| publish(backend));
            let path = own.path.to_string_lossy().into_owned();
            let reveal = call.channel == "keybindings:revealFile";
            Reply::Later(Box::new(move || {
                let snapshot = made?;
                if reveal {
                    shell::open(&["-R", &path])?;
                } else if cfg!(windows) {
                    shell::open(&[&path])?;
                } else {
                    shell::open(&["-t", &path])?;
                }
                Ok(snapshot)
            }))
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_what_the_user_wrote() {
        let home = std::env::temp_dir().join(format!("gugugaga-test-{}", super::super::new_id()));
        let own = Keybindings::at(&home);
        std::fs::create_dir_all(own.path.parent().unwrap()).unwrap();
        std::fs::write(
            &own.path,
            r#"{ "note": 1, "keybindings": { "a": "Mod+1", "b": ["Mod+2"] } }"#,
        )
        .unwrap();
        own.set("a", &json!(["Mod+3"])).unwrap();
        let snapshot = own.snapshot(false);
        assert_eq!(
            snapshot["overrides"],
            json!({ "a": ["Mod+3"], "b": ["Mod+2"] })
        );
        own.set("a", &Value::Null).unwrap();
        assert_eq!(own.snapshot(false)["overrides"], json!({ "b": ["Mod+2"] }));
        assert_eq!(own.read().unwrap()["note"], 1);
        std::fs::write(&own.path, "{").unwrap();
        assert!(own.set("a", &json!([])).is_err());
        assert_eq!(own.snapshot(false)["diagnostics"][0]["severity"], "error");
        std::fs::remove_dir_all(home).unwrap();
    }
}
