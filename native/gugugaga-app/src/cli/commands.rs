//! Every command, the method it calls, and its flags.

/// `flags` is also what the help shows: `--name <kind>`, or a bare `--name` for a switch. `<n>` is a
/// number, `<path>` and `<paths>` are files, anything else is text.
pub struct Command {
    pub path: &'static str,
    pub method: &'static str,
    pub flags: &'static str,
    /// Flags whose value can also be given without their name, in this order.
    pub free: &'static [&'static str],
    pub about: &'static str,
}

const fn command(
    path: &'static str,
    method: &'static str,
    flags: &'static str,
    free: &'static [&'static str],
    about: &'static str,
) -> Command {
    Command {
        path,
        method,
        flags,
        free,
        about,
    }
}

const NONE: &[&str] = &[];
const TERMINAL: &[&str] = &["terminal"];
const ID: &[&str] = &["id"];

#[rustfmt::skip]
const COMMANDS: &[Command] = &[
    command("status", "status.get", "", NONE, "Whether GuguGaga runs"),
    command("open", "", "", NONE, "Start GuguGaga, or bring it to the front"),

    command("repo list", "repo.list", "", NONE, "The projects"),
    command("repo add", "repo.add", "--path <path> [--kind <git|folder>]", &["path"], "Add a folder as a project"),

    command("worktree list", "worktree.list", "[--repo <selector>]", NONE, "The workspaces, with their agents"),
    command("worktree show", "worktree.show", "[--worktree <selector>]", &["worktree"], "One workspace"),
    command("worktree create", "worktree.create", "--name <name> [--repo <selector>] [--base-branch <ref>] [--display-name <text>] [--worktree <selector>]", &["name"], "Make a workspace with a branch of its own"),
    command("worktree set", "worktree.set", "[--worktree <selector>] [--display-name <text>] [--comment <text>] [--workspace-status <todo|in-progress|in-review|completed>] [--unread] [--read]", NONE, "Change what a workspace's card shows"),
    command("worktree rm", "worktree.rm", "--worktree <selector> [--force] [--delete-branch]", &["worktree"], "Remove a workspace and its folder"),

    command("agent list", "agent.list", "[--worktree <selector>]", NONE, "The agents at work, and what they said last"),
    command("agent installed", "agent.installed", "", NONE, "The agents that can be started"),
    command("agent launch", "agent.launch", "[--agent <agent>] [--prompt <text>] [--model <model>] [--worktree <selector>] [--name <name>] [--base-branch <ref>] [--title <text>] [--report] [--focus]", &["agent"], "Start an agent here, or with --name in a new workspace. With --report you are told when it is done"),
    command("agent show", "agent.show", "--id <id>", ID, "One agent, with what it said last"),
    command("agent send", "agent.send", "--id <id> --text <text>", &["id", "text"], "Tell an agent something, now or when its turn ends"),
    command("agent wait", "agent.wait", "[--id <id>] [--ids <ids>] [--any] [--timeout-ms <n>]", ID, "Wait until one or several agents are done or ask something"),
    command("agent stop", "agent.stop", "--id <id>", ID, "End an agent"),

    command("chat list", "chat.list", "[--worktree <selector>] [--query <text>] [--limit <n>]", NONE, "List structured chat sessions (live and cold) without waking them"),
    command("chat read", "chat.read", "--id <id> [--limit <n>]", ID, "Read a chat's visible transcript without waking its agent"),
    command("chat create", "chat.create", "[--agent <agent>] [--model <model>] [--effort <effort>] [--prompt <text>] [--worktree <selector>] [--repo <selector>] [--new-worktree <name>] [--base-branch <ref>] [--title <text>] [--global] [--report] [--focus]", NONE, "Create a structured chat session (in-place, global, or in a new worktree)"),
    command("chat fork", "chat.fork", "--id <id> [--new-worktree <name>] [--base-branch <ref>] [--carry-changes] [--agent <agent>] [--model <model>] [--prompt <text>] [--title <text>] [--report] [--focus]", ID, "Fork an existing chat (optionally into a new worktree carrying uncommitted changes)"),
    command("chat send", "chat.send", "--id <id> --text <text>", &["id", "text"], "Send a message to a structured chat session"),
    command("chat wait", "chat.wait", "[--id <id>] [--ids <ids>] [--any] [--timeout-ms <n>]", ID, "Wait until one or several chats finish their turn or ask something"),
    command("chat stop", "chat.stop", "--id <id>", ID, "Interrupt a running structured chat"),
    command("chat open", "chat.open", "--id <id>", ID, "Focus a chat session in the GuguGaga window"),
    command("chat rename", "chat.rename", "--id <id> --title <text>", &["id", "title"], "Rename a structured chat session"),

    command("terminal list", "terminal.list", "[--worktree <selector>]", NONE, "The terminals"),
    command("terminal create", "terminal.create", "[--command <text>] [--title <text>] [--worktree <selector>] [--focus]", NONE, "Open a terminal, and run something in it"),
    command("terminal show", "terminal.show", "--terminal <handle>", TERMINAL, "One terminal"),
    command("terminal read", "terminal.read", "--terminal <handle> [--lines <n>] [--screen]", TERMINAL, "What a terminal printed last, or what its screen shows"),
    command("terminal send", "terminal.send", "--terminal <handle> [--text <text>] [--enter] [--interrupt]", TERMINAL, "Type into a terminal"),
    command("terminal wait", "terminal.wait", "--terminal <handle> --for <exit|tui-idle|text> [--text <text>] [--timeout-ms <n>]", TERMINAL, "Wait for a terminal"),
    command("terminal split", "terminal.split", "--terminal <handle> [--direction <vertical|horizontal>] [--command <text>]", TERMINAL, "Open another terminal beside one"),
    command("terminal rename", "terminal.rename", "--terminal <handle> --title <text>", TERMINAL, "Name a terminal's tab"),
    command("terminal focus", "terminal.focus", "--terminal <handle>", TERMINAL, "Show a terminal to the user"),
    command("terminal close", "terminal.close", "--terminal <handle>", TERMINAL, "Close a terminal"),

    command("file open", "file.open", "--path <path> [--line <n>] [--worktree <selector>]", &["path"], "Show a file to the user in the editor"),
];

impl Command {
    /// What a flag takes: a kind, nothing for a switch, or `None` when there is no such flag.
    pub fn flag(&self, name: &str) -> Option<&'static str> {
        let mut words = self
            .flags
            .split(' ')
            .map(|it| it.trim_matches(['[', ']']))
            .peekable();
        while let Some(word) = words.next() {
            if word.strip_prefix("--") == Some(name) {
                let kind = words
                    .peek()
                    .and_then(|it| it.strip_prefix('<')?.strip_suffix('>'));
                return Some(kind.unwrap_or(""));
            }
        }
        None
    }

    /// Whether it is about the workspace it is run in, unless it says otherwise.
    pub fn is_local(&self) -> bool {
        self.flag("worktree").is_some()
            && !matches!(
                self.path,
                "agent list" | "terminal list" | "worktree rm" | "chat list"
            )
    }
}

/// The command with the longest name the arguments begin with, and what follows it.
pub fn find(arguments: &[String]) -> Result<(&'static Command, &[String]), String> {
    let named = |command: &&Command| {
        let words = command.path.split(' ');
        let count = words.clone().count();
        arguments.len() >= count && words.eq(arguments[..count].iter().map(String::as_str))
    };
    let found = COMMANDS.iter().filter(named).max_by_key(|it| it.path.len());
    let Some(found) = found else {
        let words: Vec<&str> = arguments
            .iter()
            .map(String::as_str)
            .take_while(|it| !it.starts_with('-'))
            .collect();
        return Err(format!(
            "unknown_command: There is no `gugugaga {}`. See `gugugaga help`.",
            words.join(" ")
        ));
    };
    Ok((found, &arguments[found.path.split(' ').count()..]))
}

pub fn help(words: &[&str]) -> String {
    let asked = words.join(" ");
    let own: Vec<&Command> = COMMANDS
        .iter()
        .filter(|it| {
            it.path == asked || asked.is_empty() || it.path.starts_with(&format!("{asked} "))
        })
        .collect();
    let mut text = String::new();
    if let [only] = own[..] {
        text.push_str(&format!(
            "gugugaga {} {}\n\n{}.\n",
            only.path, only.flags, only.about
        ));
    } else {
        for command in &own {
            text.push_str(&format!("  {:26} {}\n", command.path, command.about));
        }
        text.insert_str(0, "Usage: gugugaga <command> [flags]\n\n");
        text.push_str(
            "\nAdd --json for output a program can read, and --help to a command for its flags.\n",
        );
    }
    if own.is_empty() {
        return format!("There is no `gugugaga {asked}`. See `gugugaga help`.\n");
    }
    if asked.is_empty() {
        text.push_str("Agents: `gugugaga skills get gugugaga-cli` explains how to use this.\n");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_command_is_well_formed() {
        for command in COMMANDS {
            for name in command.free {
                assert!(
                    command.flag(name).is_some(),
                    "{} has no --{name}",
                    command.path
                );
            }
            let twice = COMMANDS.iter().filter(|it| it.path == command.path).count();
            assert_eq!(twice, 1, "{}", command.path);
        }
        assert!(help(&["terminal"]).contains("terminal list"));
        assert!(help(&["terminal", "read"]).contains("--screen"));
    }
}
