//! The MCP servers a project brings along for the agents that work in it: which of its files name some,
//! and what is wrong with those.

use gugugaga_kit::element::*;
use serde_json::{json, Value};

use super::written;
use crate::desk::home::Home;
use crate::desk::parts::*;
use crate::desk::Desk;

type Name = (&'static str, &'static str);

/// Where agents look, with what each place is called.
const FILES: [(&str, Name); 4] = [
    (".mcp.json", ("工作区", "Workspace")),
    (".cursor/mcp.json", ("Cursor", "Cursor")),
    (".claude.json", ("Claude", "Claude")),
    (".claude/mcp.json", ("Claude 工作区", "Claude Workspace")),
];
const EMPTY: &str = "{\n  \"mcpServers\": {}\n}\n";
/// A configuration is never this large.
const LARGEST: usize = 256 * 1024;

#[derive(Debug, PartialEq)]
enum File {
    Missing,
    /// It is there, but cannot be used. The words are for people.
    Wrong(String),
    Read(Vec<Server>),
}

#[derive(Debug, PartialEq)]
struct Server {
    name: String,
    /// `HTTP` or `STDIO`, when that is clear.
    kind: &'static str,
    /// Its address or its command.
    about: String,
    env: String,
    is_off: bool,
    trouble: Option<Name>,
}

#[derive(Default)]
pub struct ServersState {
    /// By their place in the list above. Nothing until each was looked for.
    files: Vec<Option<File>>,
}

/// Values that nobody is to read over somebody's shoulder.
fn is_secret(name: &str, value: &str) -> bool {
    const NAMES: [&str; 13] = [
        "apikey",
        "api_key",
        "api-key",
        "auth",
        "bearer",
        "cookie",
        "credential",
        "password",
        "private_key",
        "secret",
        "session",
        "token",
        "key",
    ];
    const VALUES: [&str; 7] = ["sk-", "ghp_", "gho_", "ghu_", "ghs_", "ghr_", "xox"];
    let name = name.to_lowercase();
    NAMES.iter().any(|it| name.contains(it)) || VALUES.iter().any(|it| value.contains(it))
}

fn server(name: &str, entry: &Value) -> Server {
    let text = |value: &Value| value.as_str().unwrap_or_default().trim().to_owned();
    let command = if entry["command"].is_array() {
        text(&entry["command"][0])
    } else {
        text(&entry["command"])
    };
    let url = [&entry["url"], &entry["httpUrl"]];
    let url = url.map(text).into_iter().find(|it| !it.is_empty());
    let url = url.unwrap_or_default();
    let named = ["type", "transport"].map(|it| text(&entry[it]).to_lowercase());
    let named = named.into_iter().find(|it| !it.is_empty());
    let kind = match named.as_deref() {
        Some("stdio") => "STDIO",
        Some(it) if it.contains("http") || it == "sse" => "HTTP",
        _ if !command.is_empty() => "STDIO",
        _ if !url.is_empty() => "HTTP",
        _ => "",
    };
    let trouble = match kind {
        _ if !entry.is_object() => {
            Some(("服务器条目必须是一个对象", "The entry must be an object"))
        }
        "STDIO" if command.is_empty() => Some(("缺少命令", "The command is missing")),
        "HTTP" if url.is_empty() => Some(("缺少 URL", "The URL is missing")),
        "" => Some(("缺少命令或 URL", "The command or URL is missing")),
        _ => None,
    };
    let env = entry["env"].as_object().into_iter().flatten();
    let env = env.map(|(name, value)| {
        let value = value.as_str().map_or_else(|| value.to_string(), Into::into);
        let shown = if is_secret(name, &value) {
            "••••••••"
        } else {
            &value
        };
        format!("{name}={shown}")
    });
    let args = entry["args"].as_array().into_iter().flatten().map(written);
    let line: Vec<String> = [command].into_iter().chain(args).collect();
    Server {
        name: name.to_owned(),
        kind,
        about: if kind == "HTTP" { url } else { line.join(" ") },
        env: env.collect::<Vec<_>>().join(", "),
        is_off: entry["enabled"] == false || entry["disabled"] == true,
        trouble,
    }
}

fn read(text: &str) -> File {
    if text.len() > LARGEST {
        return File::Wrong("> 256 KB".into());
    }
    let parsed: Value = match serde_json::from_str(text.trim_start_matches('\u{feff}')) {
        Ok(parsed) => parsed,
        Err(error) => return File::Wrong(error.to_string()),
    };
    let all = parsed["mcpServers"].as_object().into_iter().flatten();
    File::Read(all.map(|(name, entry)| server(name, entry)).collect())
}

impl Desk {
    /// The files of the project: where the user is in it, or else its main workspace.
    fn project_home(&self) -> Option<Home> {
        let id = self.settings_view.project.as_deref()?;
        if let Some(here) = self.here().filter(|it| it.project == id) {
            return Some(here);
        }
        let project = self.projects.iter().find(|it| it.id == id)?;
        Some(Home {
            workspace: format!("{id}::{}", project.path),
            project: project.id.clone(),
            folder: project.path.clone(),
            host: project.host.clone(),
            git: !project.folder,
        })
    }

    pub(super) fn read_servers(&mut self) {
        let Some(home) = self.project_home() else {
            return;
        };
        self.settings_view.about.servers.files = FILES.iter().map(|_| None).collect();
        for (at, (path, _)) in FILES.iter().enumerate() {
            let request = home.about(json!({ "filePath": home.path(path) }));
            let id = self.settings_view.project.clone();
            self.client
                .ask("fs:readFile", vec![request], move |desk, found| {
                    if desk.settings_view.project != id {
                        return;
                    }
                    let file = match found {
                        Ok(found) => read(&written(&found["content"])),
                        Err(error) => {
                            let is_gone = ["ENOENT", "ENOTDIR", "No such file"];
                            if is_gone.iter().any(|it| error.contains(it)) {
                                File::Missing
                            } else {
                                File::Wrong(error)
                            }
                        }
                    };
                    let files = &mut desk.settings_view.about.servers.files;
                    if let Some(slot) = files.get_mut(at) {
                        *slot = Some(file);
                    }
                });
        }
    }

    fn open_server_file(&mut self, path: &str) {
        if let Some(home) = self.project_home() {
            self.go_to(&home.workspace);
            self.open_file(&home.path(path));
        }
    }

    /// Begins an empty file, for a project that has none yet.
    fn make_server_file(&mut self) {
        let Some(home) = self.project_home() else {
            return;
        };
        let request = home.about(json!({ "filePath": home.path(FILES[0].0) }));
        let mut filled = request.clone();
        filled["content"] = json!(EMPTY);
        // It fails when there is one by now.
        self.client
            .ask("fs:createFile", vec![request], move |desk, made| {
                if let Err(error) = made {
                    desk.read_servers();
                    return desk.complain(error);
                }
                desk.client
                    .ask("fs:writeFile", vec![filled], |desk, done| match done {
                        Ok(_) => desk.open_server_file(FILES[0].0),
                        Err(error) => desk.complain(error),
                    });
            });
    }

    pub(super) fn servers_part(&self) -> Element {
        let theme = &self.theme;
        let quiet = theme.muted_foreground;
        let files = &self.settings_view.about.servers.files;
        let is_known = !files.is_empty() && files.iter().all(Option::is_some);
        let there = |it: &Option<File>| !matches!(it, None | Some(File::Missing));
        let count = files.iter().filter(|it| there(it)).count();
        let mut rows = Vec::new();
        for ((path, name), file) in FILES.iter().zip(files) {
            let Some(file) = file else { continue };
            let state = match file {
                File::Missing => continue,
                File::Wrong(_) => {
                    words(self.say("读不懂", "Not readable"), 12.0, theme.destructive)
                }
                File::Read(all) if all.is_empty() => {
                    words(self.say("没有服务器", "No servers"), 12.0, quiet)
                }
                File::Read(all) => {
                    let said = if self.chinese {
                        format!("{} 个服务器", all.len())
                    } else if all.len() == 1 {
                        "1 server".into()
                    } else {
                        format!("{} servers", all.len())
                    };
                    words(said, 12.0, quiet)
                }
            };
            let own = (*path).to_owned();
            let open = on(move |desk: &mut Self| desk.open_server_file(&own));
            let title = self.say("打开", "Open");
            let open = button(theme, title, Kind::Secondary, open).name(format!("open {path}"));
            let head = row([
                column([
                    words(self.say(name.0, name.1), 13.0, theme.foreground).medium(),
                    words(*path, 11.5, quiet).mono(),
                ])
                .gap(2.0)
                .grow(),
                state,
                open,
            ])
            .gap(10.0);
            let mut parts = vec![head];
            match file {
                File::Wrong(why) => parts.push(words(why, 12.0, theme.destructive).lines(3)),
                File::Read(all) => parts.extend(all.iter().map(|it| self.server_line(it))),
                File::Missing => {}
            }
            rows.push(column(parts).gap(8.0).pad(11.0, 14.0, 12.0, 14.0));
        }
        if count == 0 {
            let said = if is_known {
                self.say(
                    "还没有。想让在这个项目里干活的 Agent 都带上某些 MCP 服务器，就加一个 .mcp.json",
                    "None yet. Add a .mcp.json when all agents that work in this project should have certain MCP servers",
                )
            } else {
                self.say("正在找…", "Looking…")
            };
            let mut parts = vec![words(said, 12.5, quiet).lines(3).grow()];
            if is_known {
                let make = on(Self::make_server_file);
                let title = self.say("添加 .mcp.json", "Add .mcp.json");
                parts.push(button(theme, title, Kind::Secondary, make));
            }
            rows.push(row(parts).gap(12.0).pad(12.0, 14.0, 12.0, 14.0));
        }
        let title = self.say("MCP 服务器", "MCP Servers");
        self.settings_part(title, rows)
    }

    fn server_line(&self, server: &Server) -> Element {
        let theme = &self.theme;
        let quiet = theme.muted_foreground;
        let mut head = vec![words(&server.name, 12.5, theme.foreground)
            .medium()
            .shrink()];
        if !server.kind.is_empty() {
            head.push(words(server.kind, 10.0, quiet));
        }
        if server.is_off {
            head.push(space());
            head.push(words(self.say("已停用", "Turned off"), 11.5, quiet));
        }
        let mut parts = vec![row(head).gap(7.0)];
        match server.trouble {
            Some(it) => parts.push(words(self.say(it.0, it.1), 11.5, theme.destructive)),
            None => parts.push(words(&server.about, 11.5, quiet).mono()),
        }
        if !server.env.is_empty() {
            parts.push(words(&server.env, 11.5, quiet).mono());
        }
        column(parts)
            .name(format!("server {}", server.name))
            .gap(2.0)
            .pad(7.0, 10.0, 8.0, 10.0)
            .radius(7.0)
            .background(theme.muted.alpha(0.6))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_agents_would() {
        let text = r#"{ "mcpServers": {
            "docs": { "type": "http", "url": "https://a.example/mcp" },
            "files": { "command": "npx", "args": ["-y", "x"], "env": { "API_KEY": "abc", "MODE": "fast", "X": "sk-1" } },
            "off": { "command": "y", "disabled": true },
            "none": {}, "odd": 3, "far": { "type": "sse" }
        } }"#;
        let File::Read(all) = read(text) else {
            panic!("not read");
        };
        assert_eq!(
            (all[0].kind, all[0].about.as_str()),
            ("HTTP", "https://a.example/mcp")
        );
        assert_eq!((all[1].kind, all[1].about.as_str()), ("STDIO", "npx -y x"));
        assert_eq!(all[1].env, "API_KEY=••••••••, MODE=fast, X=••••••••");
        assert!(all[2].is_off && all[2].trouble.is_none());
        let troubles: Vec<_> = all[3..].iter().map(|it| it.trouble.unwrap().1).collect();
        assert_eq!(
            troubles,
            [
                "The command or URL is missing",
                "The entry must be an object",
                "The URL is missing"
            ]
        );
        assert_eq!(read("\u{feff}{}"), File::Read(Vec::new()));
        assert!(matches!(read("{ nope"), File::Wrong(_)));
    }
}
