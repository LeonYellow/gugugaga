//! Chats as other programs and agents see and use them.

use serde_json::{json, Value};
use std::time::{Duration, Instant};

use super::super::{new_id, Answer, Backend};
use super::{journal, Chats};

fn options(list: &Value) -> Vec<Value> {
    let all = list.as_array().into_iter().flatten();
    all.map(|it| json!({ "id": it["id"], "label": it["label"], "about": it["description"] }))
        .collect()
}

/// The interface says "attention" and "idle" where agents in terminals say "waiting" and "done".
fn state(summary: &Value) -> &str {
    match summary["status"].as_str() {
        Some("working") => "working",
        Some("attention") => "waiting",
        _ => "done",
    }
}

fn normalized_questions(body: &Value) -> Vec<Value> {
    if let Some(all) = body["questions"].as_array().filter(|it| !it.is_empty()) {
        return all
            .iter()
            .enumerate()
            .map(|(idx, q)| {
                let id = q["id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map_or_else(|| format!("q{idx}"), ToOwned::to_owned);
                json!({
                    "id": id,
                    "header": q["header"],
                    "text": q["question"],
                    "multiSelect": q["multiSelect"] == true,
                    "freeText": q["freeTextQuestionId"].is_string(),
                    "options": options(&q["options"]),
                })
            })
            .collect();
    }
    let id = body["id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or("q0");
    let free = body["freeTextQuestionId"].is_string()
        || body["options"].as_array().is_none_or(Vec::is_empty);
    vec![json!({
        "id": id,
        "header": body["header"],
        "text": body["question"],
        "multiSelect": body["multiSelect"] == true,
        "freeText": free,
        "options": options(&body["options"]),
    })]
}

fn non_empty_trimmed(value: &Value) -> Option<&str> {
    value.as_str().map(str::trim).filter(|s| !s.is_empty())
}

fn build_question_answers(body: &Value, params: &Value) -> Vec<Value> {
    if let Some(entries) = params["answers"].as_array() {
        let mut out = Vec::new();
        for entry in entries {
            let Some(qid) = entry["questionId"].as_str().filter(|s| !s.is_empty()) else {
                continue;
            };
            let option_ids: Vec<&str> = entry["optionIds"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter(|s| !s.is_empty())
                .collect();
            let other = non_empty_trimmed(&entry["other"])
                .or_else(|| non_empty_trimmed(&entry["freeText"]))
                .or_else(|| non_empty_trimmed(&entry["text"]));
            if option_ids.is_empty() && other.is_none() {
                continue;
            }
            let mut answer = json!({
                "questionId": qid,
                "optionIds": option_ids,
            });
            if let Some(text) = other {
                answer["other"] = json!(text);
            }
            out.push(answer);
        }
        return out;
    }
    let qid = params["questionId"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or_else(|| {
            body["questions"]
                .as_array()
                .and_then(|all| all.first())
                .and_then(|q| q["id"].as_str())
                .filter(|s| !s.is_empty())
        })
        .or_else(|| body["id"].as_str().filter(|s| !s.is_empty()))
        .unwrap_or("q0");
    let option_ids: Vec<&str> = match params["options"].as_array() {
        Some(list) => list
            .iter()
            .filter_map(Value::as_str)
            .filter(|s| !s.is_empty())
            .collect(),
        None => params["option"]
            .as_str()
            .filter(|s| !s.is_empty())
            .into_iter()
            .collect(),
    };
    let other = non_empty_trimmed(&params["other"])
        .or_else(|| non_empty_trimmed(&params["text"]))
        .or_else(|| non_empty_trimmed(&params["freeText"]));
    if option_ids.is_empty() && other.is_none() {
        return Vec::new();
    }
    let mut answer = json!({
        "questionId": qid,
        "optionIds": option_ids,
    });
    if let Some(text) = other {
        answer["other"] = json!(text);
    }
    vec![answer]
}

fn line(item: &Value) -> Option<Value> {
    let body = &item["body"];
    let id = &item["itemId"];
    let open = body["resolution"]["state"] == "pending";
    Some(match body["kind"].as_str()? {
        "message" => {
            let blocks = body["blocks"].as_array().into_iter().flatten();
            let text: Vec<&str> = blocks.filter_map(|it| it["text"].as_str()).collect();
            json!({ "id": id, "who": body["role"], "text": text.join("\n") })
        }
        "tool-call" => {
            let input = body["input"]
                .as_str()
                .map_or_else(|| body["input"].to_string(), Into::into);
            let input: String = input.chars().take(300).collect();
            json!({ "id": id, "who": "tool", "text": body["name"], "detail": input, "state": body["state"] })
        }
        "approval" => json!({
            "id": id, "who": "approval", "text": body["title"], "detail": body["detail"], "open": open,
            "declineFeedback": body["declineFeedback"] == true,
            "options": options(&body["options"]),
        }),
        "question" => json!({
            "id": id, "who": "question", "text": body["question"], "open": open,
            "options": options(&body["options"]),
            "questions": normalized_questions(body),
        }),
        "status" => json!({ "id": id, "who": "note", "text": body["text"] }),
        _ => return None,
    })
}

impl Chats {
    pub fn overview(&self, backend: &Backend) -> Vec<Value> {
        let all = self.summaries(backend);
        all.iter()
            .map(|it| json!({
                "id": it["sessionId"], "kind": "chat", "agent": it["agent"], "state": state(it),
                "worktree": it["workspaceId"], "name": it["conversationName"], "prompt": it["latestPrompt"],
                "said": it["lastAssistantMessage"], "tool": it["toolName"],
            }))
            .collect()
    }

    /// Sends a message, optionally recording the originating chat id for cross-session provenance.
    pub fn tell_from(
        &self,
        backend: &Backend,
        id: &str,
        text: &str,
        from_chat: Option<&str>,
    ) -> Answer {
        let mut body = journal::message("user", text);
        if let Some(src) = from_chat
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != id)
        {
            body["origin"] = json!("from-chat");
            body["fromChat"] = json!({ "chatId": src });
        }
        let sent = self.find(backend, id)?.send(&json!({
            "envelope": { "clientOperationId": new_id() },
            "body": body,
            "delivery": "queue-if-active",
        }))?;
        Ok(json!({ "id": id, "delivered": sent["queued"].is_null() }))
    }

    /// Lists chats without waking cold sessions or spawning driver processes.
    pub fn cold_list(&self, backend: &Backend, params: &Value) -> Answer {
        let wanted_ws = match params["worktree"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "all")
        {
            Some("__global__" | "global") => Some(super::GLOBAL_WORKSPACE.to_owned()),
            Some(sel) => {
                let raw = sel.strip_prefix("id:").unwrap_or(sel);
                if raw == super::GLOBAL_WORKSPACE {
                    Some(super::GLOBAL_WORKSPACE.to_owned())
                } else if raw.starts_with("folder:") && backend.workspace_folder(raw).is_some() {
                    Some(raw.to_owned())
                } else {
                    Some(
                        backend.projects.named_workspace(sel)?["id"]
                            .as_str()
                            .unwrap_or_default()
                            .to_owned(),
                    )
                }
            }
            None => None,
        };
        let query = params["query"]
            .as_str()
            .map(|q| q.trim().to_lowercase())
            .filter(|q| !q.is_empty());
        let limit = params["limit"].as_u64().unwrap_or(50).clamp(1, 500) as usize;

        let about_doc = self.about.read();
        let Some(all_map) = about_doc.as_object() else {
            return Ok(json!({ "chats": [] }));
        };
        let open_guard = crate::host::lock(&self.open);
        let live: Vec<(String, Option<std::sync::Arc<super::session::Chat>>, Value)> = all_map
            .iter()
            .map(|(id, meta)| (id.clone(), open_guard.get(id).cloned(), meta.clone()))
            .collect();
        drop(open_guard);

        let mut rows: Vec<(u64, Value)> = Vec::new();
        for (id, open_chat, meta) in live {
            let (ws, ctx_ws, agent, model, title, st, updated, forked) = match open_chat {
                Some(chat) => {
                    let s = chat.summary();
                    (
                        s["workspaceId"].as_str().unwrap_or_default().to_owned(),
                        s["contextWorkspace"].as_str().map(ToOwned::to_owned),
                        s["agent"].as_str().unwrap_or_default().to_owned(),
                        s["model"].as_str().map(ToOwned::to_owned),
                        s["conversationName"]
                            .as_str()
                            .or_else(|| s["latestPrompt"].as_str())
                            .unwrap_or_default()
                            .to_owned(),
                        state(&s).to_owned(),
                        s["updatedAt"].as_u64().unwrap_or(0),
                        s["forkedFrom"].as_str().map(ToOwned::to_owned),
                    )
                }
                None => {
                    let ws = meta["workspace"].as_str().unwrap_or_default().to_owned();
                    let ctx_ws = meta["contextWorkspace"].as_str().map(ToOwned::to_owned);
                    let agent = meta["agent"].as_str().unwrap_or_default().to_owned();
                    let model = meta["options"]["model"]
                        .as_str()
                        .or_else(|| meta["model"].as_str())
                        .map(ToOwned::to_owned);
                    let mut title = meta["name"].as_str().unwrap_or_default().to_owned();
                    if title.trim().is_empty() {
                        let jfile = self.folder.join(format!("{id}.jsonl"));
                        if jfile.is_file() {
                            if let Some(first_user) =
                                journal::Journal::peek(&jfile).into_iter().find(|it| {
                                    it.body["kind"] == "message"
                                        && it.body["role"] == "user"
                                        && !matches!(
                                            it.body["origin"].as_str(),
                                            Some("bot-created" | "took-over")
                                        )
                                })
                            {
                                title = first_user
                                    .text()
                                    .split_whitespace()
                                    .collect::<Vec<_>>()
                                    .join(" ")
                                    .chars()
                                    .take(60)
                                    .collect();
                            }
                        }
                    }
                    let updated = meta["updated"]
                        .as_u64()
                        .or_else(|| meta["created"].as_u64())
                        .unwrap_or(0);
                    let forked = meta["forkedFrom"].as_str().map(ToOwned::to_owned);
                    (
                        ws,
                        ctx_ws,
                        agent,
                        model,
                        title,
                        "cold".to_owned(),
                        updated,
                        forked,
                    )
                }
            };

            if let Some(ref w) = wanted_ws {
                let matches_ws = ws == *w || ctx_ws.as_deref() == Some(w.as_str());
                if !matches_ws {
                    continue;
                }
            }
            if let Some(ref q) = query {
                let hay = format!("{id} {title} {agent} {}", model.as_deref().unwrap_or(""));
                if !hay.to_lowercase().contains(q) {
                    continue;
                }
            }
            rows.push((
                updated,
                json!({
                    "id": id,
                    "name": title,
                    "agent": agent,
                    "model": model,
                    "state": st,
                    "worktree": ws,
                    "contextWorkspace": ctx_ws,
                    "forkedFrom": forked,
                    "updatedAt": updated,
                }),
            ));
        }
        rows.sort_by_key(|row| std::cmp::Reverse(row.0));
        rows.truncate(limit);
        let chats: Vec<Value> = rows.into_iter().map(|(_, v)| v).collect();
        Ok(json!({ "chats": chats }))
    }

    /// Reads visible transcript lines of any live or cold chat without waking its runtime or marking read.
    pub fn cold_read(&self, id: &str, limit: u64) -> Answer {
        let id = id.trim();
        if id.is_empty() {
            return Err(
                "missing_id: Pass a chat id with --id <id>. See gugugaga chat list.".into(),
            );
        }
        let meta = self.about.read()[id].clone();
        if meta.is_null() {
            return Err(format!(
                "chat_not_found: No chat {id}. See gugugaga chat list."
            ));
        }
        let limit = limit.clamp(1, 500) as usize;
        let open_chat = crate::host::lock(&self.open).get(id).cloned();
        let (items, st, name, agent, ws) = match open_chat {
            Some(chat) => {
                let s = chat.summary();
                (
                    chat.peek_items(),
                    state(&s).to_owned(),
                    s["conversationName"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                    s["agent"].as_str().unwrap_or_default().to_owned(),
                    s["workspaceId"].as_str().unwrap_or_default().to_owned(),
                )
            }
            None => {
                let jfile = self.folder.join(format!("{id}.jsonl"));
                (
                    journal::Journal::peek(&jfile),
                    "cold".to_owned(),
                    meta["name"].as_str().unwrap_or_default().to_owned(),
                    meta["agent"].as_str().unwrap_or_default().to_owned(),
                    meta["workspace"].as_str().unwrap_or_default().to_owned(),
                )
            }
        };
        let all_lines: Vec<Value> = items
            .iter()
            .filter(|it| {
                !matches!(
                    it.body["origin"].as_str(),
                    Some("bot-created" | "took-over")
                )
            })
            .map(journal::Item::publish)
            .filter_map(|v| line(&v))
            .collect();
        let total = all_lines.len();
        let skip = total.saturating_sub(limit);
        let shown = all_lines[skip..].to_vec();
        Ok(json!({
            "id": id,
            "name": name,
            "agent": agent,
            "state": st,
            "worktree": ws,
            "totalLines": total,
            "hasOlder": skip > 0,
            "lines": shown,
        }))
    }

    fn resolve_target_workspace(
        &self,
        backend: &Backend,
        params: &Value,
        default_source_ws: Option<&str>,
    ) -> Result<(String, Option<String>, Option<Value>), String> {
        let new_wt = params["newWorktree"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(wt_name) = new_wt {
            let repo_id = if let Some(repo_sel) = params["repo"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                backend.projects.named_repo(repo_sel)?["id"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned()
            } else if let Some(src_ws) = default_source_ws
                .or_else(|| params["worktree"].as_str())
                .filter(|s| !s.is_empty() && *s != super::GLOBAL_WORKSPACE)
            {
                let ws_val = if src_ws.contains("::") {
                    json!({ "id": src_ws.strip_prefix("id:").unwrap_or(src_ws) })
                } else {
                    backend.projects.named_workspace(src_ws)?
                };
                ws_val["id"]
                    .as_str()
                    .and_then(|w| w.split_once("::"))
                    .map(|(r, _)| r.to_owned())
                    .ok_or("Cannot create a git worktree for a non-git folder workspace")?
            } else {
                return Err(
                    "Specify --repo <project> or run inside a git workspace to use --new-worktree."
                        .into(),
                );
            };
            let carry_dir = if params["carryChanges"] == true {
                default_source_ws
                    .and_then(|ws| backend.workspace_folder(ws))
                    .filter(|p| !p.is_empty())
            } else {
                None
            };
            let mut create_args = json!({
                "repoId": repo_id,
                "name": wt_name,
                "baseBranch": params["baseBranch"],
                "displayName": params["title"],
                "cliProvenance": params["byCommand"],
            });
            if let Some(dir) = carry_dir {
                create_args["carryChangesFrom"] = json!(dir);
            }
            let made = backend.request("worktrees:create", create_args)?;
            let new_ws_id = made["worktree"]["id"]
                .as_str()
                .ok_or("The new worktree could not be created")?
                .to_owned();
            backend.emit_all("repos:changed", &json!([]));
            return Ok((new_ws_id, None, Some(made)));
        }

        if params["global"] == true {
            let ctx_ws = match params["worktree"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != super::GLOBAL_WORKSPACE)
            {
                Some(sel) => backend
                    .projects
                    .named_workspace(sel)
                    .ok()
                    .and_then(|w| w["id"].as_str().map(ToOwned::to_owned)),
                None => None,
            };
            return Ok((super::GLOBAL_WORKSPACE.to_owned(), ctx_ws, None));
        }

        if let Some(sel) = params["worktree"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if sel == super::GLOBAL_WORKSPACE || sel == "global" {
                return Ok((super::GLOBAL_WORKSPACE.to_owned(), None, None));
            }
            let raw = sel.strip_prefix("id:").unwrap_or(sel);
            if raw.starts_with("folder:") && backend.workspace_folder(raw).is_some() {
                return Ok((raw.to_owned(), None, None));
            }
            if let Ok(ws) = backend.projects.named_workspace(sel) {
                return Ok((ws["id"].as_str().unwrap_or_default().to_owned(), None, None));
            }
        }
        if let Some(repo_sel) = params["repo"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let repo = backend.projects.named_repo(repo_sel)?;
            let spaces = backend.projects.workspaces(&repo)?;
            if let Some(main) = spaces.first() {
                return Ok((
                    main["id"].as_str().unwrap_or_default().to_owned(),
                    None,
                    None,
                ));
            }
        }
        if let Some(src) = default_source_ws.filter(|s| !s.is_empty()) {
            return Ok((src.to_owned(), None, None));
        }
        Ok((super::GLOBAL_WORKSPACE.to_owned(), None, None))
    }

    /// Creates a new structured chat session (in-place workspace, global, or new isolated worktree).
    pub fn create_via_cli(&self, backend: &Backend, params: &Value) -> Answer {
        let agent = params["agent"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| {
                backend
                    .preferences
                    .setting("defaultTuiAgent")
                    .as_str()
                    .filter(|s| !s.is_empty() && *s != "blank" && super::is_installed(backend, s))
                    .unwrap_or("codex")
                    .to_owned()
            });
        let (workspace, ctx_ws, made_wt) = self.resolve_target_workspace(backend, params, None)?;
        let id = new_id();
        let mut options = serde_json::Map::new();
        if let Some(m) = params["model"].as_str().filter(|s| !s.is_empty()) {
            options.insert("model".into(), json!(m));
        }
        if let Some(e) = params["effort"].as_str().filter(|s| !s.is_empty()) {
            options.insert("effort".into(), json!(e));
        }
        let mut create_req = json!({
            "envelope": { "sessionId": id, "clientOperationId": new_id() },
            "agent": agent,
            "worktree": workspace,
            "options": Value::Object(options),
            "title": params["title"],
        });
        if let Some(ref cw) = ctx_ws {
            create_req["contextWorkspace"] = json!(cw);
        }
        let prompt = params["prompt"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(p) = prompt {
            let mut body = journal::message("user", p);
            if let Some(src) = params["fromChat"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                body["origin"] = json!("from-chat");
                body["fromChat"] = json!({ "chatId": src });
            }
            create_req["firstMessage"] = json!({
                "clientMessageId": new_id(),
                "body": body,
            });
        }
        super::create(backend, &create_req)?;
        if let Some(wt) = &made_wt {
            if let Ok(chat) = self.find(backend, &id) {
                let branch = wt["worktree"]["branch"].as_str().unwrap_or("");
                let copied = wt["copiedIncludeFiles"].as_u64().unwrap_or(0);
                let note = if copied > 0 {
                    format!("已创建隔离 Worktree（分支 {branch}，拷入 {copied} 个环境文件）")
                } else {
                    format!("已创建隔离 Worktree（分支 {branch}）")
                };
                chat.add_status_note(&note);
            }
        }
        if let Some(caller) = params["reportTo"].as_str().filter(|s| !s.is_empty()) {
            super::super::steering::watch_chat(backend, &id, caller, prompt.is_some());
        }
        if params["focus"] == true {
            backend.emit_all("ui:openChat", &json!([{ "sessionId": id }]));
        }
        Ok(json!({
            "id": id,
            "agent": agent,
            "worktree": workspace,
            "contextWorkspace": ctx_ws,
        }))
    }

    /// Forks an existing live or cold chat (optionally up to `turnItemId`, and optionally into a new
    /// git worktree carrying uncommitted changes).
    pub fn fork_chat(&self, backend: &Backend, params: &Value) -> Answer {
        let src_id = params["id"]
            .as_str()
            .or_else(|| params["sessionId"].as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or("missing_id: Pass the source chat id with --id <id>.")?;
        let src_about = self.about.read()[src_id].clone();
        if src_about.is_null() {
            return Err(format!(
                "chat_not_found: No chat {src_id}. See gugugaga chat list."
            ));
        }
        let open_src = crate::host::lock(&self.open).get(src_id).cloned();
        let src_items = match &open_src {
            Some(chat) => chat.peek_items(),
            None => journal::Journal::peek(&self.folder.join(format!("{src_id}.jsonl"))),
        };
        let src_ws = src_about["workspace"]
            .as_str()
            .unwrap_or(super::GLOBAL_WORKSPACE);
        let src_ctx_ws = src_about["contextWorkspace"].as_str();
        let effective_src_ws = if src_ws == super::GLOBAL_WORKSPACE {
            src_ctx_ws.unwrap_or(super::GLOBAL_WORKSPACE)
        } else {
            src_ws
        };

        let mut fork_params = params.clone();
        if fork_params["newWorktree"].is_string() && fork_params.get("carryChanges").is_none() {
            // Default to carrying uncommitted changes when forking into a new worktree unless disabled.
            fork_params["carryChanges"] = json!(true);
        }
        let (target_ws, target_ctx_ws, made_wt) =
            self.resolve_target_workspace(backend, &fork_params, Some(effective_src_ws))?;

        let (final_ws, final_ctx_ws, final_ctx_folder) = if src_ws == super::GLOBAL_WORKSPACE
            && made_wt.is_none()
            && params["worktree"].is_null()
        {
            (
                super::GLOBAL_WORKSPACE.to_owned(),
                src_ctx_ws.map(ToOwned::to_owned),
                src_about["contextFolder"].as_str().map(ToOwned::to_owned),
            )
        } else {
            (target_ws, target_ctx_ws, None)
        };

        let agent = params["agent"]
            .as_str()
            .filter(|s| !s.is_empty())
            .or_else(|| src_about["agent"].as_str())
            .unwrap_or("codex")
            .to_owned();
        let mut options = src_about["options"]
            .as_object()
            .cloned()
            .unwrap_or_default();
        if let Some(m) = params["model"].as_str().filter(|s| !s.is_empty()) {
            options.insert("model".into(), json!(m));
        }
        if let Some(e) = params["effort"].as_str().filter(|s| !s.is_empty()) {
            options.insert("effort".into(), json!(e));
        }
        let base_title = src_about["name"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("会话");
        let title = params["title"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("{base_title} (分叉)"));

        let new_id_str = new_id();
        let new_file = self.folder.join(format!("{new_id_str}.jsonl"));
        let mut seeded_journal = journal::Journal::open(&new_file);
        let up_to = params["turnItemId"].as_str().filter(|s| !s.is_empty());
        seeded_journal.seed_fork(&src_items, up_to);

        let mut create_req = json!({
            "envelope": { "sessionId": new_id_str, "clientOperationId": new_id() },
            "agent": agent,
            "worktree": final_ws,
            "options": Value::Object(options),
            "forkedFrom": src_id,
            "name": title,
            "named": params["title"].is_string(),
            "surfaceTab": params["surfaceTab"] != false,
        });
        if let Some(ref cw) = final_ctx_ws {
            create_req["contextWorkspace"] = json!(cw);
        }
        if let Some(ref cf) = final_ctx_folder {
            create_req["contextFolder"] = json!(cf);
        }
        let prompt = params["prompt"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(p) = prompt {
            create_req["firstMessage"] = json!({
                "clientMessageId": new_id(),
                "body": journal::message("user", p),
            });
        }
        super::create(backend, &create_req)?;

        if let Ok(chat) = self.find(backend, &new_id_str) {
            let note = if let Some(wt) = &made_wt {
                let br = wt["worktree"]["branch"].as_str().unwrap_or("");
                let carried = wt["carriedChanges"].as_u64().unwrap_or(0);
                let copied = wt["copiedIncludeFiles"].as_u64().unwrap_or(0);
                match (carried > 0, copied > 0) {
                    (true, true) => format!(
                        "已分叉至新 Worktree（分支 {br}，带入 {carried} 处未提交改动与 {copied} 个环境文件）"
                    ),
                    (true, false) => {
                        format!("已分叉至新 Worktree（分支 {br}，带入 {carried} 处未提交改动）")
                    }
                    (false, true) => {
                        format!("已分叉至新 Worktree（分支 {br}，拷入 {copied} 个环境文件）")
                    }
                    (false, false) => format!("已分叉至新 Worktree（分支 {br}）"),
                }
            } else {
                "已从原会话分叉（后续修改与对话相互独立）".to_owned()
            };
            chat.add_status_note(&note);
        }

        if let Some(caller) = params["reportTo"].as_str().filter(|s| !s.is_empty()) {
            super::super::steering::watch_chat(backend, &new_id_str, caller, prompt.is_some());
        }
        if params["focus"] == true {
            backend.emit_all("ui:openChat", &json!([{ "sessionId": new_id_str }]));
        }
        Ok(json!({
            "id": new_id_str,
            "forkedFrom": src_id,
            "agent": agent,
            "worktree": final_ws,
            "contextWorkspace": final_ctx_ws,
            "newWorktree": made_wt.as_ref().map(|m| &m["worktree"]),
            "carriedChanges": made_wt.as_ref().and_then(|m| m["carriedChanges"].as_u64()).unwrap_or(0),
        }))
    }

    /// Waits for one or multiple chats (`--id` or comma-separated `--ids`), returning when all
    /// (or any, when `any == true`) finish working or ask for user input.
    pub fn wait_many(&self, backend: &Backend, ids: &[String], any: bool, limit_ms: u64) -> Answer {
        if ids.is_empty() {
            return Err("missing_id: Pass --id <id> or --ids <id1,id2>.".into());
        }
        if ids.len() == 1 {
            return self.wait(backend, &ids[0], limit_ms);
        }
        let chats: Vec<(String, std::sync::Arc<super::session::Chat>)> = ids
            .iter()
            .map(|id| Ok((id.clone(), self.find(backend, id)?)))
            .collect::<Result<Vec<_>, String>>()?;
        let start = Instant::now();
        loop {
            let snapshots: Vec<Value> = chats
                .iter()
                .map(|(id, chat)| {
                    let s = chat.summary();
                    let st = state(&s);
                    json!({
                        "id": id,
                        "reached": st != "working",
                        "state": st,
                        "said": s["lastAssistantMessage"],
                    })
                })
                .collect();
            let done = if any {
                snapshots.iter().any(|it| it["reached"] == true)
            } else {
                snapshots.iter().all(|it| it["reached"] == true)
            };
            if done || start.elapsed() >= Duration::from_millis(limit_ms) {
                return Ok(json!({
                    "reached": done,
                    "chats": snapshots,
                }));
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    pub fn cli_call(&self, backend: &Backend, action: &str, params: &Value) -> Option<Answer> {
        let id = params["id"].as_str().unwrap_or_default().trim();
        Some(match action {
            "list" => self.cold_list(backend, params),
            "read" => self.cold_read(id, params["limit"].as_u64().unwrap_or(80)),
            "create" => self.create_via_cli(backend, params),
            "fork" => self.fork_chat(backend, params),
            "send" => self.tell_from(
                backend,
                id,
                params["text"].as_str().unwrap_or_default(),
                params["fromChat"].as_str(),
            ),
            "wait" => {
                let mut ids: Vec<String> = Vec::new();
                if !id.is_empty() {
                    ids.push(id.to_owned());
                }
                if let Some(many) = params["ids"].as_str() {
                    for part in many.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                        if !ids.iter().any(|x| x == part) {
                            ids.push(part.to_owned());
                        }
                    }
                }
                self.wait_many(
                    backend,
                    &ids,
                    params["any"] == true,
                    params["timeoutMs"].as_u64().unwrap_or(600_000),
                )
            }
            "stop" => self.interrupt(backend, id),
            "open" => {
                if id.is_empty() || self.about.read()[id].is_null() {
                    return Some(Err(format!(
                        "chat_not_found: No chat {id}. See gugugaga chat list."
                    )));
                }
                backend.emit_all("ui:openChat", &json!([{ "sessionId": id }]));
                Ok(json!({ "id": id, "opened": true }))
            }
            "rename" => {
                let Some(title) = params["title"]
                    .as_str()
                    .or_else(|| params["name"].as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return Some(Err("missing_title: Pass --title <text>.".into()));
                };
                match self.find(backend, id) {
                    Ok(chat) => {
                        chat.rename(Some(title));
                        Ok(json!({ "id": id, "title": title, "renamed": true }))
                    }
                    Err(err) => Err(err),
                }
            }
            _ => return None,
        })
    }

    /// What was said and done last, short enough for a small screen.
    pub fn transcript(&self, backend: &Backend, id: &str, limit: u64) -> Answer {
        let chat = self.find(backend, id)?;
        let page = chat.page("tail", &Value::Null, Some(limit));
        let items = page["items"].as_array().into_iter().flatten();
        let lines: Vec<Value> = items.filter_map(line).collect();
        let summary = chat.summary();
        Ok(json!({
            "id": id, "state": state(&summary), "agent": summary["agent"], "name": summary["conversationName"],
            "lines": lines, "hasOlder": page["hasOlder"],
        }))
    }

    /// Answers what an agent asks: with one of the options, in words, or both.
    pub fn respond(&self, backend: &Backend, id: &str, params: &Value) -> Answer {
        let chat = self.find(backend, id)?;
        let item = params["item"].as_str().unwrap_or_default();
        let body = chat.item(item)?["item"]["body"].clone();
        let (option, words) = (params["option"].as_str(), params["text"].as_str());
        if body["kind"] == "approval" {
            let trimmed = words.map(str::trim).filter(|s| !s.is_empty());
            return chat.decide(item, option.unwrap_or_default(), trimmed);
        }
        let answers = build_question_answers(&body, params);
        chat.reply(item, &answers)
    }

    pub fn interrupt(&self, backend: &Backend, id: &str) -> Answer {
        Ok(self.find(backend, id)?.cancel(&json!({})))
    }

    /// Starts a chat that begins with `prompt`.
    pub fn begin(&self, backend: &Backend, agent: &str, workspace: &str, prompt: &str) -> Answer {
        let id = new_id();
        super::create(
            backend,
            &json!({
                "envelope": { "sessionId": id }, "agent": agent, "worktree": format!("id:{workspace}"),
                "firstMessage": { "clientMessageId": new_id(), "body": journal::message("user", prompt) },
            }),
        )?;
        Ok(json!({ "id": id, "agent": agent, "worktree": workspace }))
    }

    /// Waits until the agent has nothing left to do, or asks something.
    pub fn wait(&self, backend: &Backend, id: &str, limit: u64) -> Answer {
        let chat = self.find(backend, id)?;
        let start = Instant::now();
        loop {
            let summary = chat.summary();
            let reached = state(&summary) != "working";
            if reached || start.elapsed() > Duration::from_millis(limit) {
                return Ok(json!({
                    "id": id, "reached": reached, "state": state(&summary),
                    "said": summary["lastAssistantMessage"],
                }));
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_multi_question_items_preserving_all_questions() {
        let item = json!({
            "itemId": "ask:1:q",
            "body": {
                "kind": "question",
                "question": "Pick one",
                "options": [{ "id": "a", "label": "A" }],
                "resolution": { "state": "pending" },
                "questions": [
                    {
                        "id": "q0",
                        "header": "Mode",
                        "question": "Pick one",
                        "multiSelect": false,
                        "options": [
                            { "id": "a", "label": "A", "description": "first" },
                            { "id": "b", "label": "B" }
                        ]
                    },
                    {
                        "id": "q1",
                        "header": "Targets",
                        "question": "Pick several",
                        "multiSelect": true,
                        "options": [
                            { "id": "mac", "label": "macOS" },
                            { "id": "ios", "label": "iOS" }
                        ]
                    },
                    {
                        "id": "q2",
                        "header": "Notes",
                        "question": "Anything else?",
                        "multiSelect": false,
                        "freeTextQuestionId": "q2",
                        "options": []
                    }
                ]
            }
        });
        let shown = line(&item).unwrap();
        let qs = shown["questions"].as_array().unwrap();
        assert_eq!(qs.len(), 3);
        assert_eq!(qs[0]["id"], "q0");
        assert_eq!(qs[0]["multiSelect"], false);
        assert_eq!(qs[1]["id"], "q1");
        assert_eq!(qs[1]["multiSelect"], true);
        assert_eq!(qs[1]["options"].as_array().unwrap().len(), 2);
        assert_eq!(qs[2]["id"], "q2");
        assert_eq!(qs[2]["freeText"], true);
    }

    #[test]
    fn builds_multi_and_legacy_question_answers_using_other_key() {
        let body = json!({
            "kind": "question",
            "questions": [
                { "id": "q0", "question": "First" },
                { "id": "q1", "question": "Second" },
                { "id": "q2", "question": "Third" }
            ]
        });
        let multi = build_question_answers(
            &body,
            &json!({
                "answers": [
                    { "questionId": "q0", "optionIds": ["a"] },
                    { "questionId": "q1", "optionIds": ["mac", "ios"] },
                    { "questionId": "q2", "optionIds": [], "other": "  keep it small  " },
                    { "questionId": "q3", "optionIds": [], "other": "   " }
                ]
            }),
        );
        assert_eq!(
            multi,
            vec![
                json!({ "questionId": "q0", "optionIds": ["a"] }),
                json!({ "questionId": "q1", "optionIds": ["mac", "ios"] }),
                json!({ "questionId": "q2", "optionIds": [], "other": "keep it small" }),
            ]
        );

        let legacy = build_question_answers(&body, &json!({ "option": "a", "text": " extra " }));
        assert_eq!(
            legacy,
            vec![json!({ "questionId": "q0", "optionIds": ["a"], "other": "extra" })]
        );

        let legacy_free_only = build_question_answers(&body, &json!({ "text": "custom reply" }));
        assert_eq!(
            legacy_free_only,
            vec![json!({ "questionId": "q0", "optionIds": [], "other": "custom reply" })]
        );

        let skipped = build_question_answers(&body, &json!({ "text": "   " }));
        assert!(skipped.is_empty());
    }
}
