//! MCP servers a chat brings along besides those its agent knows by itself, in the words of each
//! protocol. They come the way a bot keeps them: `{ name, url, headers }` or `{ name, command, args, env }`.

use serde_json::{json, Map, Value};

fn name(server: &Value) -> &str {
    server["name"].as_str().unwrap_or_default()
}

/// The names of all of them, to tell them from others that report as well.
pub fn names(servers: &[Value]) -> Vec<String> {
    servers.iter().map(|it| name(it).to_owned()).collect()
}

/// By their names, as `.mcp.json` has them.
pub fn claude(servers: &[Value]) -> Value {
    let one = |it: &Value| {
        let entry = if it["url"].is_string() {
            json!({ "type": "http", "url": it["url"], "headers": object(&it["headers"]) })
        } else {
            json!({ "type": "stdio", "command": it["command"], "args": list(&it["args"]), "env": object(&it["env"]) })
        };
        (name(it).to_owned(), entry)
    };
    Value::Object(servers.iter().map(one).collect())
}

/// Settings that go over those in `config.toml`. The names have no dots.
pub fn codex(servers: &[Value]) -> Value {
    let one = |it: &Value| {
        let entry = if it["url"].is_string() {
            json!({ "url": it["url"], "http_headers": object(&it["headers"]) })
        } else {
            json!({ "command": it["command"], "args": list(&it["args"]), "env": object(&it["env"]) })
        };
        (format!("mcp_servers.{}", name(it)), entry)
    };
    Value::Object(servers.iter().map(one).collect())
}

/// Those an agent of the Agent Client Protocol can use. Not each of them reaches servers on the web.
pub fn acp(servers: &[Value], reaches_web: bool) -> Value {
    let pairs = |it: &Value| -> Value {
        let all = it.as_object().into_iter().flatten();
        all.map(|(name, value)| json!({ "name": name, "value": value }))
            .collect()
    };
    let usable = servers
        .iter()
        .filter(|it| reaches_web || !it["url"].is_string());
    let one = |it: &Value| {
        if it["url"].is_string() {
            json!({ "type": "http", "name": name(it), "url": it["url"], "headers": pairs(&it["headers"]) })
        } else {
            json!({ "name": name(it), "command": it["command"], "args": list(&it["args"]), "env": pairs(&it["env"]) })
        }
    };
    usable.map(one).collect()
}

/// What the chat says when one cannot be used.
pub fn failed(name: &str, error: &Value) -> String {
    let error = match error {
        Value::String(it) => it.clone(),
        Value::Null => "没有回应".into(),
        other => other["message"]
            .as_str()
            .map_or_else(|| other.to_string(), Into::into),
    };
    format!("MCP 工具 {name} 没有连上：{error}")
}

fn object(value: &Value) -> Value {
    json!(value.as_object().cloned().unwrap_or_else(Map::new))
}

fn list(value: &Value) -> Value {
    json!(value.as_array().cloned().unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_the_same_in_every_protocol() {
        let all = [
            json!({ "name": "docs", "url": "https://a.example/mcp", "headers": { "Authorization": "x y" } }),
            json!({ "name": "files", "command": "npx", "args": ["-y", "a b", ""], "env": { "KEY": "1" } }),
            json!({ "name": "plain", "command": "/bin/x" }),
        ];
        assert_eq!(names(&all), ["docs", "files", "plain"]);
        assert_eq!(
            claude(&all),
            json!({
                "docs": { "type": "http", "url": "https://a.example/mcp", "headers": { "Authorization": "x y" } },
                "files": { "type": "stdio", "command": "npx", "args": ["-y", "a b", ""], "env": { "KEY": "1" } },
                "plain": { "type": "stdio", "command": "/bin/x", "args": [], "env": {} },
            })
        );
        let codex = codex(&all);
        assert_eq!(
            codex["mcp_servers.docs"],
            json!({ "url": "https://a.example/mcp", "http_headers": { "Authorization": "x y" } })
        );
        assert_eq!(codex["mcp_servers.files"]["args"], json!(["-y", "a b", ""]));
        assert_eq!(
            acp(&all, true)[0]["headers"],
            json!([{ "name": "Authorization", "value": "x y" }])
        );
        let local = acp(&all, false);
        assert_eq!(
            (local.as_array().unwrap().len(), &local[0]["env"]),
            (2, &json!([{ "name": "KEY", "value": "1" }]))
        );
    }
}
