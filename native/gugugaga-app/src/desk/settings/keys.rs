//! The page of shortcuts: every command with its keys, which can be recorded anew.

use gugugaga_kit::element::*;
use serde_json::{json, Value};

use crate::desk::commands::{default_keys, legacy_alias, Act, Command, COMMANDS};
use crate::desk::keys::Chord;
use crate::desk::parts::*;
use crate::desk::Desk;

#[derive(Default)]
pub struct KeysState {
    /// What the backend told of the user's file.
    pub file: Value,
    /// The command whose new keys are waited for.
    pub recording: Option<&'static str>,
    query: String,
}

impl Desk {
    /// The keys a command has now, and whether the user chose them.
    fn keys_of(&self, command: &Command) -> (Vec<Chord>, bool) {
        let overrides = &self.settings_view.keys.file["overrides"];
        let own = overrides[command.id]
            .as_array()
            .or_else(|| legacy_alias(command.id).and_then(|old| overrides[old].as_array()));
        let read = |it: &str| Chord::read(it).map(|c| c.normalize_for_platform(cfg!(windows)));
        match own {
            Some(own) => {
                let own = own.iter().filter_map(Value::as_str).filter_map(read);
                (own.collect(), true)
            }
            None => (
                default_keys(command)
                    .iter()
                    .filter_map(|it| read(it))
                    .collect(),
                false,
            ),
        }
    }

    fn save_keys(&mut self, command: &str, keys: Value) {
        let request = json!({ "actionId": command, "bindings": keys });
        let save = "keybindings:setAction";
        self.client
            .ask(save, vec![request], |desk, told| match told {
                Ok(file) => desk.learn_keys(&file),
                Err(error) => desk.complain(error),
            });
    }

    /// Takes the keys that were pressed for the command that waits for some.
    pub(in crate::desk) fn record_keys(&mut self, chord: &Chord) {
        let Some(id) = self.settings_view.keys.recording.take() else {
            return;
        };
        if chord.is_plain() && chord.key == "Escape" {
            return;
        }
        let picks = COMMANDS.iter().find(|it| it.id == id);
        let picks = picks.is_some_and(|it| matches!(it.act, Act::Pick(_)));
        let chord = if picks {
            chord.with("1")
        } else {
            chord.clone()
        };
        let allow_shift_only = id == "terminal.switchInputSource" && chord.shift;
        let types = chord.is_plain() && !chord.key.starts_with('F') && !allow_shift_only;
        if chord.key.is_empty() || types {
            let said = if cfg!(windows) {
                self.say(
                    "要带上 Ctrl 或 Alt，不然平时就打不出这个字了",
                    "Hold Ctrl or Alt too, or this key could not be typed any more",
                )
            } else {
                self.say(
                    "要带上 ⌘、⌃ 或 ⌥，不然平时就打不出这个字了",
                    "Hold ⌘, ⌃ or ⌥ too, or this key could not be typed any more",
                )
            };
            return self.complain(said);
        }
        self.save_keys(id, json!([chord.written()]));
    }

    pub(super) fn key_parts(&self) -> Vec<Element> {
        let theme = &self.theme;
        let own = &self.settings_view.keys;
        let mut search = typed(
            theme,
            &own.query,
            if cfg!(windows) {
                self.say(
                    "按名字或按键找，例如 Ctrl+K",
                    "Find by name or keys, such as Ctrl+K",
                )
            } else {
                self.say(
                    "按名字或按键找，例如 ⌘K",
                    "Find by name or keys, such as ⌘K",
                )
            },
        );
        search.changed = Some(hears(|desk: &mut Self, text| {
            desk.settings_view.keys.query = text
        }));
        let act = |channel: &'static str| {
            on(move |desk: &mut Self| {
                desk.client.ask(channel, vec![], |desk, told| {
                    if let Err(error) = told {
                        desk.complain(error);
                    }
                });
            })
        };
        let about = if cfg!(windows) {
            self.say(
                "点按键来改。Ctrl+K 里的命令和菜单栏也跟着变。",
                "Click the keys to change them. The menu bar and Ctrl+K follow.",
            )
        } else {
            self.say(
                "点按键来改。⌘K 里的命令和菜单栏也跟着变。",
                "Click the keys to change them. The menu bar and ⌘K follow.",
            )
        };
        let head = row([
            boxed(theme, field(search).name("shortcut search")).width(260.0),
            space(),
            button(
                theme,
                self.say("打开文件", "Open the File"),
                Kind::Secondary,
                act("keybindings:openFile"),
            ),
            button(
                theme,
                self.reveal_in_files(),
                Kind::Quiet,
                act("keybindings:revealFile"),
            ),
        ])
        .gap(8.0);
        let query = own.query.trim().to_lowercase();
        let wanted = |it: &&Command| {
            let (keys, _) = self.keys_of(it);
            let keys: Vec<String> = keys.iter().map(|it| it.symbols().to_lowercase()).collect();
            let names = format!("{} {} {}", it.names.0, it.names.1, it.id).to_lowercase();
            query.is_empty()
                || keys.contains(&query)
                || query.split_whitespace().all(|word| names.contains(word))
        };
        let rows: Vec<Element> = COMMANDS
            .iter()
            .filter(wanted)
            .map(|it| self.key_row(it))
            .collect();
        let mut parts = vec![words(about, 12.5, theme.muted_foreground), head];
        if rows.is_empty() {
            let none = self.say("没有找到", "Nothing found");
            parts.push(words(none, 13.0, theme.muted_foreground));
        } else {
            parts.push(self.settings_part("", rows));
        }
        parts
    }

    fn key_row(&self, command: &'static Command) -> Element {
        let theme = &self.theme;
        let id = command.id;
        let (keys, is_own) = self.keys_of(command);
        let title = self
            .say(command.names.0, command.names.1)
            .trim_end_matches('…');
        let records = self.settings_view.keys.recording == Some(id);
        let shown = if records {
            self.say("按下新的按键…", "Press the new keys…").to_owned()
        } else if keys.is_empty() {
            self.say("没有", "None").to_owned()
        } else {
            let all: Vec<String> = keys.iter().map(Chord::symbols).collect();
            all.join("  ")
        };
        let color = if records || !keys.is_empty() {
            theme.foreground
        } else {
            theme.muted_foreground
        };
        let hint = self.say(
            "点一下，再按新的按键；esc 取消",
            "Click, then press the new keys; esc cancels",
        );
        let edge = if records { theme.ring } else { theme.border };
        let record = row([words(shown, 12.5, color).medium()])
            .name(format!("keys of {title}"))
            .hint(hint)
            .justify(Align::Center)
            .min_width(64.0)
            .height(26.0)
            .pad_x(10.0)
            .radius(6.0)
            .border(edge)
            .hover(theme.accent.alpha(0.5))
            .on_click(on(move |desk: &mut Self| {
                let recording = &mut desk.settings_view.keys.recording;
                *recording = (*recording != Some(id)).then_some(id);
            }));
        let mut controls = Vec::new();
        if is_own {
            let hint = format!("{} {title}", self.say("恢复默认", "Restore"));
            let reset = on(move |desk: &mut Self| desk.save_keys(id, Value::Null));
            controls.push(symbol(theme, "arrow.uturn.backward", &hint, reset));
        }
        if !keys.is_empty() {
            let hint = format!("{} {title}", self.say("去掉按键", "Remove the keys of"));
            let clear = on(move |desk: &mut Self| desk.save_keys(id, json!([])));
            controls.push(symbol(theme, "xmark.circle", &hint, clear));
        }
        controls.push(record);
        self.settings_row(title, &self.shared_keys(command, &keys), controls)
    }

    /// Other commands with the same keys. Which one is meant depends on what is in front, unless both
    /// need the same.
    fn shared_keys(&self, command: &Command, keys: &[Chord]) -> String {
        let others = COMMANDS.iter().filter(|it| it.id != command.id);
        let others = others.filter(|it| self.keys_of(it).0.iter().any(|it| keys.contains(it)));
        let mut same = false;
        let names: Vec<&str> = others
            .map(|it| {
                same |= it.needs == command.needs;
                self.say(it.names.0, it.names.1).trim_end_matches('…')
            })
            .collect();
        if names.is_empty() {
            return String::new();
        }
        let names = names.join(self.say("、", ", "));
        let said = if same {
            self.say("和这些冲突：", "Clashes with ")
        } else {
            self.say("在别处用于：", "Elsewhere also ")
        };
        format!("{said}{names}")
    }
}
