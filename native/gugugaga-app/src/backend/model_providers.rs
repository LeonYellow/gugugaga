//! Custom model providers hub ("模型" settings page) and per-agent provider bindings.
//!
//! Stores provider metadata and bindings in `state/model-providers.json`, and keeps API keys
//! strictly inside `secrets.json` (`0o600`, never touching the system keychain).

use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::document::write_whole;
use super::web::Request;
use super::{finish, new_id, now, programs, Answer, Backend, Call, Document, Reply};
use crate::host::lock;

const PROBE_TIMEOUT_SECS: u32 = 20;
const MAX_RESPONSE_BYTES: u64 = 16 << 20;
const SECRETS_KEY: &str = "modelProviderKeys";
/// Non-`GUGUGAGA_*` env var name so `terminals.rs` never strips it when launching Codex in a PTY.
pub const CODEX_ENV_KEY: &str = "CODEX_BOUND_API_KEY";

static BUNDLED_CODEX_MODELS: OnceLock<Mutex<Option<Vec<Value>>>> = OnceLock::new();

/// Agents shown as binding chips on each provider card (matching the 1:1 reference UI).
pub const BINDABLE_AGENTS: [&str; 8] = [
    "claude",
    "codex",
    "opencode",
    "kimi",
    "dsh",
    "pi",
    "qwen-code",
    "zcode",
];

#[derive(Clone, Debug)]
pub struct BoundProvider {
    pub id: String,
    pub name: String,
    pub protocol: String,
    pub base_url: String,
    pub api_key: String,
    pub pinned_models: Vec<String>,
    pub available_models: Vec<Value>,
}

pub struct ModelProviders {
    doc: Document,
    state: PathBuf,
}

impl ModelProviders {
    pub fn open(state: &Path) -> Self {
        Self {
            doc: Document::open(state, "model-providers", || {
                json!({
                    "providers": [],
                    "bindings": {},
                })
            }),
            state: state.to_owned(),
        }
    }

    pub fn flush(&self) {
        self.doc.flush();
    }

    fn build_bound(&self, backend: &Backend, raw: &Value) -> Option<BoundProvider> {
        let provider_id = raw["id"].as_str().filter(|s| !s.is_empty())?;
        let keys = backend.secrets.get(SECRETS_KEY);
        let api_key = keys[provider_id].as_str().unwrap_or_default().to_owned();
        Some(BoundProvider {
            id: provider_id.to_owned(),
            name: raw["name"].as_str().unwrap_or_default().to_owned(),
            protocol: normalize_protocol(raw["protocol"].as_str().unwrap_or("openai")).to_owned(),
            base_url: raw["baseUrl"]
                .as_str()
                .unwrap_or_default()
                .trim_end_matches('/')
                .to_owned(),
            api_key,
            pinned_models: string_list(&raw["pinnedModels"]),
            available_models: raw["availableModels"]
                .as_array()
                .cloned()
                .unwrap_or_default(),
        })
    }

    /// Returns the provider currently bound to `agent`, if any (along with its API key from secrets).
    pub fn bound_for(&self, backend: &Backend, agent: &str) -> Option<BoundProvider> {
        let doc = self.doc.read();
        let provider_id = doc["bindings"][agent].as_str().filter(|s| !s.is_empty())?;
        let raw = doc["providers"]
            .as_array()?
            .iter()
            .find(|p| p["id"].as_str() == Some(provider_id))?;
        self.build_bound(backend, raw)
    }

    /// Resolves the active custom provider for `agent`, preferring an explicit agent binding and
    /// falling back to a compatible configured provider when the user explicitly selected one of
    /// its custom models (so selecting a custom model never leaks to official endpoints with 401).
    pub fn resolve_for(
        &self,
        backend: &Backend,
        agent: &str,
        selected_model: Option<&str>,
    ) -> Option<BoundProvider> {
        if let Some(bound) = self.bound_for(backend, agent) {
            return Some(bound);
        }
        let wanted = selected_model.map(str::trim).filter(|s| !s.is_empty())?;
        let doc = self.doc.read();
        let providers = doc["providers"].as_array()?;
        let found = providers.iter().find(|p| {
            let base = p["baseUrl"].as_str().unwrap_or_default().trim();
            if base.is_empty() {
                return false;
            }
            let proto = normalize_protocol(p["protocol"].as_str().unwrap_or("openai"));
            if !protocol_matches_agent(proto, agent) {
                return false;
            }
            provider_owns_model(p, wanted)
        })?;
        self.build_bound(backend, found)
    }

    /// Environment variables to inject for a specific resolved [`BoundProvider`].
    pub fn env_for_bound(bound: &BoundProvider, agent: &str) -> Vec<(String, String)> {
        if bound.base_url.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        match agent {
            "claude" => {
                out.push((
                    "ANTHROPIC_BASE_URL".into(),
                    anthropic_base_url(&bound.base_url),
                ));
                if !bound.api_key.is_empty() {
                    out.push(("ANTHROPIC_AUTH_TOKEN".into(), bound.api_key.clone()));
                    out.push(("ANTHROPIC_API_KEY".into(), bound.api_key.clone()));
                }
            }
            "codex" => {
                if !bound.api_key.is_empty() {
                    out.push((CODEX_ENV_KEY.into(), bound.api_key.clone()));
                }
            }
            _ => {
                if bound.protocol == "anthropic" {
                    out.push((
                        "ANTHROPIC_BASE_URL".into(),
                        anthropic_base_url(&bound.base_url),
                    ));
                    if !bound.api_key.is_empty() {
                        out.push(("ANTHROPIC_API_KEY".into(), bound.api_key.clone()));
                        out.push(("ANTHROPIC_AUTH_TOKEN".into(), bound.api_key.clone()));
                    }
                } else {
                    out.push(("OPENAI_BASE_URL".into(), bound.base_url.clone()));
                    if !bound.api_key.is_empty() {
                        out.push(("OPENAI_API_KEY".into(), bound.api_key.clone()));
                    }
                }
            }
        }
        out
    }

    /// Environment variables to inject when starting `agent`, optionally matching `selected_model`.
    pub fn env_for_agent_model(
        &self,
        backend: &Backend,
        agent: &str,
        selected_model: Option<&str>,
    ) -> Vec<(String, String)> {
        let Some(bound) = self.resolve_for(backend, agent, selected_model) else {
            return Vec::new();
        };
        Self::env_for_bound(&bound, agent)
    }

    /// Structured JSON-RPC `config` object passed inside Codex `thread/start` and `thread/resume`.
    ///
    /// Delivering provider routing and bearer auth directly over the private JSON-RPC stdin pipe
    /// avoids Windows `.cmd` argument-quoting corruption and overrides stale `~/.codex/config.toml`
    /// settings without mutating user files.
    pub fn codex_thread_config_for_bound(&self, bound: &BoundProvider) -> Option<Value> {
        if bound.base_url.is_empty() {
            return None;
        }
        let display_name = if bound.name.trim().is_empty() {
            "gugugaga_bound"
        } else {
            bound.name.trim()
        };
        let mut provider = json!({
            "name": display_name,
            "base_url": bound.base_url,
            "wire_api": "responses",
            "requires_openai_auth": false,
        });
        if !bound.api_key.is_empty() {
            provider["experimental_bearer_token"] = json!(bound.api_key);
        }
        Some(json!({
            "model_provider": "gugugaga_bound",
            "model_providers": {
                "gugugaga_bound": provider,
            },
        }))
    }

    /// Extra unquoted `-c ...` CLI arguments for Codex CLI / terminal launches against `bound`.
    /// Uses plain TOML-safe values (no embedded double quotes) so Windows `cmd.exe` / `.cmd` shims
    /// never mangle arguments, and only passes `model_catalog_json` when cloned from a valid Codex
    /// bundled model template.
    pub fn codex_args_for_bound(&self, backend: &Backend, bound: &BoundProvider) -> Vec<String> {
        if bound.base_url.is_empty() {
            return Vec::new();
        }
        let safe_name = toml_plain_name(&bound.name);
        let mut args = vec![
            "-c".into(),
            "model_provider=gugugaga_bound".into(),
            "-c".into(),
            format!("model_providers.gugugaga_bound.name={safe_name}"),
            "-c".into(),
            format!("model_providers.gugugaga_bound.base_url={}", bound.base_url),
            "-c".into(),
            "model_providers.gugugaga_bound.wire_api=responses".into(),
            "-c".into(),
            "model_providers.gugugaga_bound.requires_openai_auth=false".into(),
        ];
        if !bound.api_key.is_empty() {
            args.push("-c".into());
            args.push(format!(
                "model_providers.gugugaga_bound.env_key={CODEX_ENV_KEY}"
            ));
        }
        if let Some(catalog_path) = self.write_codex_catalog(backend, bound) {
            let clean_path = catalog_path.to_string_lossy().replace('\\', "/");
            args.push("-c".into());
            args.push(format!("model_catalog_json={clean_path}"));
        }
        args
    }

    /// Extra `-c ...` CLI arguments for Codex when bound to a custom provider (used for terminals
    /// and model probing).
    pub fn codex_args_for(&self, backend: &Backend) -> Vec<String> {
        let Some(bound) = self.bound_for(backend, "codex") else {
            return Vec::new();
        };
        self.codex_args_for_bound(backend, &bound)
    }

    /// Returns formatted `AgentSessionModelOption` entries when `agent` is bound to a custom
    /// provider with pinned or scanned models, putting pinned models first.
    pub fn catalog_models_for(&self, backend: &Backend, agent: &str) -> Option<Vec<Value>> {
        let bound = self.bound_for(backend, agent)?;
        let mut seen: HashSet<String> = HashSet::new();
        let mut rows: Vec<Value> = Vec::new();

        let label_for = |id: &str| -> String {
            bound
                .available_models
                .iter()
                .find(|m| m["id"].as_str() == Some(id))
                .and_then(|m| m["label"].as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(id)
                .to_owned()
        };

        let make_row = |id: &str, label: &str, is_default: bool| {
            let mut efforts = Vec::new();
            if matches!(agent, "codex" | "claude") {
                for (val, lbl) in [("low", "Low"), ("medium", "Medium"), ("high", "High")] {
                    efforts.push(json!({ "value": val, "label": lbl }));
                }
            }
            json!({
                "id": id,
                "label": label,
                "description": bound.name,
                "isDefault": is_default,
                "efforts": efforts,
            })
        };

        for id in &bound.pinned_models {
            if seen.insert(id.clone()) {
                let lbl = label_for(id);
                rows.push(make_row(id, &lbl, rows.is_empty()));
            }
        }
        for m in &bound.available_models {
            if let Some(id) = m["id"].as_str().filter(|s| !s.is_empty()) {
                if seen.insert(id.to_owned()) {
                    let lbl = m["label"].as_str().filter(|s| !s.is_empty()).unwrap_or(id);
                    rows.push(make_row(id, lbl, rows.is_empty()));
                }
            }
        }
        (!rows.is_empty()).then_some(rows)
    }

    fn write_codex_catalog(&self, backend: &Backend, bound: &BoundProvider) -> Option<PathBuf> {
        // Codex strictly validates every field of `ModelInfo` (such as `supported_in_api`,
        // `input_modalities`, `truncation_policy`, etc.). Clone real entries from the installed
        // Codex binary's bundled catalog; if unavailable, omit `model_catalog_json` cleanly rather
        // than writing an incomplete file that would abort Codex on startup.
        let bundled = load_bundled_codex_models(backend)?;
        let models = build_codex_catalog_entries(bound, &bundled);
        if models.is_empty() {
            return None;
        }
        let path = self.state.join("codex-bound-models.json");
        let bytes = serde_json::to_vec(&json!({ "models": models })).ok()?;
        write_whole(&path, &bytes).ok()?;
        Some(path)
    }

    pub fn snapshot(&self, backend: &Backend) -> Value {
        let doc = self.doc.read();
        let keys = backend.secrets.get(SECRETS_KEY);
        let providers: Vec<Value> = doc["providers"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|p| {
                let mut item = p.clone();
                let id = p["id"].as_str().unwrap_or_default();
                let raw_key = keys[id].as_str().unwrap_or_default();
                item["hasKey"] = json!(!raw_key.is_empty());
                item["keyMask"] = json!(mask_key(raw_key));
                item
            })
            .collect();
        json!({
            "providers": providers,
            "bindings": doc["bindings"],
        })
    }

    fn save(&self, backend: &Backend, args: &Value) -> Answer {
        let name = args["name"].as_str().unwrap_or_default().trim();
        if name.is_empty() {
            return Err("Provider name is required".into());
        }
        let base_url = normalize_base_url(args["baseUrl"].as_str().unwrap_or_default())?;
        let protocol = normalize_protocol(args["protocol"].as_str().unwrap_or("openai"));
        let existing_id = args["id"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let id = existing_id
            .clone()
            .unwrap_or_else(|| format!("mp-{}", new_id()));
        if let Some(existing_id) = existing_id.as_deref() {
            let exists = self.doc.read()["providers"]
                .as_array()
                .is_some_and(|list| list.iter().any(|p| p["id"].as_str() == Some(existing_id)));
            if !exists {
                return Err("Provider not found".into());
            }
        }
        let pinned = string_list(&args["pinnedModels"]);

        // Persist API key in `secrets.json` when supplied (empty on edit preserves old key).
        if let Some(raw_key) = args["apiKey"].as_str() {
            let trimmed = raw_key.trim();
            if !trimmed.is_empty() || existing_id.is_none() {
                let mut map = backend
                    .secrets
                    .get(SECRETS_KEY)
                    .as_object()
                    .cloned()
                    .unwrap_or_default();
                if trimmed.is_empty() {
                    map.shift_remove(&id);
                } else {
                    map.insert(id.clone(), json!(trimmed));
                }
                backend.secrets.set(SECRETS_KEY, Value::Object(map))?;
            }
        }

        let affected_agents = self.doc.change(|doc| {
            if !doc["providers"].is_array() {
                doc["providers"] = json!([]);
            }
            if let Some(list) = doc["providers"].as_array_mut() {
                if let Some(found) = list.iter_mut().find(|p| p["id"].as_str() == Some(&id)) {
                    let url_changed = found["baseUrl"].as_str() != Some(base_url.as_str())
                        || found["protocol"].as_str() != Some(protocol);
                    found["name"] = json!(name);
                    found["protocol"] = json!(protocol);
                    found["baseUrl"] = json!(base_url);
                    if args.get("pinnedModels").is_some() {
                        found["pinnedModels"] = json!(pinned);
                    }
                    if url_changed {
                        found["verifyOk"] = Value::Null;
                        found["verifyError"] = Value::Null;
                    }
                } else {
                    list.push(json!({
                        "id": id,
                        "name": name,
                        "protocol": protocol,
                        "baseUrl": base_url,
                        "pinnedModels": pinned,
                        "availableModels": [],
                        "verifiedAt": null,
                        "verifyOk": null,
                        "verifyError": null,
                        "scannedAt": null,
                    }));
                }
            }
            agents_bound_to(doc, &id)
        });
        invalidate_agents(backend, &affected_agents, Some(&id));
        let snap = self.snapshot(backend);
        backend.emit_all("modelProviders:changed", &json!([snap]));
        Ok(json!({ "id": id, "snapshot": snap }))
    }

    fn delete(&self, backend: &Backend, id: &str) -> Answer {
        if id.trim().is_empty() {
            return Err("Provider id is required".into());
        }
        let exists = self.doc.read()["providers"]
            .as_array()
            .is_some_and(|list| list.iter().any(|p| p["id"].as_str() == Some(id)));
        if !exists {
            return Err("Provider not found".into());
        }
        let mut map = backend
            .secrets
            .get(SECRETS_KEY)
            .as_object()
            .cloned()
            .unwrap_or_default();
        if map.shift_remove(id).is_some() {
            let _ = backend.secrets.set(SECRETS_KEY, Value::Object(map));
        }
        let affected = self.doc.change(|doc| {
            let bound = agents_bound_to(doc, id);
            if let Some(list) = doc["providers"].as_array_mut() {
                list.retain(|p| p["id"].as_str() != Some(id));
            }
            if let Some(bindings) = doc["bindings"].as_object_mut() {
                bindings.retain(|_, v| v.as_str() != Some(id));
            }
            bound
        });
        invalidate_agents(backend, &affected, Some(id));
        let snap = self.snapshot(backend);
        backend.emit_all("modelProviders:changed", &json!([snap]));
        Ok(snap)
    }

    fn bind(&self, backend: &Backend, agent: &str, provider_id: Option<&str>) -> Answer {
        let agent = agent.trim();
        if agent.is_empty() {
            return Err("Agent id is required".into());
        }
        if !BINDABLE_AGENTS.contains(&agent) {
            return Err("Unsupported agent".into());
        }
        let target = provider_id.map(str::trim).filter(|s| !s.is_empty());
        if let Some(pid) = target {
            let exists = self.doc.read()["providers"]
                .as_array()
                .is_some_and(|list| list.iter().any(|p| p["id"].as_str() == Some(pid)));
            if !exists {
                return Err("Provider not found".into());
            }
        }
        self.doc.change(|doc| {
            if !doc["bindings"].is_object() {
                doc["bindings"] = json!({});
            }
            if let Some(bindings) = doc["bindings"].as_object_mut() {
                match target {
                    Some(pid) => {
                        bindings.insert(agent.to_owned(), json!(pid));
                    }
                    None => {
                        bindings.shift_remove(agent);
                    }
                }
            }
        });
        invalidate_agents(backend, &[agent.to_owned()], None);
        let snap = self.snapshot(backend);
        backend.emit_all("modelProviders:changed", &json!([snap]));
        Ok(snap)
    }

    fn toggle_pin(&self, backend: &Backend, provider_id: &str, model_id: &str) -> Answer {
        let model_id = model_id.trim();
        if model_id.is_empty() {
            return Err("Model id is required".into());
        }
        if !self.doc.read()["providers"]
            .as_array()
            .is_some_and(|list| list.iter().any(|p| p["id"].as_str() == Some(provider_id)))
        {
            return Err("Provider not found".into());
        }
        let affected = self.doc.change(|doc| {
            if let Some(p) = doc["providers"].as_array_mut().and_then(|list| {
                list.iter_mut()
                    .find(|p| p["id"].as_str() == Some(provider_id))
            }) {
                let mut pinned = string_list(&p["pinnedModels"]);
                if let Some(pos) = pinned.iter().position(|it| it == model_id) {
                    pinned.remove(pos);
                } else {
                    pinned.push(model_id.to_owned());
                }
                p["pinnedModels"] = json!(pinned);
            }
            agents_bound_to(doc, provider_id)
        });
        invalidate_agents(backend, &affected, Some(provider_id));
        let snap = self.snapshot(backend);
        backend.emit_all("modelProviders:changed", &json!([snap]));
        Ok(snap)
    }

    fn scan(&self, backend: &Backend, provider_id: &str) -> Answer {
        let (protocol, base_url, api_key) = self.credentials_for(backend, provider_id)?;
        let fetched = fetch_provider_models(&protocol, &base_url, &api_key);
        let stamp = now();
        let (result, affected) = match fetched {
            Ok((models, effective_base)) => {
                let count = models.len();
                let caps = probe_endpoint_capabilities(&protocol, &effective_base, &api_key);
                let affected = self.doc.change(|doc| {
                    if let Some(p) = doc["providers"].as_array_mut().and_then(|list| {
                        list.iter_mut()
                            .find(|p| p["id"].as_str() == Some(provider_id))
                    }) {
                        if protocol == "openai" && effective_base != base_url {
                            p["baseUrl"] = json!(effective_base);
                        }
                        p["availableModels"] = json!(models);
                        p["scannedAt"] = json!(stamp);
                        p["verifiedAt"] = json!(stamp);
                        p["verifyOk"] = json!(true);
                        p["verifyError"] = Value::Null;
                        p["capabilities"] = caps;
                        // Pre-pin up to 3 discovered models when the user hasn't pinned any yet.
                        if string_list(&p["pinnedModels"]).is_empty() {
                            let initial: Vec<String> = models
                                .iter()
                                .filter_map(|m| m["id"].as_str().map(ToOwned::to_owned))
                                .take(3)
                                .collect();
                            p["pinnedModels"] = json!(initial);
                        }
                    }
                    agents_bound_to(doc, provider_id)
                });
                (Ok(count), affected)
            }
            Err(err) => {
                self.doc.change(|doc| {
                    if let Some(p) = doc["providers"].as_array_mut().and_then(|list| {
                        list.iter_mut()
                            .find(|p| p["id"].as_str() == Some(provider_id))
                    }) {
                        p["verifiedAt"] = json!(stamp);
                        p["verifyOk"] = json!(false);
                        p["verifyError"] = json!(err);
                    }
                });
                (Err(err), Vec::new())
            }
        };
        invalidate_agents(backend, &affected, Some(provider_id));
        let snap = self.snapshot(backend);
        backend.emit_all("modelProviders:changed", &json!([snap]));
        match result {
            Ok(count) => Ok(json!({ "ok": true, "count": count, "snapshot": snap })),
            Err(err) => Ok(json!({ "ok": false, "error": err, "snapshot": snap })),
        }
    }

    fn verify(&self, backend: &Backend, provider_id: &str) -> Answer {
        let (protocol, base_url, api_key) = self.credentials_for(backend, provider_id)?;
        let checked = fetch_provider_models(&protocol, &base_url, &api_key);
        let stamp = now();
        let (ok, err_msg, affected) = match checked {
            Ok((models, effective_base)) => {
                let caps = probe_endpoint_capabilities(&protocol, &effective_base, &api_key);
                let affected = self.doc.change(|doc| {
                    let mut changed = false;
                    if let Some(p) = doc["providers"].as_array_mut().and_then(|list| {
                        list.iter_mut()
                            .find(|p| p["id"].as_str() == Some(provider_id))
                    }) {
                        if protocol == "openai" && effective_base != base_url {
                            p["baseUrl"] = json!(effective_base);
                            changed = true;
                        }
                        p["verifiedAt"] = json!(stamp);
                        p["verifyOk"] = json!(true);
                        p["verifyError"] = Value::Null;
                        p["capabilities"] = caps;
                        if p["availableModels"].as_array().is_none_or(Vec::is_empty)
                            && !models.is_empty()
                        {
                            p["availableModels"] = json!(models);
                            p["scannedAt"] = json!(stamp);
                            changed = true;
                        }
                    }
                    if changed {
                        agents_bound_to(doc, provider_id)
                    } else {
                        Vec::new()
                    }
                });
                (true, None, affected)
            }
            Err(err) => {
                self.doc.change(|doc| {
                    if let Some(p) = doc["providers"].as_array_mut().and_then(|list| {
                        list.iter_mut()
                            .find(|p| p["id"].as_str() == Some(provider_id))
                    }) {
                        p["verifiedAt"] = json!(stamp);
                        p["verifyOk"] = json!(false);
                        p["verifyError"] = json!(err);
                    }
                });
                (false, Some(err), Vec::new())
            }
        };
        if !affected.is_empty() {
            invalidate_agents(backend, &affected, Some(provider_id));
        }
        let snap = self.snapshot(backend);
        backend.emit_all("modelProviders:changed", &json!([snap]));
        Ok(json!({ "ok": ok, "error": err_msg, "snapshot": snap }))
    }

    /// Imports custom `[model_providers.*]` entries from `~/.codex/config.toml` if present and not
    /// already added, automatically binding Codex when it is not yet bound.
    fn import_from_codex(&self, backend: &Backend) -> Answer {
        let codex_home = std::env::var_os("CODEX_HOME")
            .filter(|v| !v.is_empty())
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| backend.home.join(".codex"));
        let cfg_path = codex_home.join("config.toml");
        let text = std::fs::read_to_string(&cfg_path)
            .map_err(|_| format!("Config not found: {}", cfg_path.display()))?;
        let (active_pid, parsed) = parse_codex_toml_providers_with_active(&text);
        if parsed.is_empty() {
            return Err("No custom model_providers found in ~/.codex/config.toml".into());
        }
        let mut added = 0usize;
        let mut active_saved_id: Option<String> = None;
        let mut first_saved_id: Option<String> = None;
        for (pid, name, base_url, token, default_model) in parsed {
            let existing_id = self.doc.read()["providers"].as_array().and_then(|list| {
                list.iter()
                    .find(|p| p["baseUrl"].as_str() == Some(base_url.as_str()))
                    .and_then(|p| p["id"].as_str())
                    .map(ToOwned::to_owned)
            });
            let saved_id = if let Some(eid) = existing_id {
                Some(eid)
            } else {
                let pinned: Vec<String> = default_model.into_iter().collect();
                match self.save(
                    backend,
                    &json!({
                        "name": name,
                        "protocol": "openai",
                        "baseUrl": base_url,
                        "apiKey": token,
                        "pinnedModels": pinned,
                    }),
                ) {
                    Ok(res) => {
                        added += 1;
                        res["id"].as_str().map(ToOwned::to_owned)
                    }
                    Err(_) => None,
                }
            };
            if let Some(sid) = saved_id {
                if first_saved_id.is_none() {
                    first_saved_id = Some(sid.clone());
                }
                if !active_pid.is_empty() && pid == active_pid {
                    active_saved_id = Some(sid);
                }
            }
        }
        if self.bound_for(backend, "codex").is_none() {
            if let Some(target_id) = active_saved_id.or(first_saved_id) {
                let _ = self.bind(backend, "codex", Some(&target_id));
            }
        }
        Ok(json!({ "added": added, "snapshot": self.snapshot(backend) }))
    }

    fn import_existing_configs(&self, backend: &Backend) -> Answer {
        let mut candidates = Vec::new();
        let files = [
            ".claude-code-router/config.json",
            ".config/cc-switch/config.json",
            ".cc-switch/config.json",
            ".config/magpie/providers.json",
        ];
        for relative in files {
            let path = backend.home.join(relative);
            if let Ok(text) = std::fs::read_to_string(&path) {
                if let Ok(value) = serde_json::from_str::<Value>(&text) {
                    collect_provider_candidates(&value, &mut candidates);
                }
            }
        }
        if let Ok(env) = std::env::var("OPENAI_BASE_URL") {
            if !env.trim().is_empty() {
                candidates.push((
                    "OpenAI 环境变量".into(),
                    env,
                    std::env::var("OPENAI_API_KEY").unwrap_or_default(),
                    "openai".into(),
                ));
            }
        }
        if let Ok(env) = std::env::var("ANTHROPIC_BASE_URL") {
            if !env.trim().is_empty() {
                candidates.push((
                    "Anthropic 环境变量".into(),
                    env,
                    std::env::var("ANTHROPIC_API_KEY")
                        .or_else(|_| std::env::var("ANTHROPIC_AUTH_TOKEN"))
                        .unwrap_or_default(),
                    "anthropic".into(),
                ));
            }
        }
        let mut added = 0usize;
        let mut seen = HashSet::new();
        for (name, url, key, protocol) in candidates {
            let Ok(url) = normalize_base_url(&url) else {
                continue;
            };
            if !seen.insert(url.clone())
                || self.doc.read()["providers"].as_array().is_some_and(|list| {
                    list.iter()
                        .any(|p| p["baseUrl"].as_str() == Some(url.as_str()))
                })
            {
                continue;
            }
            self.save(
                backend,
                &json!({
                    "name": name,
                    "protocol": protocol,
                    "baseUrl": url,
                    "apiKey": key,
                    "pinnedModels": []
                }),
            )?;
            added += 1;
        }
        Ok(json!({ "added": added, "snapshot": self.snapshot(backend) }))
    }

    fn export_package(&self, backend: &Backend) -> Answer {
        let snapshot = self.snapshot(backend);
        let package = json!({
            "version": 1,
            "providers": snapshot["providers"],
            "bindings": snapshot["bindings"],
            "keys": backend.secrets.get(SECRETS_KEY),
        });
        let path = self.state.join("model-provider-package.json");
        write_whole(&path, package.to_string().as_bytes()).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut mode = std::fs::metadata(&path)
                .map_err(|e| e.to_string())?
                .permissions();
            mode.set_mode(0o600);
            std::fs::set_permissions(&path, mode).map_err(|e| e.to_string())?;
        }
        Ok(json!({ "path": path, "snapshot": snapshot }))
    }

    fn import_package(&self, backend: &Backend, path: &str) -> Answer {
        let path = PathBuf::from(path.trim());
        let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
        let package: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
        let providers = package["providers"]
            .as_array()
            .ok_or_else(|| "Invalid model provider package".to_owned())?;
        let keys = package["keys"].as_object().cloned().unwrap_or_default();
        let mut added = 0usize;
        for provider in providers {
            let Some(url) = provider["baseUrl"].as_str() else {
                continue;
            };
            let mut args = json!({
                "id": provider["id"],
                "name": provider["name"],
                "protocol": provider["protocol"],
                "baseUrl": url,
                "pinnedModels": provider["pinnedModels"],
            });
            let id = provider["id"].as_str().unwrap_or_default();
            if let Some(key) = keys.get(id).and_then(Value::as_str) {
                args["apiKey"] = json!(key);
            }
            if self.save(backend, &args).is_ok() {
                added += 1;
            }
        }
        Ok(json!({ "added": added, "snapshot": self.snapshot(backend) }))
    }

    fn scan_local_models(&self) -> Answer {
        let targets = [
            ("Ollama", "http://127.0.0.1:11434/v1"),
            ("mlx-lm", "http://127.0.0.1:8080/v1"),
        ];
        let mut found = Vec::new();
        for (name, base_url) in targets {
            match fetch_provider_models("openai", base_url, "") {
                Ok((models, _)) => found.push(json!({
                    "name": name,
                    "baseUrl": base_url,
                    "available": true,
                    "models": models,
                })),
                Err(error) => found.push(json!({
                    "name": name,
                    "baseUrl": base_url,
                    "available": false,
                    "error": error,
                    "models": [],
                })),
            }
        }
        Ok(json!({ "local": found }))
    }

    fn credentials_for(
        &self,
        backend: &Backend,
        provider_id: &str,
    ) -> Result<(String, String, String), String> {
        let doc = self.doc.read();
        let p = doc["providers"]
            .as_array()
            .and_then(|list| list.iter().find(|p| p["id"].as_str() == Some(provider_id)))
            .ok_or_else(|| format!("Provider not found: {provider_id}"))?;
        let protocol = normalize_protocol(p["protocol"].as_str().unwrap_or("openai")).to_owned();
        let base_url = normalize_base_url(p["baseUrl"].as_str().unwrap_or_default())?;
        let api_key = backend.secrets.get(SECRETS_KEY)[provider_id]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        Ok((protocol, base_url, api_key))
    }
}

fn normalize_protocol(raw: &str) -> &'static str {
    if raw.eq_ignore_ascii_case("anthropic") {
        "anthropic"
    } else {
        "openai"
    }
}

fn normalize_base_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    let scheme_end = trimmed
        .find("://")
        .ok_or_else(|| "Base URL must start with http:// or https://".to_owned())?;
    let scheme = &trimmed[..scheme_end];
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return Err("Base URL must start with http:// or https://".into());
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("Base URL cannot contain spaces or control characters".into());
    }
    let normalized = trimmed.trim_end_matches('/');
    if normalized.len() <= scheme_end + 3 {
        return Err("Base URL must include a valid host".into());
    }
    let authority = normalized[scheme_end + 3..]
        .split('/')
        .next()
        .unwrap_or_default();
    if authority.is_empty() || authority.contains('@') || authority == "." || authority == ".." {
        return Err("Base URL must include a valid host".into());
    }
    Ok(normalized.to_owned())
}

fn string_list(val: &Value) -> Vec<String> {
    let mut seen = HashSet::new();
    val.as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .filter(|s| seen.insert((*s).to_owned()))
        .map(ToOwned::to_owned)
        .collect()
}

fn collect_provider_candidates(value: &Value, out: &mut Vec<(String, String, String, String)>) {
    let Some(object) = value.as_object() else {
        if let Some(items) = value.as_array() {
            for item in items {
                collect_provider_candidates(item, out);
            }
        }
        return;
    };
    let base = ["baseUrl", "base_url", "apiBaseUrl", "api_base_url", "url"]
        .iter()
        .find_map(|key| object.get(*key).and_then(Value::as_str))
        .unwrap_or_default();
    if base.starts_with("http://") || base.starts_with("https://") {
        let name = ["name", "label", "provider"]
            .iter()
            .find_map(|key| object.get(*key).and_then(Value::as_str))
            .unwrap_or("Imported Provider")
            .to_owned();
        let key = ["apiKey", "api_key", "key", "token", "apiToken"]
            .iter()
            .find_map(|name| object.get(*name).and_then(Value::as_str))
            .unwrap_or_default()
            .to_owned();
        let protocol = if base.to_ascii_lowercase().contains("anthropic")
            || object
                .get("protocol")
                .and_then(Value::as_str)
                .is_some_and(|it| it.eq_ignore_ascii_case("anthropic"))
        {
            "anthropic"
        } else {
            "openai"
        };
        out.push((name, base.to_owned(), key, protocol.into()));
    }
    for child in object.values() {
        collect_provider_candidates(child, out);
    }
}

fn agents_bound_to(doc: &Value, provider_id: &str) -> Vec<String> {
    doc["bindings"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, v)| v.as_str() == Some(provider_id))
        .map(|(k, _)| k.clone())
        .collect()
}

fn protocol_matches_agent(protocol: &str, agent: &str) -> bool {
    match agent {
        "claude" => protocol == "anthropic",
        "codex" => protocol == "openai",
        _ => true,
    }
}

fn provider_owns_model(provider: &Value, model_id: &str) -> bool {
    let in_pinned = provider["pinnedModels"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .any(|id| id.trim() == model_id);
    if in_pinned {
        return true;
    }
    provider["availableModels"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| m["id"].as_str())
        .any(|id| id.trim() == model_id)
}

fn anthropic_base_url(base_url: &str) -> String {
    let trimmed = base_url.trim_end_matches('/');
    trimmed.strip_suffix("/v1").unwrap_or(trimmed).to_owned()
}

/// Returns a TOML-safe plain identifier for `-c model_providers.gugugaga_bound.name=<val>` so
/// Windows `cmd.exe` / `.cmd` shims never encounter embedded quotes or spaces.
fn toml_plain_name(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('_');
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("true")
        || trimmed.eq_ignore_ascii_case("false")
        || trimmed.chars().all(|c| c.is_ascii_digit() || c == '_')
    {
        "gugugaga_bound".into()
    } else {
        trimmed.to_owned()
    }
}

fn load_bundled_codex_models(backend: &Backend) -> Option<Vec<Value>> {
    let cache = BUNDLED_CODEX_MODELS.get_or_init(Mutex::default);
    if let Some(cached) = lock(cache).as_ref() {
        return (!cached.is_empty()).then(|| cached.clone());
    }
    let bin = super::installed::program_path(backend, "codex", Some("codex"))?;
    let mut cmd = programs::command(&bin.to_string_lossy());
    cmd.args(["debug", "models", "--bundled"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let started = Instant::now();
    let child = cmd.spawn().ok()?;
    let ended = finish::wait(child, 16 << 20, |_| {
        started.elapsed() > Duration::from_secs(6)
    })
    .ok()?;
    if !ended.status.is_some_and(|s| s.success()) {
        return None;
    }
    let parsed: Value = serde_json::from_slice(&ended.stdout).ok()?;
    let models = parsed["models"].as_array().cloned().unwrap_or_default();
    if models.is_empty() {
        return None;
    }
    *lock(cache) = Some(models.clone());
    Some(models)
}

fn build_codex_catalog_entries(bound: &BoundProvider, bundled: &[Value]) -> Vec<Value> {
    let Some(template) = bundled.first() else {
        return Vec::new();
    };
    let mut seen: HashSet<String> = HashSet::new();
    let mut models: Vec<Value> = Vec::new();
    let mut push_model = |id: &str, display: &str, priority: i64| {
        if id.is_empty() || !seen.insert(id.to_owned()) {
            return;
        }
        let mut entry = bundled
            .iter()
            .find(|m| m["slug"].as_str() == Some(id))
            .cloned()
            .unwrap_or_else(|| template.clone());
        entry["slug"] = json!(id);
        entry["display_name"] = json!(display);
        entry["description"] = json!(bound.name);
        entry["priority"] = json!(priority);
        entry["visibility"] = json!("list");
        models.push(entry);
    };
    let mut priority = 0i64;
    for id in &bound.pinned_models {
        let display = bound
            .available_models
            .iter()
            .find(|m| m["id"].as_str() == Some(id.as_str()))
            .and_then(|m| m["label"].as_str())
            .unwrap_or(id);
        push_model(id, display, priority);
        priority += 1;
    }
    for m in &bound.available_models {
        if let Some(id) = m["id"].as_str() {
            let display = m["label"].as_str().unwrap_or(id);
            push_model(id, display, priority);
            priority += 1;
        }
    }
    models
}

fn invalidate_agents(backend: &Backend, agents: &[String], provider_id: Option<&str>) {
    if !agents.is_empty() || provider_id.is_some() {
        backend.chats.models.clear_all();
        backend.chats.reset_agent_drivers(agents, provider_id);
        backend.chats.publish_availability(backend);
    }
}

pub fn mask_key(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 8 {
        return "••••••••".into();
    }
    let head: String = chars[..3].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{head}••••{tail}")
}

fn fetch_provider_models(
    protocol: &str,
    base_url: &str,
    api_key: &str,
) -> Result<(Vec<Value>, String), String> {
    let base = base_url.trim_end_matches('/');
    let candidates: Vec<(String, String)> = if protocol == "anthropic" {
        if base.ends_with("/v1") {
            vec![(format!("{base}/models"), base.to_owned())]
        } else {
            vec![
                (format!("{base}/v1/models"), base.to_owned()),
                (format!("{base}/models"), base.to_owned()),
            ]
        }
    } else if base.ends_with("/v1") || base.ends_with("/v4") {
        vec![(format!("{base}/models"), base.to_owned())]
    } else {
        vec![
            (format!("{base}/models"), base.to_owned()),
            (format!("{base}/v1/models"), format!("{base}/v1")),
        ]
    };

    let mut last_err = String::from("Could not reach provider endpoint");
    for (url, effective_base) in candidates {
        let mut req = Request::get(&url).within(PROBE_TIMEOUT_SECS, MAX_RESPONSE_BYTES);
        if protocol == "anthropic" {
            req = req.header("anthropic-version", "2023-06-01");
            if !api_key.is_empty() {
                req = req
                    .header("x-api-key", api_key)
                    .header("Authorization", format!("Bearer {api_key}"));
            }
        } else if !api_key.is_empty() {
            req = req.header("Authorization", format!("Bearer {api_key}"));
        }
        match req.read() {
            Ok(body) => {
                let parsed = parse_provider_models(&body);
                return Ok((parsed, effective_base));
            }
            Err(err) => last_err = err,
        }
    }
    Err(last_err)
}

fn probe_endpoint_capabilities(protocol: &str, base_url: &str, api_key: &str) -> Value {
    let base = base_url.trim_end_matches('/');
    let endpoints = if protocol == "anthropic" {
        let messages_url = if base.ends_with("/v1") {
            format!("{base}/messages")
        } else {
            format!("{base}/v1/messages")
        };
        vec![("messages", messages_url)]
    } else {
        vec![
            ("chatCompletions", format!("{base}/chat/completions")),
            ("responses", format!("{base}/responses")),
        ]
    };
    let mut result = serde_json::Map::new();
    for (name, url) in endpoints {
        let mut request = Request::get(&url).within(5, 64 << 10);
        if protocol == "anthropic" {
            request = request.header("anthropic-version", "2023-06-01");
            if !api_key.is_empty() {
                request = request.header("x-api-key", api_key);
            }
        } else if !api_key.is_empty() {
            request = request.header("Authorization", format!("Bearer {api_key}"));
        }
        let recognized = request
            .send()
            .map(|response| response.status != 404)
            .unwrap_or(false);
        result.insert(name.to_owned(), json!(recognized));
    }
    Value::Object(result)
}

pub fn parse_provider_models(body: &Value) -> Vec<Value> {
    let list = body["data"]
        .as_array()
        .or_else(|| body["models"].as_array())
        .or_else(|| body.as_array());
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for item in list.into_iter().flatten() {
        let id = item["id"]
            .as_str()
            .or_else(|| item["slug"].as_str())
            .or_else(|| item.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let Some(id) = id else {
            continue;
        };
        if !seen.insert(id.to_owned()) {
            continue;
        }
        let label = item["display_name"]
            .as_str()
            .or_else(|| item["displayName"].as_str())
            .or_else(|| item["name"].as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(id);
        out.push(json!({ "id": id, "label": label }));
    }
    out
}

type ImportedCodexProvider = (String, String, String, String, Option<String>);

fn parse_codex_toml_providers_with_active(text: &str) -> (String, Vec<ImportedCodexProvider>) {
    let mut section = String::new();
    let mut top_model: Option<String> = None;
    let mut top_provider = String::new();
    let mut providers: HashMap<String, (String, String, String)> = HashMap::new();
    for raw_line in text.lines() {
        let line = raw_line.split('#').next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].trim().to_owned();
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim().trim_matches('"').trim_matches('\'');
        if section.is_empty() {
            if key == "model" && !val.is_empty() {
                top_model = Some(val.to_owned());
            } else if key == "model_provider" && !val.is_empty() {
                top_provider = val.to_owned();
            }
        } else if let Some(rest) = section.strip_prefix("model_providers.") {
            let pid = rest.trim_matches('"').trim_matches('\'').to_owned();
            let entry = providers
                .entry(pid.clone())
                .or_insert_with(|| (pid, String::new(), String::new()));
            match key {
                "name" if !val.is_empty() => entry.0 = val.to_owned(),
                "base_url" => entry.1 = val.trim_end_matches('/').to_owned(),
                "experimental_bearer_token" => entry.2 = val.to_owned(),
                _ => {}
            }
        }
    }
    let list = providers
        .into_iter()
        .filter(|(_, (_, url, _))| url.starts_with("http://") || url.starts_with("https://"))
        .map(|(pid, (name, url, token))| {
            let model = (pid == top_provider).then(|| top_model.clone()).flatten();
            (pid, name, url, token, model)
        })
        .collect();
    (top_provider, list)
}

#[cfg(test)]
fn parse_codex_toml_providers(text: &str) -> Vec<(String, String, String, Option<String>)> {
    parse_codex_toml_providers_with_active(text)
        .1
        .into_iter()
        .map(|(_, name, url, token, model)| (name, url, token, model))
        .collect()
}

pub fn answer(backend: &Backend, call: &Call) -> Option<Reply> {
    let own = backend.clone();
    let args = call.arg(0).clone();
    match call.channel.as_str() {
        "modelProviders:list" => Reply::ok(backend.model_providers.snapshot(backend)),
        "modelProviders:save" => Reply::later(move || own.model_providers.save(&own, &args)),
        "modelProviders:delete" => Reply::later(move || {
            let id = args["id"].as_str().unwrap_or_default();
            own.model_providers.delete(&own, id)
        }),
        "modelProviders:bind" => Reply::later(move || {
            let agent = args["agent"].as_str().unwrap_or_default();
            let pid = args["providerId"].as_str();
            own.model_providers.bind(&own, agent, pid)
        }),
        "modelProviders:togglePin" => Reply::later(move || {
            let pid = args["providerId"].as_str().unwrap_or_default();
            let mid = args["modelId"].as_str().unwrap_or_default();
            own.model_providers.toggle_pin(&own, pid, mid)
        }),
        "modelProviders:scan" => Reply::later(move || {
            let pid = args["providerId"].as_str().unwrap_or_default();
            own.model_providers.scan(&own, pid)
        }),
        "modelProviders:verify" => Reply::later(move || {
            let pid = args["providerId"].as_str().unwrap_or_default();
            own.model_providers.verify(&own, pid)
        }),
        "modelProviders:importFromCodex" => {
            Reply::later(move || own.model_providers.import_from_codex(&own))
        }
        "modelProviders:importExistingConfigs" => {
            Reply::later(move || own.model_providers.import_existing_configs(&own))
        }
        "modelProviders:exportPackage" => {
            Reply::later(move || own.model_providers.export_package(&own))
        }
        "modelProviders:importPackage" => Reply::later(move || {
            let path = args["path"].as_str().unwrap_or_default();
            own.model_providers.import_package(&own, path)
        }),
        "modelProviders:scanLocal" => Reply::later(move || own.model_providers.scan_local_models()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_openai_and_anthropic_model_payloads() {
        let openai = json!({
            "data": [
                { "id": "GPT-6.3-Astra", "display_name": "GPT-6.3 Astra" },
                { "id": "GPT-6.2-Sol" },
                { "id": "GPT-6.3-Astra" }
            ]
        });
        let rows = parse_provider_models(&openai);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["id"], "GPT-6.3-Astra");
        assert_eq!(rows[0]["label"], "GPT-6.3 Astra");
        assert_eq!(rows[1]["id"], "GPT-6.2-Sol");
        assert_eq!(rows[1]["label"], "GPT-6.2-Sol");

        let anthropic = json!({
            "models": [{ "slug": "opus-5", "name": "Opus 5" }]
        });
        let rows2 = parse_provider_models(&anthropic);
        assert_eq!(rows2.len(), 1);
        assert_eq!(rows2[0]["id"], "opus-5");
        assert_eq!(rows2[0]["label"], "Opus 5");
    }

    #[test]
    fn masks_api_keys_safely() {
        assert_eq!(mask_key(""), "");
        assert_eq!(mask_key("short"), "••••••••");
        assert_eq!(mask_key("sk-1234567890abcd"), "sk-••••abcd");
    }

    #[test]
    fn validates_and_normalizes_provider_urls() {
        assert_eq!(
            normalize_base_url(" https://api.example.test/v1/ ").unwrap(),
            "https://api.example.test/v1"
        );
        for bad in [
            "",
            "api.example.test",
            "ftp://api.example.test",
            "https://",
            "https://user:pass@example.test",
            "https://api example.test",
        ] {
            assert!(normalize_base_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn collects_existing_provider_config_shapes() {
        let mut found = Vec::new();
        collect_provider_candidates(
            &json!({
                "providers": [{
                    "name": "router",
                    "base_url": "https://router.example/v1",
                    "api_key": "secret"
                }]
            }),
            &mut found,
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].0, "router");
        assert_eq!(found[0].1, "https://router.example/v1");
        assert_eq!(found[0].2, "secret");
    }

    #[test]
    fn parses_codex_toml_custom_providers() {
        let sample = r#"
model_provider = "recodex"
model = "GPT-6.3-Astra"

[model_providers.recodex]
name = "recodex"
base_url = "https://api.recodex.dev/v1/"
experimental_bearer_token = "tok-123"
"#;
        let found = parse_codex_toml_providers(sample);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].0, "recodex");
        assert_eq!(found[0].1, "https://api.recodex.dev/v1");
        assert_eq!(found[0].2, "tok-123");
        assert_eq!(found[0].3.as_deref(), Some("GPT-6.3-Astra"));
    }

    #[test]
    fn injects_non_stripped_env_vars_per_agent_and_protocol() {
        let openai_bound = BoundProvider {
            id: "mp-1".into(),
            name: "MyRelay".into(),
            protocol: "openai".into(),
            base_url: "https://relay.example.test/v1".into(),
            api_key: "sk-test-123".into(),
            pinned_models: vec!["GPT-6.3-Astra".into()],
            available_models: vec![],
        };
        let codex_env = ModelProviders::env_for_bound(&openai_bound, "codex");
        assert_eq!(
            codex_env,
            vec![(CODEX_ENV_KEY.into(), "sk-test-123".into())]
        );
        assert!(
            codex_env.iter().all(|(k, _)| !k.starts_with("GUGUGAGA_")),
            "terminal env strips GUGUGAGA_* variables"
        );

        let opencode_env = ModelProviders::env_for_bound(&openai_bound, "opencode");
        assert_eq!(
            opencode_env,
            vec![
                (
                    "OPENAI_BASE_URL".into(),
                    "https://relay.example.test/v1".into()
                ),
                ("OPENAI_API_KEY".into(), "sk-test-123".into()),
            ]
        );

        let anthropic_bound = BoundProvider {
            id: "mp-2".into(),
            name: "Anthropic Relay".into(),
            protocol: "anthropic".into(),
            base_url: "https://claude-relay.example.test/v1".into(),
            api_key: "ak-secret".into(),
            pinned_models: vec!["claude-opus-4-6".into()],
            available_models: vec![],
        };
        let claude_env = ModelProviders::env_for_bound(&anthropic_bound, "claude");
        assert_eq!(
            claude_env,
            vec![
                (
                    "ANTHROPIC_BASE_URL".into(),
                    "https://claude-relay.example.test".into()
                ),
                ("ANTHROPIC_AUTH_TOKEN".into(), "ak-secret".into()),
                ("ANTHROPIC_API_KEY".into(), "ak-secret".into()),
            ]
        );
    }

    #[test]
    fn builds_codex_thread_config_without_env_key_conflict() {
        let dir = std::env::temp_dir().join(format!("gugugaga-mp-test-{}", new_id()));
        let store = ModelProviders::open(&dir);

        let bound = BoundProvider {
            id: "mp-1".into(),
            name: "智谱 Relay".into(),
            protocol: "openai".into(),
            base_url: "https://relay.example.test/v1".into(),
            api_key: "sk-bearer-999".into(),
            pinned_models: vec!["GPT-6.3-Astra".into()],
            available_models: vec![],
        };
        let cfg = store.codex_thread_config_for_bound(&bound).unwrap();
        assert_eq!(cfg["model_provider"], "gugugaga_bound");
        let p = &cfg["model_providers"]["gugugaga_bound"];
        assert_eq!(p["name"], "智谱 Relay");
        assert_eq!(p["base_url"], "https://relay.example.test/v1");
        assert_eq!(p["wire_api"], "responses");
        assert_eq!(p["requires_openai_auth"], false);
        assert_eq!(p["experimental_bearer_token"], "sk-bearer-999");
        assert!(
            p["env_key"].is_null(),
            "avoid env_key lookup when bearer token is set"
        );

        let local_bound = BoundProvider {
            api_key: String::new(),
            ..bound
        };
        let local_cfg = store.codex_thread_config_for_bound(&local_bound).unwrap();
        assert_eq!(
            local_cfg["model_providers"]["gugugaga_bound"]["requires_openai_auth"],
            false
        );
        assert!(
            local_cfg["model_providers"]["gugugaga_bound"]["experimental_bearer_token"].is_null()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn builds_codex_catalog_only_from_complete_template() {
        let bound = BoundProvider {
            id: "mp-1".into(),
            name: "Relay".into(),
            protocol: "openai".into(),
            base_url: "https://relay.example.test/v1".into(),
            api_key: "sk-1".into(),
            pinned_models: vec!["GPT-6.3-Astra".into()],
            available_models: vec![json!({ "id": "GPT-6.3-Astra", "label": "GPT-6.3 Astra" })],
        };
        assert!(
            build_codex_catalog_entries(&bound, &[]).is_empty(),
            "must never emit incomplete catalog without bundled template"
        );
        let template = json!({
            "slug": "gpt-5.4",
            "display_name": "gpt-5.4",
            "description": "bundled",
            "supported_in_api": true,
            "input_modalities": ["text", "image"],
            "priority": 10,
            "visibility": "list",
        });
        let entries = build_codex_catalog_entries(&bound, &[template]);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["slug"], "GPT-6.3-Astra");
        assert_eq!(entries[0]["display_name"], "GPT-6.3 Astra");
        assert_eq!(entries[0]["supported_in_api"], true);
        assert_eq!(entries[0]["input_modalities"], json!(["text", "image"]));
    }

    #[test]
    fn sanitizes_plain_toml_names_and_matches_custom_models() {
        assert_eq!(toml_plain_name("My Relay"), "My_Relay");
        assert_eq!(toml_plain_name("智谱 GLM"), "GLM");
        assert_eq!(toml_plain_name("true"), "gugugaga_bound");
        assert_eq!(toml_plain_name("12345"), "gugugaga_bound");
        assert_eq!(toml_plain_name("中文名称"), "gugugaga_bound");

        let provider = json!({
            "protocol": "openai",
            "pinnedModels": ["GPT-6.3-Astra"],
            "availableModels": [{ "id": "GPT-6.2-Sol", "label": "Sol" }]
        });
        assert!(provider_owns_model(&provider, "GPT-6.3-Astra"));
        assert!(provider_owns_model(&provider, "GPT-6.2-Sol"));
        assert!(!provider_owns_model(&provider, "gpt-5.4"));
        assert!(protocol_matches_agent("openai", "codex"));
        assert!(!protocol_matches_agent("anthropic", "codex"));
        assert!(protocol_matches_agent("anthropic", "claude"));
        assert!(!protocol_matches_agent("openai", "claude"));
        assert!(protocol_matches_agent("openai", "opencode"));
        assert!(protocol_matches_agent("anthropic", "opencode"));
    }
}
