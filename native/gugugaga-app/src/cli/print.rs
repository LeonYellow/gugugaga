//! Results as text, for people and for agents that read a terminal.

use serde_json::Value;

use super::commands::Command;

pub fn show(command: &Command, result: &Value) -> String {
    if !result.is_object() && !result.is_array() {
        return plain(result);
    }
    let text = |name: &str| result[name].as_str();
    match command.method {
        "status.get" => return "GuguGaga is running".into(),
        "terminal.read" => return text("text").unwrap_or_default().to_owned(),
        "chat.read" => {
            let head = format!(
                "{} [{} · {}]",
                text("name")
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| text("id").unwrap_or("")),
                text("agent").unwrap_or(""),
                text("state").unwrap_or("")
            );
            let mut lines = vec![head];
            for entry in result["lines"].as_array().into_iter().flatten() {
                let who = entry["who"].as_str().unwrap_or("msg");
                let body = entry["text"].as_str().unwrap_or("");
                if who == "tool" {
                    let st = entry["state"].as_str().unwrap_or("");
                    lines.push(format!(
                        "[tool:{body} ({st})] {}",
                        entry["detail"].as_str().unwrap_or("")
                    ));
                } else {
                    lines.push(format!("[{who}] {body}"));
                }
            }
            return lines.join("\n");
        }
        _ => {}
    }
    // A list is one line for each thing in it.
    let lists = |value: &Value| {
        value
            .as_array()
            .is_some_and(|it| it.is_empty() || it[0].is_object())
    };
    let list = result
        .as_object()
        .filter(|it| it.len() < 3)
        .and_then(|it| it.values().find(|it| lists(it)));
    let list = list.or(Some(result));
    if let Some(Value::Array(items)) = list {
        if items.is_empty() {
            return "None".into();
        }
        return items.iter().map(line).collect::<Vec<_>>().join("\n");
    }
    fields(result)
        .into_iter()
        .map(|(name, value)| format!("{name}: {value}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn plain(value: &Value) -> String {
    value.as_str().map_or_else(|| value.to_string(), Into::into)
}

/// What there is to say about a thing, without what is empty or for programs only.
fn fields(value: &Value) -> Vec<(String, String)> {
    let all = value.as_object().into_iter().flatten();
    all.filter(|(_, value)| {
        !value.is_null()
            && !value.is_object()
            && *value != ""
            && !value.as_array().is_some_and(Vec::is_empty)
    })
    .map(|(name, value)| (name.clone(), plain(value)))
    .collect()
}

fn line(item: &Value) -> String {
    if !item.is_object() {
        return plain(item);
    }
    let parts = fields(item).into_iter().map(|(name, value)| {
        let value = value.replace('\n', " ");
        let short: String = value.chars().take(120).collect();
        format!("{name}={short}")
    });
    parts.collect::<Vec<_>>().join("  ")
}
