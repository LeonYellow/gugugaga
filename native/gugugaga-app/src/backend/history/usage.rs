//! Token, cost, daily series, breakdown and recent-session analytics aggregated from indexed transcripts.

use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::Path;

use super::super::{Backend, Document};
use super::index::Index;
use super::model::{matches_scope, norm_path, CachedSession, DailyUsage};
use super::pricing::{
    claude_cost_usd, codex_cost_usd, normalize_claude_model, normalize_codex_model, ClaudeTokens,
    CodexTokens,
};
use super::time::{cutoff_day, format_iso_ms, local_day_string, now_ms, today_local_day};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    Claude,
    Codex,
    Antigravity,
    OpenCode,
    Muse,
}

impl Provider {
    pub fn from_prefix(prefix: &str) -> Option<Self> {
        match prefix {
            "claudeUsage" => Some(Self::Claude),
            "codexUsage" => Some(Self::Codex),
            "antigravityUsage" => Some(Self::Antigravity),
            "openCodeUsage" | "opencodeUsage" => Some(Self::OpenCode),
            "museUsage" => Some(Self::Muse),
            _ => None,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Antigravity => "antigravity",
            Self::OpenCode => "openCode",
            Self::Muse => "muse",
        }
    }

    fn presence_field(self) -> &'static str {
        match self {
            Self::Claude => "hasAnyClaudeData",
            Self::Codex => "hasAnyCodexData",
            Self::Antigravity => "hasAnyAntigravityData",
            Self::OpenCode => "hasAnyOpenCodeData",
            Self::Muse => "hasAnyMuseData",
        }
    }

    fn agents(self) -> &'static [&'static str] {
        match self {
            Self::Claude => &["claude"],
            Self::Codex => &["codex", "codex-archived"],
            Self::Antigravity => &["antigravity-db"],
            Self::OpenCode => &["opencode", "opencode2"],
            Self::Muse => &["muse"],
        }
    }

    fn default_enabled(self) -> bool {
        !matches!(self, Self::Muse)
    }
}

pub fn default_prefs() -> Value {
    json!({
        "claude": { "enabled": true, "lastScanStartedAt": null, "lastScanCompletedAt": null },
        "codex": { "enabled": true, "lastScanStartedAt": null, "lastScanCompletedAt": null },
        "antigravity": { "enabled": true, "lastScanStartedAt": null, "lastScanCompletedAt": null },
        "openCode": { "enabled": true, "lastScanStartedAt": null, "lastScanCompletedAt": null },
        "muse": { "enabled": false, "lastScanStartedAt": null, "lastScanCompletedAt": null },
    })
}

pub fn default_stats() -> Value {
    json!({
        "totalAgentsSpawned": 0,
        "totalPRsCreated": 0,
        "totalAgentTimeMs": 0,
        "firstEventAt": null,
    })
}

pub fn handle_provider(
    backend: &Backend,
    index: &Index,
    prefs: &Document,
    provider: Provider,
    action: &str,
    params: &Value,
) -> Result<Value, String> {
    let scope = params["scope"].as_str().unwrap_or("gugugaga");
    let range = params["range"].as_str().unwrap_or("30d");
    let limit = params["limit"]
        .as_u64()
        .map_or(10, |n| (n as usize).clamp(1, 200));
    let kind = params["kind"].as_str().unwrap_or("model");

    match action {
        "getScanState" => Ok(scan_state_value(index, prefs, provider, false)),
        "setEnabled" => {
            let enabled = params["enabled"] == true;
            let k = provider.key();
            prefs.change(|doc| {
                if !doc[k].is_object() {
                    doc[k] = json!({});
                }
                doc[k]["enabled"] = json!(enabled);
            });
            Ok(scan_state_value(index, prefs, provider, false))
        }
        "refresh" => {
            let started = now_ms();
            let _ = index.refresh_all(Some(provider.agents()), false);
            let completed = now_ms();
            let k = provider.key();
            prefs.change(|doc| {
                if !doc[k].is_object() {
                    doc[k] = json!({});
                }
                doc[k]["lastScanStartedAt"] = json!(started);
                doc[k]["lastScanCompletedAt"] = json!(completed);
            });
            Ok(scan_state_value(index, prefs, provider, true))
        }
        "getSnapshot" => Ok(build_snapshot(
            backend, index, prefs, provider, scope, range, limit,
        )),
        "getSummary" => Ok(
            build_snapshot(backend, index, prefs, provider, scope, range, limit)["summary"].clone(),
        ),
        "getDaily" => Ok(
            build_snapshot(backend, index, prefs, provider, scope, range, limit)["daily"].clone(),
        ),
        "getBreakdown" => {
            let snap = build_snapshot(backend, index, prefs, provider, scope, range, limit);
            Ok(if kind == "project" {
                snap["projectBreakdown"].clone()
            } else {
                snap["modelBreakdown"].clone()
            })
        }
        "getRecentSessions" => Ok(build_snapshot(
            backend, index, prefs, provider, scope, range, limit,
        )["recentSessions"]
            .clone()),
        "getApiSpend" => Ok(today_api_spend(index, prefs, provider).unwrap_or(Value::Null)),
        _ => Err(format!("unknown usage action: {action}")),
    }
}

/// Today's estimated API spend from local transcripts (used by status bar when no OAuth windows exist).
pub fn today_api_spend(index: &Index, prefs: &Document, provider: Provider) -> Option<Value> {
    if !is_enabled(prefs, provider) {
        return None;
    }
    let today = today_local_day();
    let sessions = index.refresh_all(Some(provider.agents()), false);
    let mut tokens = 0u64;
    let mut cost = 0.0f64;
    let mut any_priced = false;
    let mut partly_unpriced = false;

    for s in &sessions {
        for d in &s.daily {
            if d.day != today {
                continue;
            }
            let row_tokens = match provider {
                Provider::Claude => d.input + d.output + d.cache_read + d.cache_write,
                _ => d.total,
            };
            tokens += row_tokens;
            match row_cost(provider, d) {
                Some(c) => {
                    any_priced = true;
                    cost += c;
                }
                None if d.model.is_some() => partly_unpriced = true,
                None => {}
            }
        }
    }
    if tokens == 0 {
        return None;
    }
    Some(json!({
        "day": today,
        "costUsd": if any_priced { json!(cost) } else { Value::Null },
        "partlyUnpriced": partly_unpriced,
        "tokens": tokens,
        "pricesKnown": !matches!(provider, Provider::Muse),
    }))
}

fn is_enabled(prefs: &Document, provider: Provider) -> bool {
    prefs.read()[provider.key()]["enabled"]
        .as_bool()
        .unwrap_or_else(|| provider.default_enabled())
}

fn scan_state_value(
    index: &Index,
    prefs: &Document,
    provider: Provider,
    already_scanned: bool,
) -> Value {
    let enabled = is_enabled(prefs, provider);
    let sessions = if enabled {
        index.refresh_all(Some(provider.agents()), false)
    } else {
        Vec::new()
    };
    let _ = already_scanned;
    let has_data = sessions.iter().any(|s| !s.daily.is_empty());
    let (started, completed) = {
        let p = prefs.read();
        let entry = &p[provider.key()];
        let s = entry["lastScanStartedAt"]
            .as_i64()
            .or_else(|| index.last_scan_ms());
        let c = entry["lastScanCompletedAt"]
            .as_i64()
            .or_else(|| index.last_scan_ms());
        (s, c)
    };
    let mut out = json!({
        "enabled": enabled,
        "isScanning": false,
        "lastScanStartedAt": started,
        "lastScanCompletedAt": completed,
        "lastScanError": Value::Null,
    });
    out[provider.presence_field()] = json!(has_data);
    out
}

struct WorkspaceRef {
    path: String,
    project_key: String,
    project_label: String,
}

fn workspace_table(backend: &Backend) -> Vec<WorkspaceRef> {
    let mut labels: HashMap<String, String> = HashMap::new();
    let mut out = Vec::new();
    for repo in backend.projects.repos() {
        let id = repo["id"].as_str().unwrap_or_default().to_owned();
        let name = repo["displayName"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| path_label(repo["path"].as_str().unwrap_or_default()));
        if !id.is_empty() {
            labels.insert(id.clone(), name.clone());
        }
        if let Some(p) = repo["path"].as_str().filter(|s| !s.is_empty()) {
            out.push(WorkspaceRef {
                path: norm_path(p),
                project_key: format!("repo:{id}"),
                project_label: name,
            });
        }
    }
    for wt in backend.projects.all_workspaces() {
        let Some(p) = wt["path"].as_str().filter(|s| !s.is_empty()) else {
            continue;
        };
        let repo_id = wt["repoId"].as_str().unwrap_or_default();
        let label = labels
            .get(repo_id)
            .cloned()
            .unwrap_or_else(|| path_label(p));
        let norm = norm_path(p);
        if !out.iter().any(|w| w.path == norm) {
            out.push(WorkspaceRef {
                path: norm,
                project_key: format!("repo:{repo_id}"),
                project_label: label,
            });
        }
    }
    // Longest prefix first so nested checkouts match the most specific worktree.
    out.sort_by_key(|a| std::cmp::Reverse(a.path.len()));
    out
}

fn attribute_cwd(cwd: Option<&str>, table: &[WorkspaceRef]) -> (bool, String, String) {
    let Some(cwd) = cwd.filter(|s| !s.trim().is_empty()) else {
        return (false, "unknown".into(), "Unknown project".into());
    };
    let n = norm_path(cwd);
    for w in table {
        if matches_scope(&n, std::slice::from_ref(&w.path)) {
            return (true, w.project_key.clone(), w.project_label.clone());
        }
    }
    (false, n.clone(), path_label(&n))
}

fn path_label(path: &str) -> String {
    Path::new(path)
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("Unknown project")
        .to_owned()
}

fn row_cost(provider: Provider, d: &DailyUsage) -> Option<f64> {
    if matches!(provider, Provider::Muse) {
        return None;
    }
    if matches!(provider, Provider::OpenCode) {
        if let Some(cost) = d.cost_usd.filter(|c| c.is_finite() && *c > 0.0) {
            return Some(cost);
        }
    }
    let model = d.model.as_deref()?;
    if normalize_claude_model(model).is_some() {
        let tokens = match provider {
            Provider::Claude => ClaudeTokens {
                input: d.input,
                output: d.output,
                cache_read: d.cache_read,
                cache_write: d.cache_write,
                cache_write_1h: d.cache_write_1h,
                long_input: d.long_input,
                long_output: d.long_output,
                long_cache_read: d.long_cache_read,
                long_cache_write: d.long_cache_write,
                long_cache_write_1h: d.long_cache_write_1h,
            },
            Provider::Codex => ClaudeTokens {
                input: d.input.saturating_sub(d.cache_read),
                output: d.output,
                cache_read: d.cache_read,
                cache_write: d.cache_write,
                ..Default::default()
            },
            Provider::Antigravity => ClaudeTokens {
                input: d.input,
                output: d.output,
                cache_read: d.cache_read,
                cache_write: d.cache_write,
                ..Default::default()
            },
            Provider::OpenCode => ClaudeTokens {
                input: d.input,
                output: d.output + d.reasoning_output,
                cache_read: d.cache_read,
                cache_write: d.cache_write,
                ..Default::default()
            },
            Provider::Muse => unreachable!(),
        };
        return claude_cost_usd(Some(model), tokens);
    }
    if normalize_codex_model(model).is_some() {
        let tokens = match provider {
            Provider::Codex => CodexTokens {
                input: d.input,
                cached_input: d.cache_read,
                output: d.output,
                long_input: d.long_input,
                long_cached_input: d.long_cache_read,
                long_output: d.long_output,
            },
            Provider::Claude => CodexTokens {
                input: d.input + d.cache_read + d.cache_write,
                cached_input: d.cache_read,
                output: d.output,
                long_input: d.long_input + d.long_cache_read + d.long_cache_write,
                long_cached_input: d.long_cache_read,
                long_output: d.long_output,
            },
            Provider::Antigravity => CodexTokens {
                input: d.input + d.cache_read + d.cache_write,
                cached_input: d.cache_read,
                output: d.output,
                ..Default::default()
            },
            Provider::OpenCode => CodexTokens {
                input: d.input + d.cache_read + d.cache_write,
                cached_input: d.cache_read,
                output: d.output + d.reasoning_output,
                ..Default::default()
            },
            Provider::Muse => unreachable!(),
        };
        return codex_cost_usd(Some(model), tokens);
    }
    None
}

#[derive(Default)]
struct Bucket {
    label: String,
    sessions: HashSet<String>,
    turns: u64,
    input: u64,
    output: u64,
    cache_read: u64,
    cache_write: u64,
    cache_write_1h: u64,
    reasoning: u64,
    total: u64,
    long_input: u64,
    long_output: u64,
    long_cache_read: u64,
    long_cache_write: u64,
    long_cache_write_1h: u64,
    cost_sum: f64,
    any_cost: bool,
    inferred_pricing: bool,
}

impl Bucket {
    fn add(&mut self, sid: &str, d: &DailyUsage, provider: Provider, count_session: bool) {
        if count_session {
            self.sessions.insert(sid.to_owned());
        }
        self.turns += d.turns;
        self.input += d.input;
        self.output += d.output;
        self.cache_read += d.cache_read;
        self.cache_write += d.cache_write;
        self.cache_write_1h += d.cache_write_1h;
        self.reasoning += d.reasoning_output;
        self.total += match provider {
            Provider::Claude => d.input + d.output + d.cache_read + d.cache_write,
            _ => d.total,
        };
        self.long_input += d.long_input;
        self.long_output += d.long_output;
        self.long_cache_read += d.long_cache_read;
        self.long_cache_write += d.long_cache_write;
        self.long_cache_write_1h += d.long_cache_write_1h;
        if d.model.is_none() {
            self.inferred_pricing = true;
        }
        if let Some(c) = row_cost(provider, d) {
            self.cost_sum += c;
            self.any_cost = true;
        }
    }
}

fn build_snapshot(
    backend: &Backend,
    index: &Index,
    prefs: &Document,
    provider: Provider,
    scope: &str,
    range: &str,
    limit: usize,
) -> Value {
    let enabled = is_enabled(prefs, provider);
    let now = now_ms();
    let cutoff = cutoff_day(range, now);
    let all_sessions: Vec<CachedSession> = if enabled {
        index.refresh_all(Some(provider.agents()), false)
    } else {
        Vec::new()
    };
    let table = workspace_table(backend);

    let mut total_input = 0u64;
    let mut total_output = 0u64;
    let mut total_cache_read = 0u64;
    let mut total_cache_write = 0u64;
    let mut total_reasoning = 0u64;
    let mut total_all = 0u64;
    let mut total_turns = 0u64;
    let mut zero_cache_turns = 0u64;
    let mut total_cost = 0.0f64;
    let mut any_priced = false;
    let mut has_unpriced = false;

    let mut daily_map: HashMap<String, Bucket> = HashMap::new();
    let mut model_map: HashMap<String, Bucket> = HashMap::new();
    let mut project_map: HashMap<String, Bucket> = HashMap::new();
    let mut matched_sessions: Vec<(i64, Value)> = Vec::new();
    let mut session_count = 0usize;

    for s in &all_sessions {
        if s.daily.is_empty() {
            continue;
        }
        let is_user_session = !s.non_user_origin;
        let (in_gugugaga, project_key, project_label) = attribute_cwd(s.cwd.as_deref(), &table);
        if scope == "gugugaga" && !in_gugugaga {
            continue;
        }
        let mut s_turns = 0u64;
        let mut s_input = 0u64;
        let mut s_output = 0u64;
        let mut s_cr = 0u64;
        let mut s_cw = 0u64;
        let mut s_reas = 0u64;
        let mut s_tot = 0u64;
        let mut s_inferred = false;

        for d in &s.daily {
            if let Some(cut) = &cutoff {
                if d.day.as_str() < cut.as_str() {
                    continue;
                }
            }
            let row_tot = match provider {
                Provider::Claude => d.input + d.output + d.cache_read + d.cache_write,
                _ => d.total,
            };
            s_turns += d.turns;
            s_input += d.input;
            s_output += d.output;
            s_cr += d.cache_read;
            s_cw += d.cache_write;
            s_reas += d.reasoning_output;
            s_tot += row_tot;
            if d.model.is_none() {
                s_inferred = true;
            }

            total_turns += d.turns;
            zero_cache_turns += d.zero_cache_read_turns;
            total_input += d.input;
            total_output += d.output;
            total_cache_read += d.cache_read;
            total_cache_write += d.cache_write;
            total_reasoning += d.reasoning_output;
            total_all += row_tot;

            match row_cost(provider, d) {
                Some(c) => {
                    any_priced = true;
                    total_cost += c;
                }
                None if d.model.is_some() => has_unpriced = true,
                None => {}
            }

            daily_map.entry(d.day.clone()).or_default().add(
                &s.session_id,
                d,
                provider,
                is_user_session,
            );
            let mkey = d.model.clone().unwrap_or_else(|| "unknown".into());
            let mlabel = d.model.clone().unwrap_or_else(|| "Unknown model".into());
            let mb = model_map.entry(mkey).or_insert_with(|| Bucket {
                label: mlabel,
                ..Default::default()
            });
            mb.add(&s.session_id, d, provider, is_user_session);
            let pb = project_map
                .entry(project_key.clone())
                .or_insert_with(|| Bucket {
                    label: project_label.clone(),
                    ..Default::default()
                });
            pb.add(&s.session_id, d, provider, is_user_session);
        }

        let last_ms = s.updated_at_ms.unwrap_or(s.mtime_ms);
        let last_day = local_day_string(last_ms);
        let in_range = cutoff.as_deref().is_none_or(|cut| last_day.as_str() >= cut);
        if is_user_session && (s_turns > 0 || (in_range && !s.daily.is_empty())) {
            session_count += 1;
            let first_ms = s.created_at_ms.unwrap_or(last_ms);
            let duration_mins = ((last_ms - first_ms).max(0) as f64 / 60_000.0).round() as u64;
            let mut row = match provider {
                Provider::Claude => json!({
                    "sessionId": s.session_id,
                    "lastActiveAt": format_iso_ms(last_ms),
                    "durationMinutes": duration_mins,
                    "projectLabel": project_label,
                    "branch": s.branch,
                    "model": s.model,
                    "turns": s_turns,
                    "inputTokens": s_input,
                    "outputTokens": s_output,
                    "cacheReadTokens": s_cr,
                    "cacheWriteTokens": s_cw,
                }),
                Provider::Codex => json!({
                    "sessionId": s.session_id,
                    "lastActiveAt": format_iso_ms(last_ms),
                    "durationMinutes": duration_mins,
                    "projectLabel": project_label,
                    "model": s.model,
                    "events": s_turns,
                    "inputTokens": s_input,
                    "cachedInputTokens": s_cr,
                    "outputTokens": s_output,
                    "reasoningOutputTokens": s_reas,
                    "totalTokens": s_tot,
                    "hasInferredPricing": s_inferred,
                }),
                Provider::Antigravity | Provider::OpenCode | Provider::Muse => json!({
                    "sessionId": s.session_id,
                    "lastActiveAt": format_iso_ms(last_ms),
                    "durationMinutes": duration_mins,
                    "projectLabel": project_label,
                    "model": s.model,
                    "events": s_turns,
                    "inputTokens": s_input,
                    "cachedInputTokens": s_cr,
                    "cacheWriteTokens": s_cw,
                    "outputTokens": s_output,
                    "reasoningOutputTokens": s_reas,
                    "totalTokens": s_tot,
                }),
            };
            row["lastActiveMs"] = json!(last_ms);
            matched_sessions.push((last_ms, row));
        }
    }

    matched_sessions.sort_by_key(|a| std::cmp::Reverse(a.0));
    let recent_sessions: Vec<Value> = matched_sessions
        .into_iter()
        .take(limit)
        .map(|(_, v)| v)
        .collect();

    let mut daily_entries: Vec<(String, Bucket)> = daily_map.into_iter().collect();
    daily_entries.sort_by_key(|a| a.0.clone());
    let daily: Vec<Value> = daily_entries
        .into_iter()
        .map(|(day, b)| match provider {
            Provider::Claude => json!({
                "day": day,
                "inputTokens": b.input,
                "outputTokens": b.output,
                "cacheReadTokens": b.cache_read,
                "cacheWriteTokens": b.cache_write,
            }),
            Provider::OpenCode => json!({
                "day": day,
                "inputTokens": b.input,
                "cachedInputTokens": b.cache_read,
                "cacheWriteTokens": b.cache_write,
                "outputTokens": b.output,
                "reasoningOutputTokens": b.reasoning,
                "totalTokens": b.total,
            }),
            _ => json!({
                "day": day,
                "inputTokens": b.input,
                "cachedInputTokens": b.cache_read,
                "outputTokens": b.output,
                "reasoningOutputTokens": b.reasoning,
                "totalTokens": b.total,
            }),
        })
        .collect();

    let format_breakdown = |map: HashMap<String, Bucket>, is_model: bool| -> Vec<Value> {
        let mut entries: Vec<(String, Bucket)> = map.into_iter().collect();
        entries.sort_by_key(|a| std::cmp::Reverse(a.1.total));
        entries
            .into_iter()
            .map(|(key, b)| {
                let cost = if is_model && b.any_cost {
                    json!(b.cost_sum)
                } else {
                    Value::Null
                };
                match provider {
                    Provider::Claude => json!({
                        "key": key,
                        "label": b.label,
                        "sessions": b.sessions.len(),
                        "turns": b.turns,
                        "inputTokens": b.input,
                        "outputTokens": b.output,
                        "cacheReadTokens": b.cache_read,
                        "cacheWriteTokens": b.cache_write,
                        "estimatedCostUsd": cost,
                    }),
                    Provider::Codex => json!({
                        "key": key,
                        "label": b.label,
                        "sessions": b.sessions.len(),
                        "events": b.turns,
                        "inputTokens": b.input,
                        "cachedInputTokens": b.cache_read,
                        "outputTokens": b.output,
                        "reasoningOutputTokens": b.reasoning,
                        "totalTokens": b.total,
                        "estimatedCostUsd": cost,
                        "hasInferredPricing": b.inferred_pricing,
                    }),
                    Provider::Antigravity => json!({
                        "key": key,
                        "label": b.label,
                        "sessions": b.sessions.len(),
                        "events": b.turns,
                        "inputTokens": b.input,
                        "cachedInputTokens": b.cache_read,
                        "outputTokens": b.output,
                        "reasoningOutputTokens": b.reasoning,
                        "totalTokens": b.total,
                        "estimatedCostUsd": cost,
                    }),
                    Provider::OpenCode => json!({
                        "key": key,
                        "label": b.label,
                        "sessions": b.sessions.len(),
                        "events": b.turns,
                        "inputTokens": b.input,
                        "cachedInputTokens": b.cache_read,
                        "cacheWriteTokens": b.cache_write,
                        "outputTokens": b.output,
                        "reasoningOutputTokens": b.reasoning,
                        "totalTokens": b.total,
                        "estimatedCostUsd": cost,
                    }),
                    Provider::Muse => json!({
                        "key": key,
                        "label": b.label,
                        "sessions": b.sessions.len(),
                        "events": b.turns,
                        "inputTokens": b.input,
                        "cachedInputTokens": b.cache_read,
                        "outputTokens": b.output,
                        "reasoningOutputTokens": b.reasoning,
                        "totalTokens": b.total,
                    }),
                }
            })
            .collect()
    };

    let top_model = model_map
        .values()
        .max_by_key(|b| b.total)
        .map(|b| b.label.clone());
    let top_project = project_map
        .values()
        .max_by_key(|b| b.total)
        .map(|b| b.label.clone());
    let model_breakdown = format_breakdown(model_map, true);
    let project_breakdown = format_breakdown(project_map, false);
    let has_any = session_count > 0 || !daily.is_empty();

    let cost_val = if any_priced {
        json!(total_cost)
    } else {
        Value::Null
    };
    let summary = match provider {
        Provider::Claude => {
            let reuse = if total_input + total_cache_read > 0 {
                json!(total_cache_read as f64 / (total_input + total_cache_read) as f64)
            } else {
                Value::Null
            };
            json!({
                "scope": scope,
                "range": range,
                "rangeStartDay": cutoff,
                "sessions": session_count,
                "turns": total_turns,
                "zeroCacheReadTurns": zero_cache_turns,
                "inputTokens": total_input,
                "outputTokens": total_output,
                "cacheReadTokens": total_cache_read,
                "cacheWriteTokens": total_cache_write,
                "cacheReuseRate": reuse,
                "estimatedCostUsd": cost_val,
                "hasUnpricedModels": has_unpriced,
                "topModel": top_model,
                "topProject": top_project,
                "hasAnyClaudeData": has_any,
            })
        }
        Provider::Codex => json!({
            "scope": scope,
            "range": range,
            "rangeStartDay": cutoff,
            "sessions": session_count,
            "events": total_turns,
            "inputTokens": total_input,
            "cachedInputTokens": total_cache_read,
            "outputTokens": total_output,
            "reasoningOutputTokens": total_reasoning,
            "totalTokens": total_all,
            "estimatedCostUsd": cost_val,
            "hasUnpricedModels": has_unpriced,
            "topModel": top_model,
            "topProject": top_project,
            "hasAnyCodexData": has_any,
        }),
        Provider::Antigravity => json!({
            "scope": scope,
            "range": range,
            "rangeStartDay": cutoff,
            "sessions": session_count,
            "events": total_turns,
            "inputTokens": total_input,
            "cachedInputTokens": total_cache_read,
            "outputTokens": total_output,
            "reasoningOutputTokens": total_reasoning,
            "totalTokens": total_all,
            "estimatedCostUsd": cost_val,
            "hasUnpricedModels": has_unpriced,
            "topModel": top_model,
            "topProject": top_project,
            "hasAnyAntigravityData": has_any,
        }),
        Provider::OpenCode => json!({
            "scope": scope,
            "range": range,
            "rangeStartDay": cutoff,
            "sessions": session_count,
            "events": total_turns,
            "inputTokens": total_input,
            "cachedInputTokens": total_cache_read,
            "cacheWriteTokens": total_cache_write,
            "outputTokens": total_output,
            "reasoningOutputTokens": total_reasoning,
            "totalTokens": total_all,
            "estimatedCostUsd": cost_val,
            "hasUnpricedModels": has_unpriced,
            "topModel": top_model,
            "topProject": top_project,
            "hasAnyOpenCodeData": has_any,
        }),
        Provider::Muse => json!({
            "scope": scope,
            "range": range,
            "rangeStartDay": cutoff,
            "sessions": session_count,
            "events": total_turns,
            "inputTokens": total_input,
            "cachedInputTokens": total_cache_read,
            "outputTokens": total_output,
            "reasoningOutputTokens": total_reasoning,
            "totalTokens": total_all,
            "topModel": top_model,
            "topProject": top_project,
            "hasAnyMuseData": has_any,
        }),
    };

    let any_data_ever = all_sessions.iter().any(|s| !s.daily.is_empty());
    let completed = now_ms();
    let k = provider.key();
    prefs.change(|doc| {
        if !doc[k].is_object() {
            doc[k] = json!({});
        }
        if doc[k]["lastScanStartedAt"].is_null() {
            doc[k]["lastScanStartedAt"] = json!(completed);
        }
        doc[k]["lastScanCompletedAt"] = json!(completed);
    });
    let mut scan_state = json!({
        "enabled": enabled,
        "isScanning": false,
        "lastScanStartedAt": completed,
        "lastScanCompletedAt": completed,
        "lastScanError": Value::Null,
    });
    scan_state[provider.presence_field()] = json!(any_data_ever);

    json!({
        "scanState": scan_state,
        "summary": summary,
        "daily": daily,
        "modelBreakdown": model_breakdown,
        "projectBreakdown": project_breakdown,
        "recentSessions": recent_sessions,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, File};
    use std::io::Write;

    #[test]
    fn computes_today_api_spend_from_claude_transcripts() {
        let root = std::env::temp_dir().join(format!("ts-hist-usage-{}", crate::backend::new_id()));
        let home = root.join("home");
        let state = root.join("state");
        let bucket = home.join(".claude/projects/-tmp-app");
        fs::create_dir_all(&bucket).unwrap();
        let file = bucket.join("33333333-3333-3333-3333-333333333333.jsonl");
        let now_iso = format_iso_ms(now_ms());
        let mut f = File::create(&file).unwrap();
        writeln!(
            f,
            "{}",
            json!({"type":"assistant","cwd":"/tmp/app","timestamp":now_iso,"sessionId":"s1","requestId":"r1","message":{"id":"m1","model":"claude-opus-5-6","content":[{"type":"text","text":"ok"}],"usage":{"input_tokens":500_000,"output_tokens":50_000,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}}})
        )
        .unwrap();
        drop(f);

        let idx = Index::open(&state, &home);
        let prefs = Document::open(&state, "usage-prefs", default_prefs);
        let spend = today_api_spend(&idx, &prefs, Provider::Claude).unwrap();
        assert_eq!(spend["tokens"], 550_000);
        // 0.5M * $4 + 0.05M * $20 = $2 + $1 = $3
        let cost = spend["costUsd"].as_f64().unwrap();
        assert!((cost - 3.0).abs() < 1e-6, "got {cost}");
        fs::remove_dir_all(&root).unwrap();
    }
}
