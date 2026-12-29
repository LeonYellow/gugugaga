//! Helpers: agents that an agent calls for a part of its work. Each is kept with the tool that called
//! it, which also says how far it is, because most of them outlive that call.

use serde_json::{json, Value};

use super::super::now;

/// It has begun. `id` is what everything it does will carry.
pub fn begins(id: &str) -> Value {
    json!({ "id": id, "state": "running", "startedAt": now(), "endedAt": null, "report": null })
}

/// It ended by itself, or was stopped. `how` is the agent's own word for that.
pub fn ends(how: Option<&str>, report: Option<&str>) -> Value {
    let state = match how {
        Some("completed" | "success") | None => "completed",
        Some("failed" | "error") => "failed",
        Some(_) => "stopped",
    };
    let mut news = json!({ "state": state, "endedAt": now(), "doing": null });
    if let Some(report) = report.map(str::trim).filter(|it| !it.is_empty()) {
        news["report"] = json!(report);
    }
    news
}

/// Adds news of a helper to the call it came from. Null takes something back.
pub fn learn(call: &mut Value, news: &Value) {
    if !call["helper"].is_object() {
        call["helper"] = json!({});
    }
    if let (Some(known), Some(news)) = (call["helper"].as_object_mut(), news.as_object()) {
        known.extend(news.clone());
        known.retain(|_, value| !value.is_null());
    }
}

/// The helper a call is about, as long as that one is at work.
pub fn at_work(call: &Value) -> Option<&str> {
    let helper = &call["helper"];
    helper["id"]
        .as_str()
        .filter(|_| helper["state"] == "running")
}

/// The steps of an agent's plan in the terms the interface draws.
pub fn steps(entries: &Value) -> Value {
    let all = entries.as_array().into_iter().flatten();
    let steps = all.filter_map(|it| {
        let title = it["content"].as_str().or_else(|| it["title"].as_str())?;
        let title = title.trim();
        (!title.is_empty()).then(|| json!({ "title": title, "status": it["status"] }))
    });
    json!({ "steps": steps.collect::<Vec<_>>() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_a_helper_past_its_call() {
        let mut call = json!({ "kind": "tool-call", "state": "completed" });
        assert_eq!(at_work(&call), None);
        learn(&mut call, &begins("h"));
        learn(&mut call, &json!({ "doing": "ls" }));
        assert_eq!(at_work(&call), Some("h"));
        learn(&mut call, &ends(Some("completed"), Some(" Done. ")));
        assert_eq!(at_work(&call), None);
        assert_eq!(call["helper"]["report"], "Done.");
        assert!(call["helper"].get("doing").is_none());
        // It is called upon again.
        learn(&mut call, &begins("h"));
        assert_eq!(at_work(&call), Some("h"));
        assert!(call["helper"].get("report").is_none());
        learn(&mut call, &ends(Some("killed"), None));
        assert_eq!(call["helper"]["state"], "stopped");
    }
}
