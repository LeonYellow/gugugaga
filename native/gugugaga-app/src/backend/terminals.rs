//! Terminals as the interface uses them: started for a pane, attached to by whoever shows it.

use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use super::layout::{Effects, Leaf, Place};
use super::{
    document::write_whole, new_id, programs, shell, wire, wrappers, Answer, Backend, Call, Reply,
};
use crate::host::lock;
use crate::report;
use crate::terminals::link::{Event, Link};

/// How long a window waits for a pane that is being started.
const START_LIMIT: Duration = Duration::from_secs(20);
/// What runs in a shell for less than this is nothing the user started.
const MOMENT: Duration = Duration::from_millis(150);

#[derive(Default)]
pub struct Terminals {
    link: OnceLock<Link>,
    /// Terminals the user has typed into. One that fails before that stays, so its error is seen.
    used: Mutex<HashSet<String>>,
    /// Who looks at each terminal.
    views: Mutex<HashMap<String, View>>,
}

/// What a window does with a terminal it knows. Several can show the same one.
#[derive(Clone, Copy, Default)]
struct Sight {
    hidden: bool,
    /// Something reads along although nobody looks.
    read: bool,
}

/// Whether anybody needs to be told what a terminal prints.
#[derive(Default)]
struct View {
    windows: HashMap<u32, Sight>,
    /// Hidden for the terminal process too: it keeps the screen and answers programs by itself.
    away: bool,
    /// Counts the times output was missed, so the interface can tell them apart.
    missed: u64,
}

impl View {
    /// What changes for the terminal process, if anything does.
    fn turn(&mut self) -> Option<&'static str> {
        let away = self.windows.values().all(|it| it.hidden && !it.read);
        let changed = std::mem::replace(&mut self.away, away) != away;
        changed.then_some(if away { "hide" } else { "show" })
    }
}

/// What to run in a new terminal besides the shell.
#[derive(Default)]
pub struct Launch {
    pub command: Option<String>,
    pub env: Map<String, Value>,
    /// Instead of the folder its tab was made with.
    pub folder: Option<String>,
}

impl Terminals {
    fn link(&self, backend: &Backend) -> &Link {
        self.link.get_or_init(|| {
            let own = backend.clone();
            Link::new(&backend.data, move |event| own.terminals.hear(&own, event))
        })
    }

    fn hear(&self, backend: &Backend, event: Event) {
        match event {
            Event::Printed { id, sequence, text } => {
                let length = text.encode_utf16().count();
                let data =
                    json!([{ "id": id, "data": text, "seq": sequence, "rawLength": length }]);
                backend.emit_all("pty:data", &data);
            }
            Event::Shown {
                id,
                sequence,
                missed,
            } => {
                if missed {
                    let episode = {
                        let mut views = lock(&self.views);
                        let view = views.entry(id.clone()).or_default();
                        view.missed += 1;
                        view.missed
                    };
                    let gap = json!([{
                        "id": id, "reason": "unhide", "markerSeq": sequence, "hiddenDropEpisode": episode,
                    }]);
                    backend.emit_all("pty:modelRestoreNeeded", &gap);
                }
            }
            Event::Stirred { id } => {
                backend.emit_all("pty:hiddenOutputActivity", &json!([{ "ids": [id] }]));
            }
            Event::Facts {
                id,
                sequence,
                mut facts,
            } => {
                let place = backend.layout.find(&id);
                if let Some(facts) = facts.as_array_mut() {
                    facts.retain(|fact| {
                        let program = fact["kind"] == "program";
                        if let Some(place) = place.as_ref().filter(|_| program) {
                            backend.agents.program(backend, place, fact);
                        }
                        !program
                    });
                    if facts.is_empty() {
                        return;
                    }
                }
                if let Some(place) = place.as_ref() {
                    for fact in facts.as_array().into_iter().flatten() {
                        match fact["kind"].as_str() {
                            Some("bell") => super::attention::rang(backend, place, &id),
                            _ => backend.agents.seems(backend, place, &id, fact),
                        }
                    }
                }
                let mut batch = json!({ "ptyId": id, "seq": sequence, "facts": facts });
                if let Some(place) = place {
                    batch["paneKey"] = json!(place.key());
                    batch["worktreeId"] = json!(place.workspace);
                    batch["tabId"] = json!(place.tab);
                }
                backend.emit_all("pty:sideEffect", &json!([batch]));
            }
            Event::Ended {
                id,
                incarnation,
                code,
            } => {
                let exit = json!({ "id": id, "code": code, "incarnationId": incarnation, "hostId": "local" });
                self.ended(backend, &id, &incarnation, code, exit);
            }
            Event::Lost => {
                self.link(backend).disconnected();
                lock(&self.views).clear();
                for (place, id) in backend.layout.bound() {
                    let incarnation = backend.layout.leaf(&place).and_then(|it| it.incarnation);
                    backend.layout.change_leaf(backend, &place, unbind);
                    let exit = json!([{
                        "id": id, "code": -1, "incarnationId": incarnation, "hostId": "local", "hostLost": true,
                    }]);
                    backend.emit_all("pty:exit", &exit);
                }
            }
        }
    }

    fn ended(&self, backend: &Backend, id: &str, incarnation: &str, code: i32, exit: Value) {
        let used = lock(&self.used).remove(id);
        lock(&self.views).remove(id);
        let place = backend.layout.find(id).filter(|place| {
            let leaf = backend.layout.leaf(place);
            leaf.is_some_and(|leaf| leaf.incarnation.as_deref() == Some(incarnation))
        });
        if let Some(place) = place {
            backend.agents.forget(backend, &place.key());
            if code != 0 && !used {
                backend.layout.change_leaf(backend, &place, |leaf| {
                    leaf.status = Some("exited");
                    leaf.exit_code = Some(code);
                });
            } else {
                let close = json!({
                    "type": "closePane",
                    "workspace": place.workspace,
                    "tabId": place.tab,
                    "leafId": place.leaf,
                });
                backend.layout.change_leaf(backend, &place, unbind);
                backend.layout.apply(backend, &close);
            }
        }
        backend.emit_all("pty:exit", &json!([exit]));
    }

    /// Finds out which terminals outlasted the last run of the app.
    pub fn find_again(&self, backend: &Backend) {
        let bound = backend.layout.bound();
        let link = self.link(backend);
        let alive: Vec<Value> = if link.find() {
            let list = link.ask(json!({ "op": "list" })).unwrap_or_default();
            list.as_array().cloned().unwrap_or_default()
        } else {
            Vec::new()
        };
        let mut known = Vec::new();
        for (place, id) in bound {
            let found = alive.iter().find(|it| it["terminal"] == id.as_str());
            if let Some(found) = found {
                known.push((place.clone(), found["program"].clone()));
            }
            // The computer was restarted, and an agent can go on where it was.
            let resume = backend.agents.left(&place.key());
            backend
                .layout
                .change_leaf(backend, &place, |leaf| match found {
                    Some(found) => {
                        leaf.incarnation = found["incarnation"].as_str().map(Into::into);
                    }
                    None => {
                        unbind(leaf);
                        leaf.resume = resume.or(leaf.resume.take());
                    }
                });
        }
        backend.agents.restore(&known);
    }

    /// A window that showed terminals is gone. Those nobody else looks at run by themselves.
    pub fn unseen(&self, window: u32) {
        let mut views = lock(&self.views);
        let link = self.link.get().filter(|link| link.is_connected());
        for (id, view) in views.iter_mut() {
            let was_there = view.windows.remove(&window).is_some();
            if let Some(op) = view.turn().filter(|_| was_there) {
                if let Some(link) = link {
                    link.tell(&json!({ "op": op, "terminal": id }));
                }
            }
        }
    }

    /// Takes what a window says of its view of a terminal, and tells the terminal process when that
    /// changes whether anybody follows it.
    fn view(&self, backend: &Backend, id: &str, window: u32, change: impl FnOnce(&mut Sight)) {
        let mut views = lock(&self.views);
        let view = views.entry(id.to_owned()).or_default();
        change(view.windows.entry(window).or_default());
        if let Some(op) = view.turn() {
            self.link(backend)
                .tell(&json!({ "op": op, "terminal": id }));
        }
    }

    /// Whether anything but the shell runs in a terminal.
    pub fn runs_something(&self, backend: &Backend, id: &str) -> bool {
        let found = self.processes(backend, id).unwrap_or_default();
        found["children"].as_u64().unwrap_or(0) > 0
    }

    /// Stops and starts what a change of the layout asks for.
    pub fn carry_out(&self, backend: &Backend, effects: Effects) {
        for id in &effects.stop {
            self.stop(backend, id);
        }
        for key in effects.start {
            let place = {
                let all = backend.layout.read();
                all.iter().find_map(|(workspace, it)| {
                    let (tab, leaf) = key.rsplit_once(':')?;
                    it.tab(tab)?;
                    Some(Place {
                        workspace: workspace.clone(),
                        tab: tab.into(),
                        leaf: leaf.into(),
                    })
                })
            };
            if let Some(place) = place {
                self.start(backend, place, Launch::default());
            }
        }
    }

    /// Starts a pane's terminal in the background. The layout says how it went. An agent that was in it
    /// when its last one ended goes on, unless there is something else to run.
    fn start(&self, backend: &Backend, place: Place, launch: Launch) {
        let mut resume = None;
        backend.layout.change_leaf(backend, &place, |leaf| {
            leaf.status = Some("starting");
            leaf.reason = None;
            resume = leaf.resume.take();
        });
        let resume = resume.filter(|_| launch.command.is_none());
        let again = resume.and_then(|it| super::steering::again(backend, &place, &it));
        let launch = again.unwrap_or(launch);
        let own = backend.clone();
        std::thread::spawn(move || {
            let creation = own.layout.creation(&place);
            let folder = launch
                .folder
                .as_deref()
                .or_else(|| creation.get("startupCwd").and_then(Value::as_str))
                .map(ToOwned::to_owned)
                .or_else(|| own.workspace_folder(&place.workspace))
                .unwrap_or_default();
            let id = format!("{}@@{}", place.workspace, &new_id()[..8]);
            let shell = creation.get("shellOverride").and_then(Value::as_str);
            let size = own
                .layout
                .leaf(&place)
                .and_then(|leaf| leaf.grid)
                .unwrap_or((120, 40));
            let started =
                own.terminals
                    .spawn(&own, &id, Some(&place), &folder, shell, size, launch);
            own.layout.change_leaf(&own, &place, |leaf| match &started {
                Ok(terminal) => {
                    leaf.pty = Some(id.clone());
                    leaf.incarnation = terminal["incarnation"].as_str().map(Into::into);
                    leaf.generation += 1;
                    leaf.status = None;
                }
                Err(error) => {
                    leaf.status = Some("failed");
                    leaf.reason = Some(error.clone());
                }
            });
            if own.layout.leaf(&place).is_none() {
                // Its pane was closed meanwhile.
                own.terminals.stop(&own, &id);
            }
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn(
        &self,
        backend: &Backend,
        id: &str,
        place: Option<&Place>,
        folder: &str,
        shell: Option<&str>,
        (columns, rows): (u16, u16),
        launch: Launch,
    ) -> Answer {
        let setting = backend.preferences.setting("terminalDefaultShell");
        let shell = shell
            .or(setting.as_str())
            .filter(|it| !it.trim().is_empty())
            .map_or_else(programs::shell, Into::into);
        let mut env = environment();
        let mut program = vec![shell.clone()];
        let shell_name = shell
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let wrappers_dir = wrappers::folder(&backend.data);
        // `zsh` and Unix `bash` prepend `$GUGUGAGA_BIN` after user profile scripts run; all other
        // shells (`pwsh`, `powershell`, `cmd`, Windows `bash.exe`, `fish`, `nu`, `sh`) need our
        // wrapper directory prepended to `PATH` directly so `gugugaga` and agent hooks work.
        let shell_prepends_wrapper =
            shell_name == "zsh" || (shell_name == "bash" && !cfg!(windows));
        if !shell_prepends_wrapper {
            let sep = if cfg!(windows) { ';' } else { ':' };
            let w_str = wrappers_dir.to_string_lossy();
            let cur_path = env.get("PATH").and_then(Value::as_str).unwrap_or_default();
            let next_path = if cur_path.is_empty() {
                w_str.into_owned()
            } else {
                format!("{w_str}{sep}{cur_path}")
            };
            env.insert("PATH".into(), json!(next_path));
        }
        match shell_name.as_str() {
            "zsh" | "zsh.exe" => {
                if let Some(own) = env.remove("ZDOTDIR") {
                    env.insert("GUGUGAGA_ZDOTDIR".into(), own);
                }
                env.insert("ZDOTDIR".into(), json!(shell_files(backend)?.join("zsh")));
                program.push("-l".into());
            }
            "bash" | "bash.exe" => {
                if cfg!(windows) {
                    program.push("--login".into());
                } else {
                    program.push("--rcfile".into());
                    program.push(
                        shell_files(backend)?
                            .join("bash/rcfile")
                            .to_string_lossy()
                            .into_owned(),
                    );
                }
            }
            "pwsh" | "pwsh.exe" | "powershell" | "powershell.exe" => {
                program.push("-NoLogo".into());
            }
            "cmd" | "cmd.exe" => {}
            _ => {
                if !cfg!(windows) {
                    program.push("-l".into());
                }
            }
        }
        if let Some(place) = place {
            env.insert(report::PANE.into(), json!(place.key()));
            env.insert("GUGUGAGA_TAB_ID".into(), json!(place.tab));
            env.insert("GUGUGAGA_WORKTREE_ID".into(), json!(place.workspace));
            env.insert("GUGUGAGA_WORKSPACE_ID".into(), json!(place.workspace));
        }
        env.insert(report::SOCKET.into(), json!(backend.door.socket));
        env.insert("GUGUGAGA_BIN".into(), json!(wrappers_dir));
        for (k, v) in launch.env {
            if k.eq_ignore_ascii_case("PATH") {
                env.insert("PATH".into(), v);
            } else {
                env.insert(k, v);
            }
        }
        let command = launch
            .command
            .as_deref()
            .map(|cmd| adapt_terminal_command(cmd, &shell_name));
        let rows_kept = backend.preferences.setting("terminalScrollbackRows");
        let incarnation = new_id();
        let started = self.link(backend).ask(json!({
            "op": "start",
            "terminal": id,
            "incarnation": incarnation,
            "program": program,
            "env": env,
            "folder": folder,
            "cols": columns,
            "rows": rows,
            "history": rows_kept,
            "command": command,
        }))?;
        let spawned = json!([{ "id": id, "incarnationId": incarnation, "hostId": "local" }]);
        backend.emit_all("pty:spawned", &spawned);
        Ok(started)
    }

    pub fn stop(&self, backend: &Backend, id: &str) {
        self.link(backend)
            .tell(&json!({ "op": "stop", "terminal": id }));
    }

    /// Asks the terminal process about one terminal.
    pub fn look(&self, backend: &Backend, id: &str, lines: usize) -> Answer {
        self.link(backend)
            .ask(json!({ "op": "look", "terminal": id, "lines": lines }))
    }

    pub fn list(&self, backend: &Backend) -> Vec<Value> {
        let all = self
            .link(backend)
            .ask(json!({ "op": "list" }))
            .unwrap_or_default();
        all.as_array().cloned().unwrap_or_default()
    }

    pub fn write(&self, backend: &Backend, id: &str, text: &str) {
        self.link(backend).write(id, text);
    }

    /// Opens a terminal tab with something running in it.
    pub fn create(&self, backend: &Backend, params: &Value) -> Answer {
        let command = &params["windowTabCreate"];
        let command = if command.is_object() {
            command.clone()
        } else {
            json!({
                "type": "createTerminalTab",
                "workspace": params["worktree"].as_str().unwrap_or_default().trim_start_matches("id:"),
                "tabId": params["tabId"],
                "leafId": params["leafId"],
                "title": params["title"],
            })
        };
        let folder = params["cwd"].as_str().filter(|it| !it.is_empty());
        let (place, sequence) = self.open(backend, &command, params, folder.map(Into::into))?;
        let (id, incarnation) = started(backend, &place)?;
        let mut terminal = json!({
            "executionHostId": "local",
            "hostPlatform": crate::platform::PLATFORM,
            "incarnationId": incarnation,
            "handle": handle(&place),
            "tabId": place.tab,
            "paneKey": place.key(),
            "ptyId": id,
            "worktreeId": place.workspace,
            "savedStartupCwd": backend.workspace_folder(&place.workspace),
            "title": null,
            "surface": "background",
        });
        for name in ["launchConfig", "launchAgent", "launchToken"] {
            if let Some(value) = params.get(name) {
                terminal[name] = value.clone();
            }
        }
        Ok(json!({ "terminal": terminal, "frameSeq": sequence }))
    }

    /// Splits a pane. The new one starts where the first one is now.
    pub fn split(&self, backend: &Backend, params: &Value) -> Answer {
        let pane = &params["pane"];
        let text = |name: &str| pane[name].as_str().unwrap_or_default().to_owned();
        let source = Place {
            workspace: text("worktreeId"),
            tab: text("tabId"),
            leaf: text("leafId"),
        };
        let folder = match params["cwd"].as_str() {
            Some(folder) => Some(folder.to_owned()),
            None => {
                let terminal = backend.layout.leaf(&source).and_then(|leaf| leaf.pty);
                let now = terminal.and_then(|id| self.folder(backend, &id));
                now.or_else(|| params["inheritCwd"]["fallback"].as_str().map(Into::into))
            }
        };
        let command = json!({
            "type": "splitPane",
            "workspace": source.workspace,
            "tabId": source.tab,
            "leafId": source.leaf,
            "newLeafId": params["newLeafId"],
            "direction": params["direction"],
        });
        let (place, sequence) = self.open(backend, &command, params, folder)?;
        started(backend, &place)?;
        let split = json!({ "handle": handle(&place), "tabId": place.tab, "leafId": place.leaf });
        Ok(json!({ "split": split, "frameSeq": sequence }))
    }

    /// Carries out a layout command that makes a pane, and starts the terminal in it.
    fn open(
        &self,
        backend: &Backend,
        command: &Value,
        params: &Value,
        folder: Option<String>,
    ) -> Result<(Place, Value), String> {
        let (reply, effects) = backend.layout.apply(backend, command);
        if reply["ok"] != true {
            return Err(reply["code"].as_str().unwrap_or("invalid_params").into());
        }
        let result = &reply["result"];
        let text = |name: &str| {
            let value = result[name].as_str().or_else(|| command[name].as_str());
            value.unwrap_or_default().to_owned()
        };
        let place = Place {
            workspace: text("workspace"),
            tab: text("tabId"),
            leaf: text("leafId"),
        };
        if !effects.start.is_empty() {
            backend.agents.launched(&place, params);
            let launch = Launch {
                command: params["command"].as_str().map(Into::into),
                env: params["env"].as_object().cloned().unwrap_or_default(),
                folder,
            };
            self.start(backend, place.clone(), launch);
        }
        Ok((place, reply["frameSeq"].clone()))
    }

    /// Where the shell of a terminal is.
    fn folder(&self, backend: &Backend, id: &str) -> Option<String> {
        let all = self.link(backend).ask(json!({ "op": "list" })).ok()?;
        let found = all.as_array()?.iter().find(|it| it["terminal"] == id)?;
        found["folder"]
            .as_str()
            .filter(|it| !it.is_empty())
            .map(Into::into)
    }

    /// Ends the terminals of a workspace that is gone.
    pub fn abandon(&self, backend: &Backend, workspace: &str) {
        for (place, _) in backend.layout.bound() {
            if place.workspace == workspace {
                backend.agents.forget(backend, &place.key());
            }
        }
        for id in backend.layout.remove(backend, workspace) {
            self.stop(backend, &id);
        }
    }

    /// What a window needs to show a terminal from here on.
    fn attach(&self, backend: &Backend, id: &str) -> Answer {
        let shown = self
            .link(backend)
            .ask(json!({ "op": "attach", "terminal": id }))?;
        Ok(json!({
            "id": id,
            "incarnationId": shown["incarnation"],
            "launchNote": null,
            "pid": shown["process"],
            "wslDistro": null,
            "snapshot": shown["text"],
            "snapshotCols": shown["cols"],
            "snapshotRows": shown["rows"],
            "providerSequence": { "value": shown["sequence"], "generation": "continued", "connection": 1 },
            "snapshotKittyKeyboardFlags": shown["keyboard"],
            "isAlternateScreen": shown["alternate"],
            "isReattach": true,
            "snapshotSeq": shown["sequence"],
        }))
    }

    fn attach_pane(&self, backend: &Backend, request: &Value) -> Answer {
        let text = |name: &str| request[name].as_str().unwrap_or_default().to_owned();
        let place = Place {
            workspace: text("worktreeId"),
            tab: text("tabId"),
            leaf: text("leafId"),
        };
        if backend.layout.leaf(&place).is_none() {
            return Ok(json!({ "state": "unknown" }));
        }
        let settled = backend
            .layout
            .wait_for(&place, START_LIMIT, |leaf| match leaf {
                None => Some(Err(json!({ "state": "unstarted" }))),
                Some(leaf) => match (leaf.status, &leaf.pty) {
                    (Some("starting"), _) => None,
                    (Some(state), _) => Some(Err(json!({
                        "state": state, "reason": leaf.reason, "exitCode": leaf.exit_code,
                    }))),
                    (None, Some(id)) => Some(Ok(id.clone())),
                    (None, None) => Some(Err(json!({ "state": "unstarted" }))),
                },
            });
        match settled {
            Some(Ok(id)) => {
                Ok(json!({ "state": "attached", "terminal": self.attach(backend, &id)? }))
            }
            Some(Err(miss)) => Ok(miss),
            None => {
                Ok(json!({ "state": "failed", "reason": "The terminal did not start in time" }))
            }
        }
    }

    /// Attaches to a terminal, or starts one for a pane the interface made by itself.
    fn spawn_for_page(&self, backend: &Backend, request: &Value) -> Answer {
        let text = |name: &str| request[name].as_str().filter(|it| !it.is_empty());
        if let Some(id) = text("sessionId") {
            match self.attach(backend, id) {
                Err(_) if request["attachOnlyView"] != true => {}
                attached => return attached,
            }
        }
        let workspace = text("worktreeId").unwrap_or_default();
        let place = text("tabId").zip(text("leafId")).map(|(tab, leaf)| Place {
            workspace: workspace.into(),
            tab: tab.into(),
            leaf: leaf.into(),
        });
        let id = format!("{workspace}@@{}", &new_id()[..8]);
        let number = |name: &str, otherwise: u16| {
            request[name]
                .as_u64()
                .map_or(otherwise, |it| it.min(2000) as u16)
        };
        let launch = Launch {
            command: text("command").map(Into::into),
            env: request["env"].as_object().cloned().unwrap_or_default(),
            folder: None,
        };
        let folder = text("cwd")
            .map(ToOwned::to_owned)
            .or_else(|| backend.workspace_folder(workspace))
            .unwrap_or_else(|| backend.home.to_string_lossy().into_owned());
        let size = (number("cols", 80), number("rows", 24));
        self.spawn(
            backend,
            &id,
            place.as_ref(),
            &folder,
            text("shellOverride"),
            size,
            launch,
        )?;
        if let Some(place) = place {
            backend.layout.change_leaf(backend, &place, |leaf| {
                leaf.pty = Some(id.clone());
                leaf.generation += 1;
                leaf.status = None;
            });
        }
        let mut attached = self.attach(backend, &id)?;
        attached["isReattach"] = json!(false);
        Ok(attached)
    }

    /// The program in a terminal's foreground, as the user knows it.
    pub fn foreground(&self, backend: &Backend, id: &str) -> Option<String> {
        let found = self.processes(backend, id).ok()?;
        found["foreground"].as_str().map(Into::into)
    }

    /// Whether something runs in the shells of these terminals, and the folders they are in.
    pub fn activity(&self, backend: &Backend, ids: &[String]) -> Vec<(bool, Option<String>)> {
        let runs = |id: &String| {
            let found = self.processes(backend, id).unwrap_or_default();
            found["children"].as_u64().unwrap_or(0) > 0
        };
        let mut busy: Vec<bool> = ids.iter().map(runs).collect();
        if busy.contains(&true) {
            // Shells run something for a moment when they start or show a prompt.
            std::thread::sleep(MOMENT);
            let still = |(busy, id): (bool, &String)| busy && runs(id);
            busy = busy.into_iter().zip(ids).map(still).collect();
        }
        let folders = ids.iter().map(|it| self.folder(backend, it));
        busy.into_iter().zip(folders).collect()
    }

    fn processes(&self, backend: &Backend, id: &str) -> Answer {
        self.link(backend)
            .ask(json!({ "op": "process", "terminal": id }))
    }
}

/// Waits until a pane has its terminal: the terminal's id and which one of that id it is.
fn started(backend: &Backend, place: &Place) -> Result<(String, Option<String>), String> {
    backend
        .layout
        .wait_for(place, START_LIMIT, |leaf| match leaf {
            Some(Leaf {
                pty: Some(id),
                status: None,
                incarnation,
                ..
            }) => Some(Ok((id.clone(), incarnation.clone()))),
            Some(Leaf {
                status: Some("failed"),
                reason,
                ..
            }) => Some(Err(reason.clone().unwrap_or_default())),
            None => Some(Err("The pane was closed".into())),
            _ => None,
        })
        .ok_or("The terminal did not start in time")?
}

fn unbind(leaf: &mut Leaf) {
    leaf.pty = None;
    leaf.incarnation = None;
    leaf.status = None;
}

/// The name a program in a pane is addressed by, the same for as long as the pane exists.
pub fn handle(place: &Place) -> String {
    format!("term_{}", place.leaf)
}

/// Adapts a canonical agent launch command line (`"..." ... "$GUGUGAGA_PROMPT"`) to the syntax of
/// the local shell running in the terminal (`pwsh`/`powershell` vs `cmd.exe` vs POSIX shells).
fn adapt_terminal_command(cmd: &str, shell_name: &str) -> String {
    match shell_name {
        "pwsh" | "pwsh.exe" | "powershell" | "powershell.exe" => {
            let mut out = cmd.replace("\"$GUGUGAGA_PROMPT\"", "\"$env:GUGUGAGA_PROMPT\"");
            let trimmed = out.trim_start();
            if trimmed.starts_with('"') || trimmed.starts_with('\'') {
                out = format!("& {trimmed}");
            }
            out
        }
        "cmd" | "cmd.exe" => cmd.replace("\"$GUGUGAGA_PROMPT\"", "\"%GUGUGAGA_PROMPT%\""),
        _ => cmd.to_owned(),
    }
}

fn environment() -> Map<String, Value> {
    // Seed with the hydrated login-shell / Registry environment (including discovered CLI PATH
    // directories) so terminals launched from Finder/Dock/Explorer always find installed agents.
    let hydrated = programs::environment();
    let mut env: Map<String, Value> = hydrated
        .iter()
        .filter(|(name, _)| {
            !name.starts_with("GUGUGAGA_") && *name != "SHLVL" && !name.eq_ignore_ascii_case("PATH")
        })
        .map(|(name, value)| (name.clone(), value.clone().into()))
        .collect();
    for (name, value) in std::env::vars() {
        if name.starts_with("GUGUGAGA_") || name == "SHLVL" || name.eq_ignore_ascii_case("PATH") {
            continue;
        }
        env.entry(name).or_insert_with(|| value.into());
    }
    if let Some(hydrated_path) = hydrated.get("PATH") {
        env.insert("PATH".into(), json!(hydrated_path));
    } else if let Some((_, proc_path)) =
        std::env::vars().find(|(k, _)| k.eq_ignore_ascii_case("PATH"))
    {
        env.insert("PATH".into(), json!(proc_path));
    }
    if !env.contains_key("LANG") {
        env.insert("LANG".into(), json!("en_US.UTF-8"));
    }
    for (name, value) in [
        ("TERM", "xterm-256color"),
        ("COLORTERM", "truecolor"),
        ("TERM_PROGRAM", "GuguGaga"),
        ("TERM_PROGRAM_VERSION", shell::VERSION),
        ("FORCE_HYPERLINK", "1"),
    ] {
        env.insert(name.into(), json!(value));
    }
    env
}

/// The files that teach zsh and bash to say where they are. Written once per version.
fn shell_files(backend: &Backend) -> Result<PathBuf, String> {
    const FILES: [(&str, &str); 2] = [
        ("zsh/.zshenv", include_str!("shells/zsh/.zshenv")),
        ("bash/rcfile", include_str!("shells/bash/rcfile")),
    ];
    let folder = backend.data.join("shells");
    for (name, content) in FILES {
        let file = folder.join(name);
        if std::fs::read_to_string(&file).is_ok_and(|it| it == content) {
            continue;
        }
        write_whole(&file, content.as_bytes()).map_err(|error| error.to_string())?;
    }
    Ok(folder)
}

pub fn answer(backend: &Backend, call: &Call) -> Option<Reply> {
    let terminals = &backend.terminals;
    let window = call.window;
    let first = call.arg(0);
    let id = first["id"]
        .as_str()
        .or_else(|| first.as_str())
        .unwrap_or_default()
        .to_owned();
    let own = backend.clone();
    let request = first.clone();
    let tell = |op: &str| {
        let mut message = json!({ "op": op, "terminal": id });
        for name in ["cols", "rows", "cell", "signal"] {
            if let Some(value) = first.get(name) {
                message[name] = value.clone();
            }
        }
        terminals.link(backend).tell(&message);
        Reply::done()
    };
    Reply::ok(match call.channel.as_str() {
        "pty:attachPane" | "pty:spawn" => {
            let is_pane = call.channel == "pty:attachPane";
            return Reply::later(move || {
                let terminals = &own.terminals;
                let answer = if is_pane {
                    terminals.attach_pane(&own, &request)
                } else {
                    terminals.spawn_for_page(&own, &request)
                }?;
                let shown = if is_pane {
                    &answer["terminal"]
                } else {
                    &answer
                };
                if let Some(id) = shown["id"].as_str() {
                    terminals.view(&own, id, window, |_| {});
                }
                Ok(answer)
            });
        }
        "pty:write" | "pty:writeAccepted" => {
            let data = first["data"].as_str().or_else(|| call.arg(1).as_str());
            if !id.is_empty() {
                lock(&terminals.used).insert(id.clone());
            }
            terminals.link(backend).write(&id, data.unwrap_or_default());
            json!(true)
        }
        "pty:ackData" => {
            let count = first["charCount"].as_u64().unwrap_or(0);
            let read = json!({ "op": "read", "terminal": id, "count": count });
            terminals.link(backend).tell(&read);
            return Reply::done();
        }
        "pty:resize" | "pty:claimViewport" => {
            if let (Some(place), Some(columns), Some(rows)) = (
                backend.layout.find(&id),
                first["cols"].as_u64(),
                first["rows"].as_u64(),
            ) {
                let grid = (columns.min(2000) as u16, rows.min(2000) as u16);
                if backend
                    .layout
                    .leaf(&place)
                    .is_some_and(|leaf| leaf.grid != Some(grid))
                {
                    backend
                        .layout
                        .change_leaf(backend, &place, |leaf| leaf.grid = Some(grid));
                }
            }
            return tell("resize");
        }
        "pty:signal" => return tell("signal"),
        "pty:clearBuffer" => return tell("clear"),
        "pty:setHiddenRendererPty" => {
            // Inline images live in the window only, so a terminal that has some is followed on.
            let hidden = first["hidden"] == true && first["retainGraphics"] != true;
            terminals.view(backend, &id, window, |it| it.hidden = hidden);
            return Reply::done();
        }
        "pty:setPtyDeliveryInterest" => {
            let read = first["interested"] == true;
            terminals.view(backend, &id, window, |it| it.read = read);
            return Reply::done();
        }
        "pty:terminalViewAttributes" => {
            let mut colors = first["ansi"].as_array().cloned().unwrap_or_default();
            colors.extend(["foreground", "background", "cursor"].map(|name| first[name].clone()));
            let link = terminals.link(backend);
            link.tell(&json!({ "op": "colors", "colors": colors }));
            return Reply::done();
        }
        "pty:kill" => {
            terminals.stop(backend, &id);
            return Reply::done();
        }
        "pty:getSize" => {
            return Reply::later(move || {
                let list = own.terminals.link(&own).ask(json!({ "op": "list" }))?;
                let found = list
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|it| it["terminal"] == id.as_str());
                Ok(found.map_or(
                    Value::Null,
                    |it| json!({ "cols": it["cols"], "rows": it["rows"] }),
                ))
            })
        }
        "pty:hasPty" => {
            return Reply::later(move || Ok(json!(own.terminals.processes(&own, &id).is_ok())))
        }
        "pty:getGoneSessionIds" => {
            return Reply::later(move || {
                let ids = request["ids"]
                    .as_array()
                    .or_else(|| request.as_array())
                    .cloned();
                let gone = ids.unwrap_or_default().into_iter().filter(|id| {
                    own.terminals
                        .processes(&own, id.as_str().unwrap_or_default())
                        .is_err()
                });
                Ok(gone.collect())
            })
        }
        "pty:listSessions" => {
            return Reply::later(move || {
                let list = own.terminals.link(&own).ask(json!({ "op": "list" }))?;
                let all = list.as_array().cloned().unwrap_or_default().into_iter();
                Ok(all.map(|it| json!({
                    "id": it["terminal"], "incarnationId": it["incarnation"], "pid": it["process"],
                    "cwd": it["folder"], "title": it["title"], "cols": it["cols"], "rows": it["rows"],
                })).collect())
            })
        }
        "pty:getForegroundProcess" | "pty:confirmForegroundProcess" => {
            return Reply::later(move || {
                let found = own.terminals.processes(&own, &id).unwrap_or_default();
                Ok(found["foreground"].clone())
            })
        }
        "pty:hasChildProcesses" => {
            return Reply::later(move || {
                let found = own.terminals.processes(&own, &id).unwrap_or_default();
                Ok(json!(found["children"].as_u64().unwrap_or(0) > 0))
            })
        }
        "pty:inspectProcess" => {
            return Reply::later(move || {
                let found = own.terminals.processes(&own, &id)?;
                let children = found["children"].as_u64().unwrap_or(0) > 0;
                Ok(json!({
                    "foregroundProcess": found["foreground"],
                    "hasChildProcesses": children,
                    "childProcessEvidence": if children { "children" } else { "no-children" },
                    "idleShellProven": !children && found["group"] == found["process"],
                }))
            })
        }
        "pty:getCwd" => {
            return Reply::later(move || {
                let start = id
                    .split("@@")
                    .next()
                    .and_then(|it| own.workspace_folder(it));
                let folder = own.terminals.folder(&own, &id);
                Ok(json!(folder.or(start).unwrap_or_default()))
            })
        }
        "pty:getMainBufferSnapshot" => {
            return Reply::later(move || {
                let shown = own.terminals.link(&own).ask(json!({
                    "op": "snapshot", "terminal": id, "lines": request["opts"]["scrollbackRows"],
                }))?;
                Ok(json!({
                    "data": shown["text"], "cols": shown["cols"], "rows": shown["rows"],
                    "seq": shown["sequence"], "alternateScreen": shown["alternate"],
                    "kittyKeyboardFlags": shown["keyboard"], "lastTitle": shown["title"],
                }))
            })
        }
        "pty:getAuthoritativeBufferSnapshotCapabilities" => first["ids"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|id| json!({ "id": id, "authoritative": true }))
            .collect(),
        "pty:declarePendingPaneSerializer" => json!(1),
        "pty:sideEffectSnapshot" => Value::Null,
        "pty:reportRendererDeliveryState" => {
            json!({ "inFlightTotalChars": 0, "inFlightPtyCount": 0, "msSinceLastAck": null })
        }
        "pty:sleepAdmitted" => json!({ "admitted": true, "terminalHandle": null }),
        "pty:getTerminalAttention" => json!({}),
        "pty:claudeDiffPanelMayAutoOpen"
        | "pty:openedBeforeClaudeAccounts"
        | "pty:disableCodexSharedServerAutoStart"
        | "pty:stopCodexSharedServer" => json!(false),
        "pty:isCodexOnSharedServer" => json!("no"),
        "pty:management:asyncIoHealth" => json!({ "state": "unverifiable" }),
        "pty:management:macTccAttribution" => {
            json!({ "health": "unknown", "folderAccessMismatch": null })
        }
        "pty:settlePaneSerializer"
        | "pty:clearPendingPaneSerializer"
        | "pty:rendererDispatcherReady"
        | "pty:setActiveRendererPty"
        | "pty:setRendererPtyVisible"
        | "pty:serializeBuffer:response"
        | "pty:reportGeometry"
        | "pty:ackColdRestore"
        | "pty:hiddenOutputRestoreApplied"
        | "pty:deliveryResyncResponse"
        | "pty:noteUserInput"
        | "pty:cancelRunningWorkCheck"
        | "pty:resetInputModes" => return Reply::ok(wire::undefined()),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hides_the_apps_own_variables() {
        std::env::set_var("GUGUGAGA_TEST_ONLY", "1");
        let env = environment();
        assert!(!env.contains_key("GUGUGAGA_TEST_ONLY"));
        assert_eq!(env["TERM_PROGRAM"], "GuguGaga");
        assert!(env
            .get("PATH")
            .and_then(Value::as_str)
            .is_some_and(|p| !p.is_empty()));
        assert!(PathBuf::from(programs::shell()).is_absolute());
    }

    #[test]
    fn adapts_agent_launch_commands_for_powershell_and_cmd() {
        assert_eq!(
            adapt_terminal_command(
                r#""C:\Program Files\Antigravity\agy.exe" -- "$GUGUGAGA_PROMPT""#,
                "pwsh.exe"
            ),
            r#"& "C:\Program Files\Antigravity\agy.exe" -- "$env:GUGUGAGA_PROMPT""#
        );
        assert_eq!(
            adapt_terminal_command(r#"claude -- "$GUGUGAGA_PROMPT""#, "cmd.exe"),
            r#"claude -- "%GUGUGAGA_PROMPT%""#
        );
        assert_eq!(
            adapt_terminal_command(r#"claude -- "$GUGUGAGA_PROMPT""#, "zsh"),
            r#"claude -- "$GUGUGAGA_PROMPT""#
        );
    }

    #[test]
    fn keeps_a_terminal_visible_while_either_window_watches_it() {
        let mut view = View::default();
        view.windows.insert(1, Sight::default());
        assert_eq!(view.turn(), None);
        view.windows.insert(
            2,
            Sight {
                hidden: true,
                read: false,
            },
        );
        assert_eq!(view.turn(), None);
        view.windows.get_mut(&1).unwrap().hidden = true;
        assert_eq!(view.turn(), Some("hide"));
        view.windows.get_mut(&2).unwrap().read = true;
        assert_eq!(view.turn(), Some("show"));
        view.windows.remove(&2);
        assert_eq!(view.turn(), Some("hide"));
        view.windows.get_mut(&1).unwrap().hidden = false;
        assert_eq!(view.turn(), Some("show"));
        view.windows.remove(&1);
        assert_eq!(view.turn(), Some("hide"));
    }
}
