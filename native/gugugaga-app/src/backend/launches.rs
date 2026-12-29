//! The command line that starts an agent in a terminal.
//!
//! `defaults/launches.json` knows each agent's command, how it takes its first prompt, and its flags
//! for a model, for other options and for what it may do unasked. Where a setup leaves a choice
//! open, the user's settings for the agent apply.

use serde_json::{json, Map, Value};
use std::sync::OnceLock;

/// The variable that holds the prompt. Typed out, its tabs and line breaks would act as keys.
pub const PROMPT: &str = "GUGUGAGA_PROMPT";

pub struct Launch {
    pub command: String,
    pub env: Map<String, Value>,
    /// The interface's `SleepingAgentLaunchConfig`: how to start the agent again, without the prompt.
    pub config: Value,
    /// The agent takes no prompt on its command line, so it has to be typed once it runs.
    pub typed: bool,
}

fn row(agent: &str) -> &'static Value {
    static ALL: OnceLock<Value> = OnceLock::new();
    let all = ALL.get_or_init(|| {
        serde_json::from_str(include_str!("defaults/launches.json")).unwrap_or_default()
    });
    &all[agent]
}

pub fn is_known(agent: &str) -> bool {
    row(agent).is_object()
}

pub fn takes_model(agent: &str) -> bool {
    row(agent)["model"].is_string()
}

/// What an agent in a terminal can be told it may do by itself.
pub fn permissions(agent: &str) -> Vec<&'static str> {
    let row = row(agent);
    let ways = [&row["permissions"], &row["permissionEnv"]];
    let ways = ways.into_iter().filter_map(Value::as_object);
    ways.flat_map(|it| it.keys().map(String::as_str)).collect()
}

/// What makes an agent go on with an earlier conversation, if it can.
pub fn resuming(agent: &str, session: &str) -> Option<String> {
    filled(row(agent)["resume"].as_str()?, &json!(session))
}

/// What makes an agent fork an earlier conversation into a new branch, if it can.
pub fn forking(agent: &str, session: &str) -> Option<String> {
    filled(row(agent)["fork"].as_str()?, &json!(session))
}

/// The choices an agent has a flag for: where `{ model, options }` holds them, and the flag.
fn options(row: &'static Value) -> impl Iterator<Item = (String, &'static str)> {
    let others = row["options"].as_object().into_iter().flatten();
    let others =
        others.filter_map(|(name, flag)| Some((format!("/options/{name}"), flag.as_str()?)));
    row["model"]
        .as_str()
        .map(|flag| ("/model".into(), flag))
        .into_iter()
        .chain(others)
}

/// A flag with its value. A switch has none, and is there only when it is on.
fn filled(flag: &str, value: &Value) -> Option<String> {
    let value = value
        .as_str()
        .filter(|it| flag.contains("{}") || *it == "true")?;
    let plain = value
        .chars()
        .all(|it| it.is_ascii_alphanumeric() || "-_./:=@%+,".contains(it));
    let value = value.replace('\'', r"'\''");
    Some(flag.replace(
        "{}",
        &if plain || flag.contains('\'') {
            value
        } else {
            format!("'{value}'")
        },
    ))
}

/// What shows that arguments the user wrote have a flag: its name, or the setting that `-c` changes.
fn mark(flag: &str) -> &str {
    let setting = flag
        .strip_prefix("-c '")
        .and_then(|it| it.split('=').next());
    setting.unwrap_or_else(|| flag.split(' ').next().unwrap_or(flag))
}

fn mentions(arguments: &str, flag: &str) -> bool {
    arguments.split_whitespace().any(|word| {
        let rest = word.trim_matches(['\'', '"']).strip_prefix(mark(flag));
        rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('='))
    })
}

/// Takes a flag and its value out of arguments the user wrote.
fn without(arguments: &str, flag: &str) -> String {
    let mut kept: Vec<&str> = Vec::new();
    let mut words = arguments.split(' ');
    while let Some(word) = words.next() {
        if !mentions(word, flag) {
            kept.push(word);
        } else if flag.starts_with("-c ") {
            kept.pop();
        } else if word == mark(flag) {
            words.next();
        }
    }
    kept.join(" ")
}

/// The choices for an agent in a chat, by the names a chat has for them.
pub fn chat_options(settings: &Value, agent: &str, setup: &Value) -> Value {
    let mut all = Map::new();
    for choices in [
        &settings["agentLaunchChoices"][agent],
        &setup["launchPreferences"],
    ] {
        all.extend(choices["options"].as_object().cloned().unwrap_or_default());
        all.extend(choices.as_object().cloned().unwrap_or_default());
    }
    all.retain(|_, value| value.is_string());
    Value::Object(all)
}

/// Without a prompt the agent starts and waits for the user.
pub fn launch(settings: &Value, agent: &str, setup: &Value, prompt: &str) -> Launch {
    let (row, own) = (row(agent), &setup["launchPreferences"]);
    let start = row["start"].as_str().unwrap_or(agent);
    let command = settings["agentCmdOverrides"][agent]
        .as_str()
        .filter(|it| !it.trim().is_empty());
    let command = command.unwrap_or(start);

    let written = setup
        .get("agentArgs")
        .unwrap_or(&settings["agentDefaultArgs"][agent]);
    let written = [written, &setup["extraAgentArgs"]].map(|it| it.as_str().unwrap_or_default());
    let mut written = written.join(" ").trim().to_owned();
    let mut flags: Vec<String> = row["args"].as_str().map(Into::into).into_iter().collect();
    for (place, flag) in options(row) {
        // Null leaves the choice to the agent itself.
        let here = own.pointer(&place);
        if here.is_some_and(|it| !it.is_null()) {
            written = without(&written, flag);
        } else if mentions(&written, flag) {
            continue;
        }
        let chosen = here.or_else(|| settings["agentLaunchChoices"][agent].pointer(&place));
        flags.extend(chosen.and_then(|it| filled(flag, it)));
    }
    let permission = own["permissionMode"]
        .as_str()
        .or(settings["agentPermissionOverrides"][agent].as_str())
        .or(settings["agentPermissionDefault"].as_str())
        .unwrap_or("own");
    let mut ways = row["permissions"]
        .as_object()
        .into_iter()
        .flat_map(Map::values);
    if !ways.any(|it| mentions(&written, it.as_str().unwrap_or_default())) {
        flags.extend(row["permissions"][permission].as_str().map(Into::into));
    }
    flags.extend(Some(written.clone()).filter(|it| !it.is_empty()));

    let flags = flags.join(" ");
    let command = format!("{command} {flags}").trim_end().to_owned();
    let mut env = Map::new();
    let own_env = &settings["agentDefaultEnv"][agent];
    for source in [&row["env"], &row["permissionEnv"][permission], own_env] {
        env.extend(source.as_object().cloned().unwrap_or_default());
    }
    let own_env = own_env.as_object().cloned().unwrap_or_default();
    let config = json!({ "agentCommand": command, "agentArgs": flags, "agentEnv": own_env });
    let resumed = setup["fork"]
        .as_str()
        .and_then(|it| forking(agent, it))
        .or_else(|| setup["resume"].as_str().and_then(|it| resuming(agent, it)));
    let command = match resumed {
        Some(words) => format!("{command} {words}"),
        None => command,
    };
    let Some(mut before) = row["prompt"].as_str().filter(|_| !prompt.is_empty()) else {
        return Launch {
            command,
            env,
            config,
            typed: !prompt.is_empty(),
        };
    };
    // A command of the user's own may add flags at the end, which `--` would turn into text.
    let program = start.split(' ').next().unwrap_or_default();
    let is_wrapped = !command
        .split(' ')
        .any(|word| word.rsplit('/').next() == Some(program));
    if before == "--" && (is_wrapped || written.split(' ').any(|word| word == "--")) {
        before = "";
    }
    // Without `--` a prompt that begins with a dash would be taken for a flag.
    let guard = if before != "--" && prompt.starts_with('-') {
        " "
    } else {
        ""
    };
    env.insert(PROMPT.into(), json!(format!("{guard}{prompt}")));
    let gap = if before.is_empty() { "" } else { " " };
    Launch {
        command: format!("{command} {before}{gap}\"${PROMPT}\""),
        env,
        config,
        typed: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(settings: Value, agent: &str, setup: Value) -> String {
        launch(&settings, agent, &setup, "go").command
    }

    #[test]
    fn starts_agents_with_a_prompt() {
        let full = json!({ "agentPermissionDefault": "full-access" });
        let claude = launch(&full, "claude", &json!({}), "- a\n\tb");
        assert_eq!(
            claude.command,
            "claude --dangerously-skip-permissions -- \"$GUGUGAGA_PROMPT\""
        );
        assert_eq!(claude.env["GUGUGAGA_PROMPT"], "- a\n\tb");
        assert_eq!(claude.config["agentArgs"], "--dangerously-skip-permissions");
        let droid = launch(&full, "droid", &json!({}), "- a");
        assert_eq!(droid.command, "droid --auto high \"$GUGUGAGA_PROMPT\"");
        assert_eq!(droid.env["GUGUGAGA_PROMPT"], " - a");
        let goose = launch(&full, "goose", &json!({}), "go");
        assert_eq!(
            (
                goose.command.as_str(),
                goose.typed,
                &goose.env["GOOSE_MODE"]
            ),
            ("goose", true, &json!("auto"))
        );
        assert!(!goose.env.contains_key("GUGUGAGA_PROMPT"));
        let earlier = json!({ "resume": "it's 1" });
        let resumed = |agent: &str| launch(&full, agent, &earlier, "").command;
        assert_eq!(
            resumed("claude"),
            r"claude --dangerously-skip-permissions --resume 'it'\''s 1'"
        );
        assert!(resumed("codex").ends_with(r"-sandbox resume 'it'\''s 1'"));
        // Those that cannot go on begin anew.
        assert!(!resumed("aider").contains("it's"));
        let idle = launch(&full, "claude", &json!({}), "");
        assert_eq!(idle.command, "claude --dangerously-skip-permissions");
        assert!(!idle.typed && !idle.env.contains_key("GUGUGAGA_PROMPT"));
    }

    #[test]
    fn prefers_explicit_launch_choices() {
        let settings = json!({
            "agentPermissionDefault": "full-access",
            "agentPermissionOverrides": { "codex": "ask" },
            "agentDefaultArgs": { "claude": "--model sonnet --verbose", "codex": "-c model_reasoning_effort=low --search" },
            "agentLaunchChoices": { "claude": { "model": "haiku", "options": { "effort": "low" } } },
        });
        assert_eq!(
            command(settings.clone(), "claude", json!({})),
            "claude --effort low --dangerously-skip-permissions --model sonnet --verbose -- \"$GUGUGAGA_PROMPT\""
        );
        let own = json!({
            "launchPreferences": { "model": "opus[1m]", "options": { "effort": null }, "permissionMode": "auto" },
            "extraAgentArgs": "--add-dir docs",
        });
        assert_eq!(
            command(settings.clone(), "claude", own),
            "claude --model 'opus[1m]' --permission-mode auto --verbose --add-dir docs -- \"$GUGUGAGA_PROMPT\""
        );
        let own = json!({ "launchPreferences": { "options": { "effort": "high" } } });
        assert_eq!(
            command(settings.clone(), "codex", own),
            "codex -c check_for_update_on_startup=false -c 'model_reasoning_effort=\"high\"' \
             -a on-request -s read-only -c approvals_reviewer=user --search -- \"$GUGUGAGA_PROMPT\""
        );
        // Arguments of its own replace the general ones, and a permission written out stays.
        let own = json!({ "agentArgs": "--permission-mode plan" });
        assert_eq!(
            command(settings, "claude", own),
            "claude --model haiku --effort low --permission-mode plan -- \"$GUGUGAGA_PROMPT\""
        );
    }

    #[test]
    fn respects_a_command_of_the_users_own() {
        let settings = json!({ "agentCmdOverrides": { "claude": "happy" } });
        assert_eq!(
            command(settings, "claude", json!({})),
            "happy \"$GUGUGAGA_PROMPT\""
        );
        let settings = json!({ "agentCmdOverrides": { "claude": "/opt/bin/claude" } });
        assert_eq!(
            command(settings, "claude", json!({})),
            "/opt/bin/claude -- \"$GUGUGAGA_PROMPT\""
        );
    }

    #[test]
    fn knows_every_agent_that_can_be_installed() {
        let agents: Value = serde_json::from_str(include_str!("defaults/agents.json")).unwrap();
        assert!(agents
            .as_array()
            .unwrap()
            .iter()
            .all(|it| is_known(it["id"].as_str().unwrap())));
    }
}
