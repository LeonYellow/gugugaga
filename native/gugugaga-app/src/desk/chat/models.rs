//! Unified cross-provider searchable model & effort picker popover for live chats
//! (opened from the model pill, `/model`, or `/effort`), supporting seamless in-session
//! model and provider switching, recent models, and legacy-model folding.

use gugugaga_kit::element::*;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use super::composer::effort_name;
use crate::desk::agents;
use crate::desk::parts::*;
use crate::desk::Desk;

const POPOVER_W: f64 = 380.0;
const LIST_MAX_H: f64 = 288.0;
const MAX_RECENT: usize = 4;

/// A recently selected `(agent, model)` pair persisted in `ui.json`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecentModel {
    pub agent: String,
    pub model: String,
    pub label: String,
}

impl RecentModel {
    pub fn read(value: &Value) -> Option<Self> {
        let agent = value["agent"].as_str()?.trim();
        let model = value["model"].as_str()?.trim();
        if agent.is_empty() || model.is_empty() {
            return None;
        }
        let label = value["label"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or(model);
        Some(Self {
            agent: agent.to_owned(),
            model: model.to_owned(),
            label: label.to_owned(),
        })
    }

    pub fn write(&self) -> Value {
        json!({ "agent": self.agent, "model": self.model, "label": self.label })
    }
}

#[derive(Default)]
pub struct ModelPicker {
    pub open: bool,
    pub query: String,
    /// Optional provider filter tab (`None` = all installed providers).
    pub filter_agent: Option<String>,
    /// Which providers currently have their legacy models expanded.
    pub expanded_legacy: HashSet<String>,
    pub focus_effort: bool,
    /// Any provider is still being probed for its models, and how many polls have run.
    pub listing: bool,
    /// Providers currently being probed for their models.
    pub listing_agents: HashSet<String>,
    asked: u8,
}

/// A provider that is asked for its models can take a while. So often the list is looked at again.
const PATIENCE: (u8, Duration) = (30, Duration::from_millis(2500));

/// Normalizes a model name or search query: lowercase, keeps separator between adjacent digits,
/// drops punctuation elsewhere so `"sonnet 4.5"` matches `"claude-sonnet-4-5"`.
pub fn normalize_model_query(raw: &str) -> String {
    let chars: Vec<char> = raw.to_lowercase().chars().collect();
    let mut out = String::with_capacity(chars.len());
    let is_sep = |c: char| matches!(c, ' ' | '\t' | '-' | '_' | '/' | '.' | ':');
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if is_sep(c) {
            let prev_digit = out.chars().last().is_some_and(|p| p.is_ascii_digit());
            let mut j = i;
            while j < chars.len() && is_sep(chars[j]) {
                j += 1;
            }
            let next_digit = chars.get(j).is_some_and(|n| n.is_ascii_digit());
            if prev_digit && next_digit {
                out.push('.');
            } else if c.is_whitespace() && !out.ends_with(' ') {
                out.push(' ');
            }
            i = j;
        } else {
            out.push(c);
            i += 1;
        }
    }
    out.trim().to_owned()
}

#[cfg(test)]
pub fn model_matches(model: &Value, query: &str) -> bool {
    model_matches_with_agent("", model, query)
}

pub fn model_matches_with_agent(agent: &str, model: &Value, query: &str) -> bool {
    let q = normalize_model_query(query);
    if q.is_empty() {
        return true;
    }
    let hay = format!(
        "{} {} {} {} {}",
        normalize_model_query(agent),
        normalize_model_query(&agents::name(agent)),
        normalize_model_query(model["id"].as_str().unwrap_or_default()),
        normalize_model_query(model["label"].as_str().unwrap_or_default()),
        normalize_model_query(model["description"].as_str().unwrap_or_default()),
    );
    q.split_whitespace().all(|w| hay.contains(w))
}

/// Parses Claude version `(family, (major, minor))` from an ID like `claude-sonnet-4-5-20250929`
/// or `claude-3-7-sonnet-20250219` or `claude-opus-4-6[1m]`.
fn claude_family_ver(id: &str) -> Option<(String, (u32, u32))> {
    let low = id.to_lowercase();
    if low.contains('/') || !low.starts_with("claude-") {
        return None;
    }
    let is_1m = low.ends_with("[1m]");
    let core = low.strip_suffix("[1m]").unwrap_or(&low);
    let core = core.strip_prefix("claude-")?;
    let mut parts: Vec<&str> = core.split('-').collect();
    if parts
        .last()
        .is_some_and(|p| p.len() == 8 && p.bytes().all(|b| b.is_ascii_digit()))
    {
        parts.pop();
    }
    if parts.len() < 2 {
        return None;
    }
    let (family, nums): (&str, &[&str]) = if parts[0].bytes().all(|b| b.is_ascii_alphabetic()) {
        (parts[0], &parts[1..])
    } else if parts
        .last()
        .is_some_and(|p| p.bytes().all(|b| b.is_ascii_alphabetic()))
    {
        (parts[parts.len() - 1], &parts[..parts.len() - 1])
    } else {
        return None;
    };
    let major: u32 = nums.first()?.parse().ok()?;
    let minor: u32 = nums
        .get(1)
        .and_then(|s| (s.len() <= 2).then(|| s.parse().ok()).flatten())
        .unwrap_or(0);
    let fam = if is_1m {
        format!("{family}[1m]")
    } else {
        family.to_owned()
    };
    Some((fam, (major, minor)))
}

/// Parses Codex `(prefix, version_vec, family)` from an ID like `gpt-5.3-codex` or `o3-mini`.
fn codex_ver(id: &str) -> Option<(String, Vec<u32>, String)> {
    let low = id.to_lowercase();
    if low.contains('/') {
        return None;
    }
    let (prefix, rest) = low.split_once('-')?;
    if prefix.is_empty() || !prefix.bytes().all(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    let (ver_str, family) = match rest.split_once('-') {
        Some((v, f)) => (v, f.to_owned()),
        None => (rest, String::new()),
    };
    let ver: Option<Vec<u32>> = ver_str.split('.').map(|s| s.parse::<u32>().ok()).collect();
    let ver = ver.filter(|v| !v.is_empty())?;
    Some((prefix.to_owned(), ver, family))
}

/// Splits models into `(primary, legacy)` according to Claude / Codex superseding rules.
pub fn partition_models<'a>(agent: &str, models: &'a [Value]) -> (Vec<&'a Value>, Vec<&'a Value>) {
    if !matches!(agent, "claude" | "codex") {
        return (models.iter().collect(), Vec::new());
    }
    let mut legacy_ids: HashSet<String> = HashSet::new();
    if agent == "claude" {
        let mut best: HashMap<String, (u32, u32)> = HashMap::new();
        for m in models {
            let id = m["id"].as_str().unwrap_or_default();
            if let Some((fam, ver)) = claude_family_ver(id) {
                let entry = best.entry(fam).or_insert(ver);
                if ver > *entry {
                    *entry = ver;
                }
            }
        }
        for m in models {
            if m["isDefault"] == true {
                continue;
            }
            let id = m["id"].as_str().unwrap_or_default();
            if let Some((fam, ver)) = claude_family_ver(id) {
                if best.get(&fam).is_some_and(|&top| ver < top) {
                    legacy_ids.insert(id.to_owned());
                }
            }
        }
    } else if agent == "codex" {
        let mut best_by_fam: HashMap<(String, String), Vec<u32>> = HashMap::new();
        let mut best_major: HashMap<String, u32> = HashMap::new();
        for m in models {
            let id = m["id"].as_str().unwrap_or_default();
            if let Some((pref, ver, fam)) = codex_ver(id) {
                let entry = best_by_fam
                    .entry((pref.clone(), fam))
                    .or_insert_with(|| ver.clone());
                if ver > *entry {
                    *entry = ver.clone();
                }
                let maj = best_major.entry(pref).or_insert(ver[0]);
                if ver[0] > *maj {
                    *maj = ver[0];
                }
            }
        }
        for m in models {
            if m["isDefault"] == true {
                continue;
            }
            let id = m["id"].as_str().unwrap_or_default();
            if let Some((pref, ver, fam)) = codex_ver(id) {
                let superseded_fam = best_by_fam
                    .get(&(pref.clone(), fam))
                    .is_some_and(|top| &ver < top);
                let superseded_major = best_major.get(&pref).is_some_and(|&m| ver[0] < m);
                if superseded_fam || superseded_major {
                    legacy_ids.insert(id.to_owned());
                }
            }
        }
    }
    let mut primary = Vec::new();
    let mut legacy = Vec::new();
    for m in models {
        let id = m["id"].as_str().unwrap_or_default();
        if legacy_ids.contains(id) {
            legacy.push(m);
        } else {
            primary.push(m);
        }
    }
    (primary, legacy)
}

impl Desk {
    pub(in crate::desk) fn has_model_picker_open(&self) -> bool {
        self.chats.values().any(|c| c.model_picker.open)
    }

    pub(in crate::desk) fn close_all_model_pickers(&mut self) {
        for c in self.chats.values_mut() {
            c.model_picker.open = false;
            c.model_picker.query.clear();
            c.model_picker.filter_agent = None;
        }
    }

    /// Maps `"agent::id"` and `"id"` to human-friendly model labels across all known catalogs.
    pub(in crate::desk) fn all_model_labels(&self) -> HashMap<String, String> {
        let mut labels = HashMap::new();
        for (agent, models) in self.all_known_models() {
            for m in models {
                record_model_label(&mut labels, agent, m);
            }
        }
        for chat in self.chats.values() {
            for m in chat.options["models"].as_array().into_iter().flatten() {
                record_model_label(&mut labels, &chat.agent, m);
            }
        }
        for recent in &self.recent_models {
            labels
                .entry(format!("{}::{}", recent.agent, recent.model))
                .or_insert_with(|| recent.label.clone());
            labels
                .entry(recent.model.clone())
                .or_insert_with(|| recent.label.clone());
        }
        labels
    }

    /// Installed chat-capable providers, putting `current` first when it is installed (or already
    /// used in a non-empty chat, or when no other provider is detected yet).
    fn picker_providers(&self, current: &str, keep_current: bool) -> Vec<String> {
        let mut out = Vec::new();
        let has_any_installed = self.installed.iter().any(|a| self.chatting.contains(a));
        if !current.is_empty()
            && (keep_current || !has_any_installed || self.installed.iter().any(|a| a == current))
        {
            out.push(current.to_owned());
        }
        for agent in &self.installed {
            if self.chatting.contains(agent) && !out.contains(agent) {
                out.push(agent.clone());
            }
        }
        out
    }

    /// Models known for `agent`, preferring the live chat's own options for the active provider.
    fn models_for_picker(&self, chat: &super::Chat, agent: &str) -> Vec<Value> {
        if agent == chat.agent {
            if let Some(arr) = chat.options["models"].as_array().filter(|a| !a.is_empty()) {
                return arr.clone();
            }
        }
        self.known_models(agent).to_vec()
    }

    pub(super) fn open_model_picker(&mut self, chat_id: &str, focus_effort: bool) {
        self.load_chat_options(chat_id);
        if let Some(chat) = self.chats.get_mut(chat_id) {
            let current = chat.options["current"]["model"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            let models = chat.options["models"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            let (_, legacy) = partition_models(&chat.agent, &models);
            let cur_is_legacy = legacy
                .iter()
                .any(|m| m["id"] == current.as_str() || m["resolvedModel"] == current.as_str());
            let mut expanded_legacy = HashSet::new();
            if cur_is_legacy {
                expanded_legacy.insert(chat.agent.clone());
            }
            chat.model_picker = ModelPicker {
                open: true,
                query: String::new(),
                filter_agent: None,
                expanded_legacy,
                focus_effort,
                listing: false,
                listing_agents: HashSet::new(),
                asked: 0,
            };
        }
        self.list_models(chat_id, false);
    }

    /// Queries all installed chat providers for their available models (non-blocking).
    fn list_models(&mut self, chat_id: &str, anew: bool) {
        let Some((cur_agent, has_messages)) = self
            .chats
            .get(chat_id)
            .map(|c| (c.agent.clone(), !c.is_empty()))
        else {
            return;
        };
        let providers = self.picker_providers(&cur_agent, has_messages);
        let pending: HashSet<String> = providers
            .into_iter()
            .filter(|ag| {
                anew || (self.known_models(ag).is_empty() && self.model_error(ag).is_none())
            })
            .collect();
        if anew {
            for ag in &pending {
                self.clear_model_error(ag);
            }
        }
        if let Some(chat) = self.chats.get_mut(chat_id) {
            chat.model_picker.listing = true;
            chat.model_picker.listing_agents = pending;
        }
        let own = chat_id.to_owned();
        let request = json!({ "relist": anew });
        self.client
            .call("agentSession.allModels", request, move |desk, told| {
                let told = told.unwrap_or_default();
                let mut still_loading = HashSet::new();
                for entry in told["agents"].as_array().into_iter().flatten() {
                    let Some(agent) = entry["agent"].as_str() else {
                        continue;
                    };
                    desk.models_told(agent, entry);
                    if entry["listingInProgress"] == true {
                        still_loading.insert(agent.to_owned());
                    }
                }
                desk.load_chat_options(&own);
                let Some(picker) = desk.chats.get_mut(&own).map(|it| &mut it.model_picker) else {
                    return;
                };
                picker.asked += 1;
                let keep = !still_loading.is_empty() && picker.open && picker.asked < PATIENCE.0;
                picker.listing = keep;
                picker.listing_agents = if keep { still_loading } else { HashSet::new() };
                if picker.listing {
                    desk.later(PATIENCE.1, move |desk| {
                        if desk.chats.get(&own).is_some_and(|it| it.model_picker.open) {
                            desk.list_models(&own, false);
                        }
                    });
                }
            });
    }

    /// Re-probes a single provider's models on demand (e.g. when a user clicks a provider tab
    /// whose earlier background probe timed out or returned empty).
    fn refresh_provider_models(&mut self, chat_id: &str, agent: &str) {
        self.clear_model_error(agent);
        let Some(chat) = self.chats.get_mut(chat_id) else {
            return;
        };
        chat.model_picker.listing = true;
        chat.model_picker.listing_agents.insert(agent.to_owned());
        let own = chat_id.to_owned();
        let ag = agent.to_owned();
        let req = json!({ "agent": agent, "waitForListing": true, "relist": true });
        self.client
            .call("agentSession.modelCatalog", req, move |desk, told| {
                let told = told.unwrap_or_default();
                desk.models_told(&ag, &told);
                desk.load_chat_options(&own);
                if let Some(c) = desk.chats.get_mut(&own) {
                    c.model_picker.listing_agents.remove(&ag);
                    c.model_picker.listing = !c.model_picker.listing_agents.is_empty();
                }
            });
    }

    pub(super) fn close_model_picker(&mut self, chat_id: &str) {
        if let Some(chat) = self.chats.get_mut(chat_id) {
            chat.model_picker.open = false;
            chat.model_picker.query.clear();
            chat.model_picker.filter_agent = None;
        }
        self.tree.focus("composer");
    }

    pub(in crate::desk) fn is_favorite_model(&self, agent: &str, model: &str) -> bool {
        self.favorite_models
            .iter()
            .any(|it| it.agent == agent && it.model == model)
    }

    pub(in crate::desk) fn toggle_favorite_model(&mut self, agent: &str, model: &str, label: &str) {
        if agent.is_empty() || model.is_empty() {
            return;
        }
        if let Some(pos) = self
            .favorite_models
            .iter()
            .position(|it| it.agent == agent && it.model == model)
        {
            self.favorite_models.remove(pos);
        } else {
            let label = if label.is_empty() { model } else { label };
            self.favorite_models.insert(
                0,
                RecentModel {
                    agent: agent.to_owned(),
                    model: model.to_owned(),
                    label: label.to_owned(),
                },
            );
        }
        self.remember();
    }

    pub(in crate::desk) fn remember_recent_model(&mut self, agent: &str, model: &str, label: &str) {
        if agent.is_empty() || model.is_empty() {
            return;
        }
        let label = if label.is_empty() { model } else { label };
        self.recent_models
            .retain(|it| !(it.agent == agent && it.model == model));
        self.recent_models.insert(
            0,
            RecentModel {
                agent: agent.to_owned(),
                model: model.to_owned(),
                label: label.to_owned(),
            },
        );
        self.recent_models.truncate(MAX_RECENT);
        self.remember();
    }

    /// Switches model (and transparently switches provider if `agent != chat.agent`) in place.
    pub(super) fn switch_chat_model(
        &mut self,
        chat_id: &str,
        agent: &str,
        model_id: &str,
        label: &str,
    ) {
        let Some((cur_agent, working)) = self
            .chats
            .get(chat_id)
            .map(|c| (c.agent.clone(), c.working))
        else {
            return;
        };
        if cur_agent == agent {
            self.remember_recent_model(agent, model_id, label);
            self.set_chat_option(chat_id, "model", model_id);
            return;
        }
        if working {
            let msg = self
                .say(
                    "请等当前回复完成后再切换其他厂商模型",
                    "Wait for the current reply to finish before switching providers.",
                )
                .to_owned();
            self.tell(msg, None);
            return;
        }
        self.remember_recent_model(agent, model_id, label);
        let next_models = self.known_models(agent).to_vec();
        if let Some(chat) = self.chats.get_mut(chat_id) {
            chat.agent = agent.to_owned();
            if !next_models.is_empty() {
                chat.options["models"] = json!(next_models);
                chat.options["modelsKnown"] = json!(true);
            } else {
                chat.options["models"] = json!([]);
                chat.options["modelsKnown"] = json!(false);
            }
            chat.options["current"]["model"] = json!(model_id);
            if let Some(obj) = chat.options["current"].as_object_mut() {
                obj.shift_remove("effort");
                obj.shift_remove("fastMode");
                let cur_perm = obj
                    .get("permissionMode")
                    .and_then(Value::as_str)
                    .unwrap_or("full-access");
                let allowed = crate::backend::chat::permissions(agent);
                if !allowed.contains(&cur_perm) {
                    let fallback = if allowed.contains(&"ask") {
                        "ask"
                    } else {
                        allowed.first().copied().unwrap_or("ask")
                    };
                    obj.insert("permissionMode".into(), json!(fallback));
                    obj.insert("reportedPermissionMode".into(), json!(fallback));
                }
            }
            chat.commands.clear();
            chat.context = Value::Null;
        }
        if let Some(g) = self.global_chats.get_mut(chat_id) {
            g.agent = agent.to_owned();
            g.model = (!model_id.is_empty()).then(|| model_id.to_owned());
        }
        let own = chat_id.to_owned();
        let request = json!({
            "sessionId": chat_id,
            "agent": agent,
            "model": model_id,
        });
        self.client
            .call("agentSession.switchModel", request, move |desk, done| {
                if let Err(error) = done {
                    desk.complain(error);
                }
                desk.load_chat_options(&own);
            });
    }

    fn pick_first_matching_model(&mut self, chat_id: &str) {
        let found = self.chats.get(chat_id).and_then(|chat| {
            let q = &chat.model_picker.query;
            let providers = match &chat.model_picker.filter_agent {
                Some(only) => vec![only.clone()],
                None => self.picker_providers(&chat.agent, !chat.is_empty()),
            };
            for agent in providers {
                let models = self.models_for_picker(chat, &agent);
                let (primary, legacy) = partition_models(&agent, &models);
                if let Some(m) = primary
                    .into_iter()
                    .chain(legacy)
                    .find(|m| model_matches_with_agent(&agent, m, q))
                {
                    let id = m["id"].as_str()?.to_owned();
                    let label = m["label"].as_str().unwrap_or(&id).to_owned();
                    return Some((agent, id, label));
                }
            }
            None
        });
        if let Some((agent, id, label)) = found {
            self.switch_chat_model(chat_id, &agent, &id, &label);
        }
        self.close_model_picker(chat_id);
    }

    /// Popover overlay for choosing any provider's model, effort, and fast mode above the composer.
    pub(in crate::desk) fn model_picker_layer(&self) -> Option<Element> {
        let chat_id = self.current_chat()?;
        let chat = self.chats.get(&chat_id)?;
        if !chat.model_picker.open {
            return None;
        }
        let theme = &self.theme;
        let picker = &chat.model_picker;
        let current = &chat.options["current"];
        let chosen_id = current["model"].as_str().unwrap_or_default();
        let fast = current["fastMode"] == true;
        let active_models = self.models_for_picker(chat, &chat.agent);
        let known_model = active_models
            .iter()
            .find(|m| m["id"] == chosen_id || m["resolvedModel"] == chosen_id)
            .or_else(|| active_models.iter().find(|m| m["isDefault"] == true));
        let effort_raw = current["effort"].as_str().unwrap_or_default();
        let effort = if effort_raw.is_empty() {
            known_model
                .and_then(|m| m["defaultEffort"].as_str())
                .unwrap_or_default()
        } else {
            effort_raw
        };
        let picked_id = known_model
            .and_then(|m| m["id"].as_str())
            .unwrap_or(chosen_id);

        let cid_search = chat_id.clone();
        let cid_esc = chat_id.clone();
        let mut search = typed(
            theme,
            &picker.query,
            self.say("搜索全部厂商模型…", "Search models across providers…"),
        );
        search.focused = !picker.focus_effort;
        search.changed = Some(hears(move |desk: &mut Self, text| {
            if let Some(c) = desk.chats.get_mut(&cid_search) {
                c.model_picker.query = text;
            }
        }));
        search.key = Some(Rc::new(move |key| {
            let cid = cid_esc.clone();
            match key {
                Key::Escape => {
                    crate::desk::enter(move |desk| desk.close_model_picker(&cid));
                    true
                }
                Key::Enter {
                    command: false,
                    shift: false,
                    option: false,
                } => {
                    crate::desk::enter(move |desk| desk.pick_first_matching_model(&cid));
                    true
                }
                _ => false,
            }
        }));
        let again = if picker.listing {
            row([spinner(11.0)]).name("listing models")
        } else {
            let hint = self.say("重新获取模型列表", "List the models again");
            let own = chat_id.clone();
            row([icon("arrow.clockwise", 11.0, theme.muted_foreground)])
                .name("list models again")
                .hint(hint)
                .radius(5.0)
                .hover(theme.accent)
                .on_click(on(move |desk| desk.list_models(&own, true)))
        };
        let search_row = row([
            icon("magnifyingglass", 12.0, theme.muted_foreground),
            field(search).name("model search").grow(),
            again.justify(Align::Center).size(20.0, 20.0),
        ])
        .gap(6.0)
        .height(28.0)
        .pad_x(8.0)
        .radius(7.0)
        .background(theme.muted.alpha(0.55));

        let providers = self.picker_providers(&chat.agent, !chat.is_empty());
        let multi_provider = providers.len() > 1;
        let searching = !picker.query.trim().is_empty();
        let visible_providers: Vec<String> = match &picker.filter_agent {
            Some(only) if providers.contains(only) => vec![only.clone()],
            _ => providers.clone(),
        };

        let mut parts: Vec<Element> = vec![search_row];

        // Compact provider filter strip when multiple chat providers are installed.
        if multi_provider {
            let mut chips = Vec::new();
            let cid_all = chat_id.clone();
            let all_on = picker.filter_agent.is_none();
            chips.push(
                row([words(
                    self.say("全部", "All"),
                    11.0,
                    if all_on {
                        theme.primary_foreground
                    } else {
                        theme.muted_foreground
                    },
                )
                .medium()])
                .name("provider filter all")
                .height(22.0)
                .pad_x(8.0)
                .radius(6.0)
                .background(if all_on {
                    theme.primary
                } else {
                    theme.muted.alpha(0.5)
                })
                .hover(if all_on { theme.primary } else { theme.accent })
                .on_click(on(move |desk| {
                    if let Some(c) = desk.chats.get_mut(&cid_all) {
                        c.model_picker.filter_agent = None;
                    }
                })),
            );
            for ag in &providers {
                let is_on = picker.filter_agent.as_deref() == Some(ag.as_str());
                let cid_p = chat_id.clone();
                let ag_pick = ag.clone();
                let title = agents::name(ag);
                chips.push(
                    row([
                        agents::sign(theme, ag, 11.0),
                        words(
                            title,
                            11.0,
                            if is_on {
                                theme.primary_foreground
                            } else {
                                theme.foreground
                            },
                        )
                        .medium(),
                    ])
                    .name(format!("provider filter {ag}"))
                    .gap(4.0)
                    .height(22.0)
                    .pad_x(7.0)
                    .radius(6.0)
                    .background(if is_on {
                        theme.primary
                    } else {
                        theme.muted.alpha(0.5)
                    })
                    .hover(if is_on { theme.primary } else { theme.accent })
                    .on_click(on(move |desk| {
                        let empty = desk.known_models(&ag_pick).is_empty();
                        let has_err = desk.model_error(&ag_pick).is_some();
                        let listing = desk
                            .chats
                            .get(&cid_p)
                            .is_some_and(|c| c.model_picker.listing_agents.contains(&ag_pick));
                        if let Some(c) = desk.chats.get_mut(&cid_p) {
                            c.model_picker.filter_agent = Some(ag_pick.clone());
                        }
                        if empty && !has_err && !listing {
                            desk.refresh_provider_models(&cid_p, &ag_pick);
                        }
                    })),
                );
            }
            parts.push(row(chips).gap(4.0).wrap());
        }

        let make_row = |agent: &str, m: &Value, is_legacy_tag: bool, show_icon: bool| {
            let id = m["id"].as_str().unwrap_or_default().to_owned();
            let label = m["label"].as_str().unwrap_or(&id).to_owned();
            let desc = m["description"].as_str().unwrap_or_default().to_owned();
            let is_cur = agent == chat.agent && id == picked_id;
            let is_fav = self.is_favorite_model(agent, &id);
            let cid = chat_id.clone();
            let ag = agent.to_owned();
            let pick_id = id.clone();
            let pick_label = label.clone();
            let (fav_ag, fav_id, fav_lbl) = (agent.to_owned(), id.clone(), label.clone());
            let mut top: Vec<Element> = Vec::new();
            if show_icon {
                top.push(agents::sign(theme, agent, 13.0));
            }
            top.push(words(&label, 12.5, theme.foreground).medium().grow());
            if is_legacy_tag {
                top.push(
                    row([words(
                        self.say("旧版", "Legacy"),
                        10.0,
                        theme.muted_foreground,
                    )])
                    .pad(1.0, 5.0, 1.0, 5.0)
                    .radius(4.0)
                    .background(theme.muted),
                );
            }
            if is_cur {
                top.push(icon("checkmark", 11.0, theme.primary));
            }
            if !id.is_empty() {
                let star_hint = if is_fav {
                    self.say("取消收藏模型", "Unfavorite model")
                } else {
                    self.say("收藏此模型", "Favorite model")
                };
                top.push(
                    row([icon(
                        if is_fav { "star.fill" } else { "star" },
                        11.0,
                        if is_fav {
                            theme.warning
                        } else {
                            theme.muted_foreground.alpha(0.55)
                        },
                    )])
                    .name(format!("star model {label}"))
                    .hint(star_hint)
                    .justify(Align::Center)
                    .size(20.0, 20.0)
                    .radius(5.0)
                    .hover(theme.accent)
                    .on_click(on(move |desk| {
                        desk.toggle_favorite_model(&fav_ag, &fav_id, &fav_lbl);
                    })),
                );
            }
            let mut col = vec![row(top).gap(6.0)];
            if !desc.is_empty() {
                col.push(words(desc, 11.0, theme.muted_foreground).lines(1));
            }
            column(col)
                .name(format!("model {label}"))
                .gap(2.0)
                .pad(6.0, 8.0, 6.0, 8.0)
                .radius(7.0)
                .background_if(is_cur, theme.accent.alpha(0.6))
                .hover(theme.accent)
                .on_click(on(move |desk| {
                    desk.switch_chat_model(&cid, &ag, &pick_id, &pick_label);
                    desk.close_model_picker(&cid);
                }))
        };

        let mut rows: Vec<Element> = Vec::new();

        // Favorite (starred) models section right at the top when not searching.
        if !searching {
            let favs: Vec<&RecentModel> = self
                .favorite_models
                .iter()
                .filter(|f| {
                    providers.contains(&f.agent)
                        && picker
                            .filter_agent
                            .as_deref()
                            .is_none_or(|only| only == f.agent)
                })
                .collect();
            if !favs.is_empty() {
                rows.push(
                    row([
                        icon("star.fill", 10.0, theme.warning),
                        words(
                            self.say("收藏模型", "Favorites"),
                            11.0,
                            theme.muted_foreground,
                        )
                        .medium(),
                    ])
                    .gap(4.0)
                    .pad(2.0, 8.0, 2.0, 8.0),
                );
                for f in favs {
                    let is_cur = f.agent == chat.agent && f.model == picked_id;
                    let cid = chat_id.clone();
                    let ag = f.agent.clone();
                    let mid = f.model.clone();
                    let lbl = f.label.clone();
                    let (u_ag, u_mid, u_lbl) = (f.agent.clone(), f.model.clone(), f.label.clone());
                    let mut top = vec![
                        agents::sign(theme, &f.agent, 13.0),
                        words(&f.label, 12.5, theme.foreground).medium().grow(),
                        words(agents::name(&f.agent), 10.5, theme.muted_foreground),
                    ];
                    if is_cur {
                        top.push(icon("checkmark", 11.0, theme.primary));
                    }
                    top.push(
                        row([icon("star.fill", 11.0, theme.warning)])
                            .name(format!("unstar model {}", f.label))
                            .hint(self.say("取消收藏模型", "Unfavorite model"))
                            .justify(Align::Center)
                            .size(20.0, 20.0)
                            .radius(5.0)
                            .hover(theme.accent)
                            .on_click(on(move |desk| {
                                desk.toggle_favorite_model(&u_ag, &u_mid, &u_lbl);
                            })),
                    );
                    rows.push(
                        row(top)
                            .name(format!("favorite model {}", f.label))
                            .gap(6.0)
                            .pad(5.0, 8.0, 5.0, 8.0)
                            .radius(7.0)
                            .background_if(is_cur, theme.accent.alpha(0.6))
                            .hover(theme.accent)
                            .on_click(on(move |desk| {
                                desk.switch_chat_model(&cid, &ag, &mid, &lbl);
                                desk.close_model_picker(&cid);
                            })),
                    );
                }
                rows.push(line(theme.border).pad_y(2.0));
            }
        }

        // Recent models section when browsing all providers without a search query.
        if !searching && picker.filter_agent.is_none() && multi_provider {
            let recents: Vec<&RecentModel> = self
                .recent_models
                .iter()
                .filter(|r| providers.contains(&r.agent))
                .collect();
            if !recents.is_empty() {
                rows.push(
                    words(self.say("最近使用", "Recent"), 11.0, theme.muted_foreground)
                        .medium()
                        .pad(2.0, 8.0, 2.0, 8.0),
                );
                for r in recents {
                    let is_cur = r.agent == chat.agent && r.model == picked_id;
                    let cid = chat_id.clone();
                    let ag = r.agent.clone();
                    let mid = r.model.clone();
                    let lbl = r.label.clone();
                    let mut top = vec![
                        agents::sign(theme, &r.agent, 13.0),
                        words(&r.label, 12.5, theme.foreground).medium().grow(),
                        words(agents::name(&r.agent), 10.5, theme.muted_foreground),
                    ];
                    if is_cur {
                        top.push(icon("checkmark", 11.0, theme.primary));
                    }
                    rows.push(
                        row(top)
                            .name(format!("recent model {}", r.label))
                            .gap(6.0)
                            .pad(5.0, 8.0, 5.0, 8.0)
                            .radius(7.0)
                            .background_if(is_cur, theme.accent.alpha(0.6))
                            .hover(theme.accent)
                            .on_click(on(move |desk| {
                                desk.switch_chat_model(&cid, &ag, &mid, &lbl);
                                desk.close_model_picker(&cid);
                            })),
                    );
                }
                rows.push(line(theme.border).pad_y(2.0));
            }
        }

        let mut total_matched = 0usize;
        for agent in &visible_providers {
            let models = self.models_for_picker(chat, agent);
            let (primary, legacy) = partition_models(agent, &models);
            let pri_hits: Vec<&Value> = primary
                .into_iter()
                .filter(|m| model_matches_with_agent(agent, m, &picker.query))
                .collect();
            let leg_hits: Vec<&Value> = legacy
                .iter()
                .copied()
                .filter(|m| model_matches_with_agent(agent, m, &picker.query))
                .collect();
            if searching && pri_hits.is_empty() && leg_hits.is_empty() {
                continue;
            }
            if multi_provider {
                let mut hdr = vec![
                    agents::sign(theme, agent, 12.0),
                    words(agents::name(agent), 11.5, theme.muted_foreground)
                        .semibold()
                        .grow(),
                ];
                if agent == &chat.agent {
                    hdr.push(words(
                        self.say("当前", "Current"),
                        10.5,
                        theme.muted_foreground,
                    ));
                }
                rows.push(row(hdr).gap(5.0).pad(6.0, 8.0, 2.0, 8.0));
            }
            if models.is_empty() {
                let loading = picker.listing_agents.contains(agent)
                    || (agent == &chat.agent
                        && chat.options["modelsKnown"] == false
                        && self.model_error(agent).is_none());
                let wait = if loading {
                    self.say("正在加载模型…", "Loading models…")
                } else if self.model_error(agent).is_some() {
                    self.say("获取模型失败，点此重试", "Failed to load models · Retry")
                } else {
                    self.say("使用默认模型", "Use default model")
                };
                if !loading && self.model_error(agent).is_some() {
                    let cid = chat_id.clone();
                    let ag = agent.clone();
                    let err = self.model_error(agent).unwrap_or_default().to_owned();
                    rows.push(
                        column([
                            row([
                                icon("arrow.clockwise", 11.0, theme.muted_foreground),
                                words(wait, 11.5, theme.foreground).grow(),
                            ])
                            .gap(5.0),
                            words(err, 10.5, theme.muted_foreground).lines(2),
                        ])
                        .name(format!("retry models {agent}"))
                        .gap(2.0)
                        .pad(5.0, 8.0, 5.0, 8.0)
                        .radius(7.0)
                        .hover(theme.accent)
                        .on_click(on(move |desk| desk.refresh_provider_models(&cid, &ag))),
                    );
                } else if agent != &chat.agent && !loading {
                    let cid = chat_id.clone();
                    let ag = agent.clone();
                    let lbl = agents::name(agent);
                    rows.push(
                        row([
                            agents::sign(theme, agent, 12.0),
                            words(wait, 12.0, theme.foreground).grow(),
                        ])
                        .name(format!("model {lbl}"))
                        .gap(6.0)
                        .pad(6.0, 8.0, 6.0, 8.0)
                        .radius(7.0)
                        .hover(theme.accent)
                        .on_click(on(move |desk| {
                            desk.switch_chat_model(&cid, &ag, "", &lbl);
                            desk.close_model_picker(&cid);
                        })),
                    );
                    total_matched += 1;
                } else {
                    rows.push(words(wait, 11.5, theme.muted_foreground).pad(4.0, 8.0, 6.0, 8.0));
                }
                continue;
            }
            for m in pri_hits {
                rows.push(make_row(agent, m, false, false));
                total_matched += 1;
            }
            if searching {
                for m in leg_hits {
                    rows.push(make_row(agent, m, true, false));
                    total_matched += 1;
                }
            } else if !legacy.is_empty() {
                let expanded = picker.expanded_legacy.contains(agent);
                let cid_leg = chat_id.clone();
                let ag_leg = agent.clone();
                let label = if expanded {
                    self.say("收起更多模型", "Fewer models").to_owned()
                } else if self.chinese {
                    format!("更多模型 ({})", legacy.len())
                } else {
                    format!("More models ({})", legacy.len())
                };
                let arrow = if expanded {
                    "chevron.up"
                } else {
                    "chevron.down"
                };
                rows.push(
                    row([
                        words(label, 11.5, theme.muted_foreground).grow(),
                        icon(arrow, 10.0, theme.muted_foreground),
                    ])
                    .height(26.0)
                    .pad_x(8.0)
                    .radius(6.0)
                    .hover(theme.accent.alpha(0.5))
                    .on_click(on(move |desk| {
                        if let Some(c) = desk.chats.get_mut(&cid_leg) {
                            if !c.model_picker.expanded_legacy.remove(&ag_leg) {
                                c.model_picker.expanded_legacy.insert(ag_leg.clone());
                            }
                        }
                    })),
                );
                if expanded {
                    for m in &legacy {
                        rows.push(make_row(agent, m, true, false));
                        total_matched += 1;
                    }
                }
            }
        }

        if searching && total_matched == 0 {
            rows.push(
                words(
                    self.say("没有符合搜索条件的模型", "No models match your search."),
                    12.0,
                    theme.muted_foreground,
                )
                .pad(8.0, 8.0, 8.0, 8.0),
            );
        } else if !searching
            && total_matched == 0
            && !picker.listing
            && visible_providers
                .iter()
                .all(|ag| self.models_for_picker(chat, ag).is_empty())
        {
            let cid_retry = chat_id.clone();
            let cid_cfg = chat_id.clone();
            rows.push(
                column([
                    words(
                        self.say(
                            "暂未发现可用模型，请检查智能体 CLI 路径或登录状态。",
                            "No models found yet. Check agent CLI paths or sign-in status.",
                        ),
                        11.5,
                        theme.muted_foreground,
                    )
                    .lines(2),
                    row([
                        button(
                            theme,
                            self.say("重试获取", "Retry"),
                            Kind::Secondary,
                            on(move |desk| desk.list_models(&cid_retry, true)),
                        )
                        .height(26.0),
                        button(
                            theme,
                            self.say("去设置配置智能体", "Configure Agents"),
                            Kind::Primary,
                            on(move |desk| {
                                desk.close_model_picker(&cid_cfg);
                                desk.open_settings(crate::desk::settings::Page::Agents);
                            }),
                        )
                        .height(26.0),
                    ])
                    .gap(6.0),
                ])
                .gap(8.0)
                .pad(8.0, 8.0, 8.0, 8.0),
            );
        }

        parts.push(scroll(rows).up_to(LIST_MAX_H));

        // Effort step bar for the currently active model.
        let efforts = known_model
            .and_then(|m| m["efforts"].as_array())
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        if !efforts.is_empty() {
            parts.push(line(theme.border));
            let mut pills = Vec::new();
            for lvl in efforts {
                let val = lvl["value"].as_str().unwrap_or_default().to_owned();
                let is_it = val == effort;
                let title = effort_name(self, &val);
                let cid = chat_id.clone();
                pills.push(
                    row([words(
                        title,
                        11.5,
                        if is_it {
                            theme.primary_foreground
                        } else {
                            theme.foreground
                        },
                    )
                    .medium()])
                    .justify(Align::Center)
                    .height(24.0)
                    .pad_x(8.0)
                    .radius(6.0)
                    .grow()
                    .background(if is_it {
                        theme.primary
                    } else {
                        theme.muted.alpha(0.6)
                    })
                    .hover(if is_it { theme.primary } else { theme.accent })
                    .on_click(on(move |desk| desk.set_chat_option(&cid, "effort", &val))),
                );
            }
            parts.push(
                column([
                    words(self.say("推理强度", "Effort"), 11.0, theme.muted_foreground),
                    row(pills).gap(4.0),
                ])
                .gap(5.0),
            );
        }

        // Fast mode switch
        if known_model.is_some_and(|m| m["supportsFastMode"] == true) {
            let cid = chat_id.clone();
            let to = if fast { "false" } else { "true" };
            parts.push(line(theme.border));
            parts.push(
                row([
                    icon(
                        "bolt.fill",
                        12.0,
                        if fast {
                            theme.warning
                        } else {
                            theme.muted_foreground
                        },
                    ),
                    words(self.say("快速模式", "Fast mode"), 12.5, theme.foreground).grow(),
                    switch(Switch {
                        on: fast,
                        enabled: true,
                        changed: Some(hears(move |desk: &mut Self, _| {
                            desk.set_chat_option(&cid, "fastMode", to);
                        })),
                    }),
                ])
                .gap(6.0)
                .height(26.0),
            );
        }

        let panel = column(parts)
            .name("model picker")
            .key("model picker")
            .gap(8.0)
            .width(POPOVER_W)
            .padding(10.0)
            .radius(12.0)
            .border(theme.border)
            .background(theme.popover)
            .shadow()
            .on_click(on(|_| {}));

        let (bx, by, bw, _) = self.tree.frame("composer box").unwrap_or((
            self.size.width / 2.0 - 200.0,
            self.size.height - 140.0,
            400.0,
            100.0,
        ));
        let left =
            (bx + bw - POPOVER_W).clamp(12.0, (self.size.width - POPOVER_W - 12.0).max(12.0));
        let bottom = (self.size.height - by + 6.0).max(16.0);
        let cid_away = chat_id.clone();
        Some(
            column([panel.place(None, None, Some(bottom), Some(left))])
                .key("model picker backdrop")
                .cover()
                .on_click(on(move |desk| desk.close_model_picker(&cid_away))),
        )
    }
}

fn record_model_label(labels: &mut HashMap<String, String>, agent: &str, m: &Value) {
    let Some(id) = m["id"].as_str().filter(|s| !s.is_empty()) else {
        return;
    };
    let label = m["label"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or(id)
        .to_owned();
    labels.insert(format!("{agent}::{id}"), label.clone());
    labels.entry(id.to_owned()).or_insert_with(|| label.clone());
    if let Some(resolved) = m["resolvedModel"].as_str().filter(|s| !s.is_empty()) {
        labels.insert(format!("{agent}::{resolved}"), label.clone());
        labels.entry(resolved.to_owned()).or_insert(label);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn folds_legacy_claude_and_codex_models() {
        let claude = vec![
            json!({ "id": "claude-sonnet-4-6", "label": "Sonnet 4.6" }),
            json!({ "id": "claude-sonnet-4-5-20250929", "label": "Sonnet 4.5" }),
            json!({ "id": "claude-3-7-sonnet-20250219", "label": "Sonnet 3.7" }),
            json!({ "id": "claude-opus-4-6[1m]", "label": "Opus 4.6 1M" }),
        ];
        let (pri, leg) = partition_models("claude", &claude);
        assert_eq!(pri.len(), 2);
        assert_eq!(leg.len(), 2);

        let codex = vec![
            json!({ "id": "gpt-5.4", "label": "GPT-5.4" }),
            json!({ "id": "gpt-5.2", "label": "GPT-5.2" }),
            json!({ "id": "gpt-4.1", "label": "GPT-4.1" }),
        ];
        let (pri, leg) = partition_models("codex", &codex);
        assert_eq!(pri.len(), 1);
        assert_eq!(leg.len(), 2);

        assert!(model_matches(&claude[1], "sonnet 4.5"));
        assert!(!model_matches(&claude[1], "opus"));
        assert!(model_matches_with_agent("codex", &codex[0], "codex 5.4"));
        assert!(model_matches_with_agent(
            "antigravity",
            &json!({ "id": "gemini-neon", "label": "Gemini Neon" }),
            "antigravity neon"
        ));
    }

    #[test]
    fn round_trips_recent_models() {
        let rec = RecentModel {
            agent: "codex".into(),
            model: "gpt-5.4".into(),
            label: "GPT-5.4".into(),
        };
        assert_eq!(RecentModel::read(&rec.write()), Some(rec));
        assert!(RecentModel::read(&json!({ "agent": "", "model": "x" })).is_none());
    }
}
