//! Custom model providers settings page ("模型"): add, edit, scan, verify, pin models, and
//! one-click bind any OpenAI-compatible or Anthropic-native API provider to any agent.

use gugugaga_kit::element::*;
use gugugaga_kit::menu::Item;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::backend::model_providers::BINDABLE_AGENTS;
use crate::backend::now;
use crate::desk::agents::{name, sign};
use crate::desk::parts::*;
use crate::desk::Desk;

/// Built-in templates for quick-adding popular providers (no secrets embedded).
const PRESETS: [(&str, &str, &str, &str); 6] = [
    (
        "智谱 GLM",
        "Zhipu GLM",
        "openai",
        "https://open.bigmodel.cn/api/coding/paas/v4",
    ),
    (
        "OpenAI 兼容",
        "OpenAI Compatible",
        "openai",
        "https://api.openai.com/v1",
    ),
    (
        "Anthropic 原生",
        "Anthropic Native",
        "anthropic",
        "https://api.anthropic.com",
    ),
    (
        "DeepSeek",
        "DeepSeek",
        "openai",
        "https://api.deepseek.com/v1",
    ),
    (
        "OpenRouter",
        "OpenRouter",
        "openai",
        "https://openrouter.ai/api/v1",
    ),
    (
        "Moonshot / Kimi",
        "Moonshot / Kimi",
        "openai",
        "https://api.moonshot.cn/v1",
    ),
];

#[derive(Clone, Default)]
pub struct ProviderDraft {
    /// `None` when creating a new provider; `Some(id)` when editing an existing one.
    pub id: Option<String>,
    pub name: String,
    pub protocol: String,
    pub base_url: String,
    pub api_key: String,
    pub has_saved_key: bool,
    pub key_mask: String,
    pub pinned_models: Vec<String>,
    pub new_model_input: String,
    pub model_filter: String,
    pub error: Option<String>,
    pub saving: bool,
}

#[derive(Default)]
pub struct ModelsState {
    pub providers: Vec<Value>,
    pub bindings: HashMap<String, String>,
    pub loaded: bool,
    pub draft: Option<ProviderDraft>,
    pub scanning: HashSet<String>,
    pub verifying: HashSet<String>,
    pub banner: Option<(String, bool)>,
    /// The always-visible quick scan form used by the reference model page.
    pub quick_url: String,
    pub quick_key: String,
    pub quick_protocol: String,
    pub local_models: Vec<Value>,
    pub local_loading: bool,
}

impl ModelsState {
    pub fn apply_snapshot(&mut self, snap: &Value) {
        if let Some(list) = snap["providers"].as_array() {
            self.providers = list.clone();
            self.loaded = true;
        }
        if let Some(map) = snap["bindings"].as_object() {
            self.bindings.clear();
            for (k, v) in map {
                if let Some(pid) = v.as_str().filter(|s| !s.is_empty()) {
                    self.bindings.insert(k.clone(), pid.to_owned());
                }
            }
        }
    }

    pub fn provider_name(&self, id: &str) -> Option<&str> {
        self.providers
            .iter()
            .find(|p| p["id"].as_str() == Some(id))
            .and_then(|p| p["name"].as_str())
    }

    pub fn bound_provider_name(&self, agent: &str) -> Option<&str> {
        let pid = self.bindings.get(agent)?;
        self.provider_name(pid)
    }
}

fn verified_ago(chinese: bool, ts: u64) -> String {
    let diff_ms = now().saturating_sub(ts);
    let mins = diff_ms / 60_000;
    let hours = mins / 60;
    let days = hours / 24;
    if chinese {
        if days > 0 {
            format!("{days}d前校验")
        } else if hours > 0 {
            format!("{hours}h前校验")
        } else if mins > 0 {
            format!("{mins}m前校验")
        } else {
            "刚刚校验".into()
        }
    } else if days > 0 {
        format!("verified {days}d ago")
    } else if hours > 0 {
        format!("verified {hours}h ago")
    } else if mins > 0 {
        format!("verified {mins}m ago")
    } else {
        "verified just now".into()
    }
}

/// Compact agent display name matching the 1:1 provider binding pills.
pub(super) fn bind_agent_label(agent: &str) -> String {
    match agent {
        "claude" => "Claude Code".into(),
        "codex" => "Codex".into(),
        "opencode" => "OpenCode".into(),
        "kimi" => "Kimi Code".into(),
        "dsh" => "DSH".into(),
        "pi" => "Pi".into(),
        "qwen-code" => "Qwen Code".into(),
        "zcode" => "ZCode".into(),
        other => name(other),
    }
}

fn provider_badge_visual(provider: &Value, theme: &gugugaga_kit::theme::Theme) -> Element {
    let title = provider["name"].as_str().unwrap_or_default().to_lowercase();
    let url = provider["baseUrl"]
        .as_str()
        .unwrap_or_default()
        .to_lowercase();
    let proto = provider["protocol"].as_str().unwrap_or("openai");
    let (glyph, tint, is_symbol) =
        if title.contains("glm") || title.contains("智谱") || url.contains("bigmodel.cn") {
            ("circle.circle", theme.info, true)
        } else if proto == "anthropic" || title.contains("claude") || url.contains("anthropic") {
            ("A\\", theme.foreground, false)
        } else if title.contains("deepseek") || url.contains("deepseek") {
            ("DS", theme.info, false)
        } else {
            ("arrow.right.square", theme.foreground, true)
        };
    let inner = if is_symbol {
        icon(glyph, 17.0, tint)
    } else {
        words(glyph, 13.5, tint).semibold()
    };
    row([inner])
        .size(36.0, 36.0)
        .justify(Align::Center)
        .radius(9.0)
        .background(theme.background)
        .border(theme.border)
}

impl Desk {
    pub(in crate::desk) fn load_model_providers(&mut self) {
        self.client
            .ask("modelProviders:list", vec![], |desk, told| {
                if let Ok(snap) = told {
                    desk.settings_view.models.apply_snapshot(&snap);
                }
            });
    }

    pub(in crate::desk) fn hear_model_providers_changed(&mut self, snap: &Value) {
        let previous: Vec<String> = self.settings_view.models.bindings.keys().cloned().collect();
        self.settings_view.models.apply_snapshot(snap);
        let mut affected: HashSet<String> = previous.into_iter().collect();
        for ag in self.settings_view.models.bindings.keys() {
            affected.insert(ag.clone());
        }
        for ag in affected {
            if self.has_models(&ag) {
                self.reload_models(&ag);
            }
        }
    }

    pub(in crate::desk) fn bind_agent_to_provider(
        &mut self,
        agent: &str,
        provider_id: Option<&str>,
    ) {
        let ag = agent.to_owned();
        let pid = provider_id.map(ToOwned::to_owned);
        self.client.ask(
            "modelProviders:bind",
            vec![json!({ "agent": ag, "providerId": pid })],
            move |desk, told| {
                if let Ok(snap) = told {
                    desk.settings_view.models.apply_snapshot(&snap);
                    if desk.has_models(&ag) {
                        desk.reload_models(&ag);
                    }
                }
            },
        );
    }

    fn begin_new_provider(&mut self, name: &str, protocol: &str, base_url: &str) {
        self.settings_view.models.banner = None;
        self.settings_view.models.draft = Some(ProviderDraft {
            id: None,
            name: name.to_owned(),
            protocol: protocol.to_owned(),
            base_url: base_url.to_owned(),
            ..ProviderDraft::default()
        });
    }

    fn set_quick_provider(&mut self, protocol: &str, base_url: &str) {
        self.settings_view.models.quick_protocol = protocol.to_owned();
        self.settings_view.models.quick_url = base_url.to_owned();
        self.settings_view.models.quick_key.clear();
        self.settings_view.models.banner = None;
    }

    fn scan_quick_provider(&mut self) {
        let url = self.settings_view.models.quick_url.trim().to_owned();
        let key = self.settings_view.models.quick_key.trim().to_owned();
        let protocol = self.settings_view.models.quick_protocol.clone();
        if url.is_empty() || key.is_empty() {
            self.settings_view.models.banner = Some((
                self.say(
                    "请先填写接口地址和 API Key",
                    "Enter the endpoint and API key first",
                )
                .to_owned(),
                true,
            ));
            return;
        }
        let name = url
            .split("://")
            .nth(1)
            .and_then(|it| it.split('/').next())
            .filter(|it| !it.is_empty())
            .unwrap_or("Custom Provider")
            .to_owned();
        self.client.ask(
            "modelProviders:save",
            vec![json!({
                "name": name,
                "protocol": protocol,
                "baseUrl": url,
                "apiKey": key,
                "pinnedModels": []
            })],
            |desk, told| match told {
                Ok(res) => {
                    desk.settings_view.models.quick_key.clear();
                    desk.settings_view.models.apply_snapshot(&res["snapshot"]);
                    if let Some(id) = res["id"].as_str() {
                        let id = id.to_owned();
                        desk.scan_provider(&id);
                    }
                }
                Err(error) => {
                    desk.settings_view.models.banner = Some((error, true));
                }
            },
        );
    }

    fn begin_edit_provider(&mut self, provider: &Value) {
        self.settings_view.models.banner = None;
        let pinned: Vec<String> = provider["pinnedModels"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(ToOwned::to_owned)
            .collect();
        self.settings_view.models.draft = Some(ProviderDraft {
            id: provider["id"].as_str().map(ToOwned::to_owned),
            name: provider["name"].as_str().unwrap_or_default().to_owned(),
            protocol: provider["protocol"].as_str().unwrap_or("openai").to_owned(),
            base_url: provider["baseUrl"].as_str().unwrap_or_default().to_owned(),
            api_key: String::new(),
            has_saved_key: provider["hasKey"] == true,
            key_mask: provider["keyMask"].as_str().unwrap_or_default().to_owned(),
            pinned_models: pinned,
            new_model_input: String::new(),
            model_filter: String::new(),
            error: None,
            saving: false,
        });
    }

    fn save_provider_draft(&mut self) {
        let Some(mut draft) = self.settings_view.models.draft.clone() else {
            return;
        };
        let name = draft.name.trim().to_owned();
        let base_url = draft.base_url.trim().trim_end_matches('/').to_owned();
        if name.is_empty() {
            draft.error = Some(
                self.say("请填写模型接口名称", "Please enter a provider name")
                    .to_owned(),
            );
            self.settings_view.models.draft = Some(draft);
            return;
        }
        if !base_url.starts_with("http://") && !base_url.starts_with("https://") {
            draft.error = Some(
                self.say(
                    "Base URL 需要以 http:// 或 https:// 开头",
                    "Base URL must start with http:// or https://",
                )
                .to_owned(),
            );
            self.settings_view.models.draft = Some(draft);
            return;
        }
        // If user typed a model ID without clicking "+", include it cleanly on save.
        let pending_model = draft.new_model_input.trim().to_owned();
        if !pending_model.is_empty() && !draft.pinned_models.contains(&pending_model) {
            draft.pinned_models.push(pending_model);
        }
        let payload = json!({
            "id": draft.id,
            "name": name,
            "protocol": draft.protocol,
            "baseUrl": base_url,
            "apiKey": draft.api_key,
            "pinnedModels": draft.pinned_models,
        });
        if let Some(d) = self.settings_view.models.draft.as_mut() {
            d.saving = true;
            d.error = None;
        }
        self.client.ask(
            "modelProviders:save",
            vec![payload],
            |desk, told| match told {
                Ok(res) => {
                    desk.settings_view.models.apply_snapshot(&res["snapshot"]);
                    desk.settings_view.models.draft = None;
                    desk.settings_view.models.banner = Some((
                        desk.say("已保存模型接口", "Model provider saved")
                            .to_owned(),
                        false,
                    ));
                }
                Err(err) => {
                    if let Some(d) = desk.settings_view.models.draft.as_mut() {
                        d.saving = false;
                        d.error = Some(err);
                    }
                }
            },
        );
    }

    fn delete_provider(&mut self, id: &str) {
        let pid = id.to_owned();
        self.client.ask(
            "modelProviders:delete",
            vec![json!({ "id": pid })],
            |desk, told| {
                if let Ok(snap) = told {
                    desk.settings_view.models.apply_snapshot(&snap);
                    desk.settings_view.models.draft = None;
                }
            },
        );
    }

    fn scan_provider(&mut self, id: &str) {
        let pid = id.to_owned();
        self.settings_view.models.scanning.insert(pid.clone());
        self.settings_view.models.banner = None;
        self.client.ask(
            "modelProviders:scan",
            vec![json!({ "providerId": pid.clone() })],
            move |desk, told| {
                desk.settings_view.models.scanning.remove(&pid);
                if let Ok(res) = told {
                    desk.settings_view.models.apply_snapshot(&res["snapshot"]);
                    if res["ok"] == true {
                        let count = res["count"].as_u64().unwrap_or(0);
                        let msg = if desk.chinese {
                            format!("扫描完成，发现 {count} 个可用模型")
                        } else {
                            format!("Scan complete: {count} models available")
                        };
                        desk.settings_view.models.banner = Some((msg, false));
                    } else if let Some(err) = res["error"].as_str() {
                        let msg = if desk.chinese {
                            format!("扫描失败：{err}")
                        } else {
                            format!("Scan failed: {err}")
                        };
                        desk.settings_view.models.banner = Some((msg, true));
                    }
                }
            },
        );
    }

    fn verify_provider(&mut self, id: &str) {
        let pid = id.to_owned();
        self.settings_view.models.verifying.insert(pid.clone());
        self.settings_view.models.banner = None;
        self.client.ask(
            "modelProviders:verify",
            vec![json!({ "providerId": pid.clone() })],
            move |desk, told| {
                desk.settings_view.models.verifying.remove(&pid);
                if let Ok(res) = told {
                    desk.settings_view.models.apply_snapshot(&res["snapshot"]);
                    if res["ok"] == true {
                        desk.settings_view.models.banner = Some((
                            desk.say("接口校验通过", "Provider verified successfully")
                                .to_owned(),
                            false,
                        ));
                    } else if let Some(err) = res["error"].as_str() {
                        let msg = if desk.chinese {
                            format!("校验失败：{err}")
                        } else {
                            format!("Verification failed: {err}")
                        };
                        desk.settings_view.models.banner = Some((msg, true));
                    }
                }
            },
        );
    }

    fn import_providers_from_codex(&mut self) {
        self.client.ask(
            "modelProviders:importFromCodex",
            vec![],
            |desk, told| match told {
                Ok(res) => {
                    desk.settings_view.models.apply_snapshot(&res["snapshot"]);
                    let added = res["added"].as_u64().unwrap_or(0);
                    let msg = if desk.chinese {
                        if added > 0 {
                            format!("已从 ~/.codex/config.toml 导入 {added} 个接口")
                        } else {
                            "没有新的自定义接口需要导入".into()
                        }
                    } else if added > 0 {
                        format!("Imported {added} provider(s) from ~/.codex/config.toml")
                    } else {
                        "No new custom providers to import".into()
                    };
                    desk.settings_view.models.banner = Some((msg, false));
                }
                Err(err) => {
                    desk.settings_view.models.banner = Some((err, true));
                }
            },
        );
    }

    fn import_existing_model_configs(&mut self) {
        self.client.ask(
            "modelProviders:importExistingConfigs",
            vec![],
            |desk, told| match told {
                Ok(res) => {
                    desk.settings_view.models.apply_snapshot(&res["snapshot"]);
                    let added = res["added"].as_u64().unwrap_or(0);
                    desk.settings_view.models.banner = Some((
                        if desk.chinese {
                            format!("已导入 {added} 个已有模型配置")
                        } else {
                            format!("Imported {added} existing model configuration(s)")
                        },
                        false,
                    ));
                }
                Err(error) => desk.settings_view.models.banner = Some((error, true)),
            },
        );
    }

    fn export_model_package(&mut self) {
        self.client.ask(
            "modelProviders:exportPackage",
            vec![],
            |desk, told| match told {
                Ok(res) => {
                    let path = res["path"].as_str().unwrap_or_default();
                    desk.settings_view.models.banner = Some((
                        if desk.chinese {
                            format!("配置包已导出：{path}")
                        } else {
                            format!("Configuration package exported to {path}")
                        },
                        false,
                    ));
                }
                Err(error) => desk.settings_view.models.banner = Some((error, true)),
            },
        );
    }

    fn import_model_package(&mut self) {
        self.client.ask("shell:pickFile", vec![], |desk, chosen| {
            let Some(path) = chosen
                .ok()
                .and_then(|value| value.as_str().map(ToOwned::to_owned))
                .filter(|path| !path.is_empty())
            else {
                return;
            };
            desk.client.ask(
                "modelProviders:importPackage",
                vec![json!({ "path": path })],
                |desk, told| match told {
                    Ok(res) => {
                        desk.settings_view.models.apply_snapshot(&res["snapshot"]);
                        let added = res["added"].as_u64().unwrap_or(0);
                        desk.settings_view.models.banner = Some((
                            if desk.chinese {
                                format!("已导入 {added} 个模型接口")
                            } else {
                                format!("Imported {added} model provider(s)")
                            },
                            false,
                        ));
                    }
                    Err(error) => desk.settings_view.models.banner = Some((error, true)),
                },
            );
        });
    }

    fn scan_local_models(&mut self) {
        self.settings_view.models.local_loading = true;
        self.client
            .ask("modelProviders:scanLocal", vec![], |desk, told| {
                desk.settings_view.models.local_loading = false;
                match told {
                    Ok(value) => {
                        desk.settings_view.models.local_models =
                            value["local"].as_array().cloned().unwrap_or_default();
                    }
                    Err(error) => desk.settings_view.models.banner = Some((error, true)),
                }
            });
    }

    pub(super) fn model_provider_parts(&self) -> Vec<Element> {
        let theme = &self.theme;
        let own = &self.settings_view.models;
        let mut parts: Vec<Element> = Vec::new();

        // Top action bar: "已接入 N" on left, "+ 添加接口" & preset menu on right.
        let preset_menu = menu(|desk| {
            let mut items: Vec<Item> = PRESETS
                .iter()
                .map(|(zh, en, proto, url)| {
                    let title = desk.say(zh, en).to_owned();
                    let p = (*proto).to_owned();
                    let u = (*url).to_owned();
                    let label = format!("{title}  ({u})");
                    item(label, move |desk| desk.set_quick_provider(&p, &u)).into()
                })
                .collect();
            items.push(Item::Line);
            items.push(
                item(
                    desk.say(
                        "从 ~/.codex/config.toml 导入",
                        "Import from ~/.codex/config.toml",
                    ),
                    Self::import_providers_from_codex,
                )
                .into(),
            );
            items
        });
        let preset_btn = chooser(
            theme,
            self.say("快捷预设", "Presets"),
            vec![words(
                self.say("快捷预设", "Presets"),
                12.5,
                theme.foreground,
            )],
            preset_menu,
        );
        let add_btn = button(
            theme,
            self.say("+ 添加接口", "+ Add Provider"),
            Kind::Primary,
            on(|desk| desk.begin_new_provider("", "openai", "")),
        );

        let mut quick_url = typed(
            theme,
            &own.quick_url,
            self.say("https://api.example.com/v1", "https://api.example.com/v1"),
        );
        quick_url.changed = Some(hears(|desk: &mut Self, next: String| {
            desk.settings_view.models.quick_url = next;
        }));
        let mut quick_key = typed(theme, &own.quick_key, self.say("sk-…", "sk-…"));
        quick_key.secret = true;
        quick_key.changed = Some(hears(|desk: &mut Self, next: String| {
            desk.settings_view.models.quick_key = next;
        }));
        let scan = button(
            theme,
            self.say("扫描", "Scan"),
            Kind::Primary,
            on(Self::scan_quick_provider),
        );
        let preset_chips: Vec<Element> = PRESETS
            .iter()
            .map(|(zh, en, protocol, url)| {
                let title = self.say(zh, en).to_owned();
                let protocol = (*protocol).to_owned();
                let url = (*url).to_owned();
                row([words(title.clone(), 11.5, theme.foreground).medium()])
                    .name(format!("provider preset {title}"))
                    .height(26.0)
                    .pad_x(9.0)
                    .radius(7.0)
                    .background(theme.muted.alpha(0.7))
                    .border(theme.border)
                    .hover(theme.accent)
                    .on_click(on(move |desk| desk.set_quick_provider(&protocol, &url)))
            })
            .collect();
        parts.push(
            column([
                words(
                    self.say("模型供应商", "Model Provider"),
                    13.5,
                    theme.foreground,
                )
                .semibold(),
                words(
                    self.say(
                        "填地址和 API key，扫描出能用的模型",
                        "Enter an endpoint and API key to discover available models",
                    ),
                    11.5,
                    theme.muted_foreground,
                ),
                row([
                    boxed(theme, field(quick_url).name("quick provider url")).grow(),
                    boxed(theme, field(quick_key).name("quick provider api key")).grow(),
                    scan,
                ])
                .gap(8.0),
                row(preset_chips).gap(6.0).wrap(),
            ])
            .gap(8.0)
            .pad(14.0, 16.0, 14.0, 16.0)
            .radius(12.0)
            .border(theme.border)
            .background(theme.card),
        );

        let local_title = self.say("本机模型", "Local Models");
        let local_refresh = if own.local_loading {
            row([spinner(12.0)]).size(28.0, 28.0).justify(Align::Center)
        } else {
            button(
                theme,
                self.say("刷新", "Refresh"),
                Kind::Secondary,
                on(Self::scan_local_models),
            )
        };
        let mut local_rows = Vec::new();
        for local in &own.local_models {
            let name = local["name"].as_str().unwrap_or_default();
            let base = local["baseUrl"].as_str().unwrap_or_default();
            let available = local["available"] == true;
            let models = local["models"].as_array().map_or(0, Vec::len);
            let detail = if available {
                if self.chinese {
                    format!("{base} · 可用 {models} 个模型")
                } else {
                    format!("{base} · {models} models available")
                }
            } else {
                self.say("未运行或未安装", "Not running or not installed")
                    .to_owned()
            };
            local_rows.push(
                row([
                    words(name, 12.5, theme.foreground).medium(),
                    words(
                        detail,
                        11.5,
                        if available {
                            theme.success
                        } else {
                            theme.muted_foreground
                        },
                    )
                    .grow(),
                ])
                .gap(8.0)
                .height(32.0),
            );
        }
        if local_rows.is_empty() {
            local_rows.push(words(
                self.say(
                    "点击刷新检测 Ollama 和 mlx-lm",
                    "Refresh to detect Ollama and mlx-lm",
                ),
                11.5,
                theme.muted_foreground,
            ));
        }
        parts.push(
            column([
                row([
                    words(local_title, 13.5, theme.foreground).semibold().grow(),
                    local_refresh,
                ]),
                words(
                    self.say(
                        "本机运行的开源模型服务会出现在这里。",
                        "Local open-source model services appear here when running.",
                    ),
                    11.5,
                    theme.muted_foreground,
                ),
                column(local_rows).gap(4.0),
            ])
            .gap(7.0)
            .pad(14.0, 16.0, 14.0, 16.0)
            .radius(12.0)
            .border(theme.border)
            .background(theme.card),
        );
        let count_title = if self.chinese {
            format!("已接入  {}", own.providers.len())
        } else {
            format!("Connected  {}", own.providers.len())
        };
        parts.push(
            row([
                words(count_title, 13.0, theme.foreground).semibold().grow(),
                preset_btn,
                add_btn,
            ])
            .gap(8.0),
        );

        if let Some((ref msg, is_err)) = own.banner {
            let color = if is_err {
                theme.destructive
            } else {
                theme.success
            };
            parts.push(
                row([
                    icon(
                        if is_err {
                            "exclamationmark.circle"
                        } else {
                            "checkmark.circle"
                        },
                        13.0,
                        color,
                    ),
                    words(msg, 12.0, color).lines(2).grow(),
                    symbol(
                        theme,
                        "xmark",
                        self.say("关闭", "Dismiss"),
                        on(|desk| desk.settings_view.models.banner = None),
                    )
                    .size(20.0, 20.0),
                ])
                .gap(8.0)
                .pad(8.0, 12.0, 8.0, 12.0)
                .radius(8.0)
                .background(color.alpha(0.09))
                .border(color.alpha(0.35)),
            );
        }

        // Inline add-new-provider form (when creating a brand new provider).
        if let Some(draft) = own.draft.as_ref().filter(|d| d.id.is_none()) {
            parts.push(self.provider_editor_card(draft, None));
        }

        if own.providers.is_empty() && own.draft.is_none() {
            let empty_card = column([
                words(
                    self.say("尚未接入自定义模型接口", "No custom model providers connected yet"),
                    13.5,
                    theme.foreground,
                )
                .medium(),
                words(
                    self.say(
                        "支持接入任意 OpenAI 兼容或 Anthropic 原生中转/厂商 API，扫描模型后一键绑定到 Claude Code、Codex、OpenCode、Kimi Code 等智能体。",
                        "Connect any OpenAI-compatible or Anthropic-native API endpoint, scan its models, and bind it to Claude Code, Codex, OpenCode, Kimi Code, and more in one click.",
                    ),
                    12.0,
                    theme.muted_foreground,
                )
                .lines(3),
            ])
            .gap(6.0)
            .pad(18.0, 18.0, 18.0, 18.0)
            .radius(12.0)
            .border(theme.border)
            .background(theme.card);
            parts.push(empty_card);
        }

        for provider in &own.providers {
            let pid = provider["id"].as_str().unwrap_or_default();
            if let Some(draft) = own.draft.as_ref().filter(|d| d.id.as_deref() == Some(pid)) {
                parts.push(self.provider_editor_card(draft, Some(provider)));
            } else {
                parts.push(self.provider_card(provider));
            }
        }

        // Agent-facing model list below the provider cards: the unified catalogue that shows every
        // fast way to see which pinned models are actually available without reopening a provider.
        let mut your_models = Vec::new();
        for provider in &own.providers {
            let provider_name = provider["name"].as_str().unwrap_or_default().to_owned();
            let snapshot = provider.clone();
            for model in provider["pinnedModels"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                let model_id = model.to_owned();
                let model_title = model_id.clone();
                let provider_title = provider_name.clone();
                let edit = snapshot.clone();
                your_models.push(
                    row([
                        words(model_title, 12.5, theme.foreground).medium(),
                        words(self.say("经由", "via"), 11.0, theme.muted_foreground),
                        words(provider_title, 11.5, theme.info).shrink(),
                    ])
                    .name(format!("model {model_id}"))
                    .gap(6.0)
                    .height(30.0)
                    .pad_x(10.0)
                    .radius(7.0)
                    .border(theme.border)
                    .hover(theme.accent)
                    .on_click(on(move |desk| desk.begin_edit_provider(&edit))),
                );
            }
        }
        if !your_models.is_empty() {
            parts.push(
                column([
                    words(self.say("你的模型", "Your Models"), 13.5, theme.foreground).semibold(),
                    words(
                        self.say(
                            "从已接入的接口固定的模型，点击可回到接口编辑。",
                            "Pinned models from connected providers. Click one to edit its provider.",
                        ),
                        11.5,
                        theme.muted_foreground,
                    ),
                    row(your_models).gap(6.0).wrap(),
                ])
                .gap(7.0)
                .pad(14.0, 16.0, 14.0, 16.0)
                .radius(12.0)
                .border(theme.border)
                .background(theme.card),
            );
        }

        // Importing an existing provider setup is a real path in the reference UI. Keep the
        // actions explicit here instead of presenting placeholder local gateways.
        parts.push(
            column([
                words(self.say("其他方式", "Other Ways"), 13.5, theme.foreground).semibold(),
                row([
                    button(
                        theme,
                        self.say("导入已有配置", "Import Existing Config"),
                        Kind::Secondary,
                        on(Self::import_existing_model_configs),
                    ),
                    button(
                        theme,
                        self.say("自定义端点", "Custom Endpoint"),
                        Kind::Secondary,
                        on(|desk| desk.begin_new_provider("", "openai", "")),
                    ),
                    button(
                        theme,
                        self.say("导出配置包", "Export Package"),
                        Kind::Secondary,
                        on(Self::export_model_package),
                    ),
                    button(
                        theme,
                        self.say("导入配置包", "Import Package"),
                        Kind::Secondary,
                        on(Self::import_model_package),
                    ),
                ])
                .gap(8.0),
            ])
            .gap(8.0)
            .pad(14.0, 16.0, 14.0, 16.0)
            .radius(12.0)
            .border(theme.border)
            .background(theme.card),
        );

        parts
    }

    fn provider_card(&self, provider: &Value) -> Element {
        let theme = &self.theme;
        let own = &self.settings_view.models;
        let pid = provider["id"].as_str().unwrap_or_default().to_owned();
        let title = provider["name"].as_str().unwrap_or_default();
        let proto = provider["protocol"].as_str().unwrap_or("openai");
        let proto_label = if proto == "anthropic" {
            self.say("Anthropic 原生", "Anthropic Native")
        } else {
            self.say("OpenAI 兼容", "OpenAI Compatible")
        };
        let base_url = provider["baseUrl"].as_str().unwrap_or_default();
        let verified_str = match (
            provider["verifiedAt"].as_u64(),
            provider["verifyOk"].as_bool(),
        ) {
            (Some(ts), Some(true)) => verified_ago(self.chinese, ts),
            (Some(_), Some(false)) => self.say("校验失败", "Verify failed").to_owned(),
            _ => self.say("未校验", "Not verified").to_owned(),
        };
        let subtitle = format!("{base_url}  ·  {verified_str}");
        let endpoint_note = provider["capabilities"].as_object().map(|caps| {
            let label = |key: &str, name: &str| {
                caps.get(key)
                    .and_then(Value::as_bool)
                    .map(|ok| format!("{name} {}", if ok { "✓" } else { "✗" }))
                    .unwrap_or_else(|| format!("{name} –"))
            };
            [
                label("chatCompletions", "chat/completions"),
                label("responses", "responses"),
                label("messages", "messages"),
            ]
            .join("  |  ")
        });

        let avail = provider["availableModels"].as_array();
        let avail_count = avail.map_or(0, Vec::len);
        let pinned: Vec<String> = provider["pinnedModels"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(ToOwned::to_owned)
            .collect();
        let model_count = if avail_count > 0 {
            avail_count
        } else {
            pinned.len()
        };

        let (dot_color, status_text) = if provider["verifyOk"] == false {
            (theme.destructive, self.say("校验失败", "Failed").to_owned())
        } else if model_count > 0 {
            let txt = if self.chinese {
                format!("可用 {model_count} 个模型")
            } else {
                format!("{model_count} models")
            };
            (theme.success, txt)
        } else {
            (
                theme.muted_foreground,
                self.say("未扫描", "Not scanned").to_owned(),
            )
        };
        let status_indicator = row([
            row([]).size(7.0, 7.0).radius(3.5).background(dot_color),
            words(status_text, 12.0, dot_color).medium(),
        ])
        .gap(5.0);

        let is_scanning = own.scanning.contains(&pid);
        let is_verifying = own.verifying.contains(&pid);
        let scan_id = pid.clone();
        let scan_btn = if is_scanning {
            row([
                spinner(12.0),
                words(self.say("扫描中", "Scanning"), 12.0, theme.muted_foreground),
            ])
            .gap(5.0)
            .height(28.0)
            .pad_x(10.0)
            .radius(7.0)
            .border(theme.border)
        } else {
            row([
                icon("arrow.clockwise", 11.5, theme.foreground),
                words(self.say("扫描", "Scan"), 12.0, theme.foreground).medium(),
            ])
            .name(format!("scan provider {title}"))
            .gap(5.0)
            .height(28.0)
            .pad_x(10.0)
            .radius(7.0)
            .background(theme.background)
            .border(theme.border)
            .hover(theme.accent)
            .on_click(on(move |desk| desk.scan_provider(&scan_id)))
        };

        let verify_id = pid.clone();
        let verify_btn = if is_verifying {
            row([spinner(12.0)])
                .height(28.0)
                .pad_x(10.0)
                .justify(Align::Center)
                .radius(7.0)
        } else {
            row([words(self.say("校验", "Verify"), 12.0, theme.foreground).medium()])
                .name(format!("verify provider {title}"))
                .height(28.0)
                .pad_x(10.0)
                .radius(7.0)
                .hover(theme.accent)
                .on_click(on(move |desk| desk.verify_provider(&verify_id)))
        };

        let edit_snap = provider.clone();
        let edit_btn = row([words(self.say("编辑", "Edit"), 12.0, theme.foreground).medium()])
            .name(format!("edit provider {title}"))
            .height(28.0)
            .pad_x(10.0)
            .radius(7.0)
            .hover(theme.accent)
            .on_click(on(move |desk| desk.begin_edit_provider(&edit_snap)));

        let header = row([
            provider_badge_visual(provider, theme),
            column([
                row([
                    words(title, 14.0, theme.foreground).semibold(),
                    row([words(proto_label, 11.0, theme.muted_foreground).medium()])
                        .height(20.0)
                        .pad_x(7.0)
                        .radius(10.0)
                        .background(theme.muted)
                        .border(theme.border),
                ])
                .gap(8.0),
                words(subtitle, 11.5, theme.muted_foreground).lines(1),
                endpoint_note
                    .map(|note| words(note, 10.5, theme.muted_foreground).lines(1))
                    .unwrap_or_else(space),
            ])
            .gap(3.0)
            .grow(),
            status_indicator,
            scan_btn,
            verify_btn,
            edit_btn,
        ])
        .gap(10.0);

        // Row 2: Pinned/displayed models.
        let mut model_chips: Vec<Element> = Vec::new();
        let shown_models: Vec<String> = if !pinned.is_empty() {
            pinned.clone()
        } else {
            avail
                .into_iter()
                .flatten()
                .filter_map(|m| {
                    m["label"]
                        .as_str()
                        .or_else(|| m["id"].as_str())
                        .map(ToOwned::to_owned)
                })
                .take(4)
                .collect()
        };
        for model_name in &shown_models {
            let label = avail
                .into_iter()
                .flatten()
                .find(|m| m["id"].as_str() == Some(model_name.as_str()))
                .and_then(|m| m["label"].as_str())
                .unwrap_or(model_name.as_str());
            model_chips.push(
                row([words(label, 12.0, theme.foreground).medium()])
                    .height(26.0)
                    .pad_x(9.0)
                    .radius(7.0)
                    .background(theme.muted.alpha(0.65))
                    .border(theme.border),
            );
        }
        if model_chips.is_empty() {
            let edit_for_add = provider.clone();
            model_chips.push(
                row([words(
                    self.say(
                        "+ 点击「扫描」或「编辑」添加模型",
                        "+ Scan or Edit to add models",
                    ),
                    11.5,
                    theme.muted_foreground,
                )])
                .height(26.0)
                .pad_x(9.0)
                .radius(7.0)
                .border(theme.border)
                .hover(theme.accent)
                .on_click(on(move |desk| desk.begin_edit_provider(&edit_for_add))),
            );
        }
        let models_row = row([
            words(self.say("模型", "Models"), 12.0, theme.muted_foreground).width(46.0),
            row(model_chips).gap(6.0).wrap().grow(),
        ])
        .gap(10.0);

        // Row 3: Bindable agent pills ("Claude Code", "Codex 在用", "OpenCode", "Kimi Code", ...).
        let mut agent_chips: Vec<Element> = Vec::new();
        for agent_id in BINDABLE_AGENTS {
            let active = own.bindings.get(agent_id).map(String::as_str) == Some(pid.as_str());
            let label = bind_agent_label(agent_id);
            let target_agent = agent_id.to_owned();
            let target_pid = (!active).then(|| pid.clone());
            let mut chip_content = vec![
                sign(theme, agent_id, 13.0),
                words(
                    &label,
                    12.0,
                    if active { theme.info } else { theme.foreground },
                )
                .medium(),
            ];
            if active {
                chip_content.push(words(self.say("在用", "Active"), 11.0, theme.info).semibold());
            }
            agent_chips.push(
                row(chip_content)
                    .name(format!("bind {title} to {label}"))
                    .gap(4.5)
                    .height(28.0)
                    .pad_x(7.5)
                    .radius(7.0)
                    .background(if active {
                        theme.info.alpha(0.11)
                    } else {
                        theme.background
                    })
                    .border(if active {
                        theme.info.alpha(0.6)
                    } else {
                        theme.border
                    })
                    .hover(if active {
                        theme.info.alpha(0.18)
                    } else {
                        theme.accent
                    })
                    .on_click(on(move |desk| {
                        desk.bind_agent_to_provider(&target_agent, target_pid.as_deref());
                    })),
            );
        }
        let any_bound = BINDABLE_AGENTS
            .iter()
            .any(|ag| own.bindings.get(*ag).map(String::as_str) == Some(pid.as_str()));
        let agents_body = if any_bound {
            row(agent_chips).gap(5.0).wrap().grow()
        } else {
            column([
                row(agent_chips).gap(5.0).wrap(),
                words(
                    self.say(
                        "点选上方智能体即可绑定启用，高亮显示「在用」后对新旧会话立即生效",
                        "Click any agent above to activate; once highlighted Active it applies to chats immediately",
                    ),
                    11.0,
                    theme.muted_foreground,
                ),
            ])
            .gap(5.0)
            .grow()
        };
        let agents_row = row([
            words(self.say("智能体", "Agents"), 12.0, theme.muted_foreground).width(46.0),
            agents_body,
        ])
        .gap(10.0);

        column([header, line(theme.border), models_row, agents_row])
            .gap(10.0)
            .pad(14.0, 16.0, 14.0, 16.0)
            .radius(12.0)
            .border(theme.border)
            .background(theme.card)
    }

    fn provider_editor_card(&self, draft: &ProviderDraft, existing: Option<&Value>) -> Element {
        let theme = &self.theme;
        let heading = if draft.id.is_some() {
            self.say("编辑模型接口", "Edit Model Provider")
        } else {
            self.say("添加模型接口", "Add Model Provider")
        };

        let proto_seg = |val: &'static str, label: &str| {
            let active = draft.protocol == val;
            let fg = if active {
                theme.foreground
            } else {
                theme.muted_foreground
            };
            row([words(label, 12.0, fg).medium()])
                .height(26.0)
                .pad_x(10.0)
                .radius(6.0)
                .background(if active {
                    theme.card
                } else {
                    theme.muted.alpha(0.0)
                })
                .on_click(on(move |desk| {
                    if let Some(d) = desk.settings_view.models.draft.as_mut() {
                        d.protocol = val.to_owned();
                    }
                }))
        };
        let protocol_picker = row([
            proto_seg("openai", self.say("OpenAI 兼容", "OpenAI Compatible")),
            proto_seg("anthropic", self.say("Anthropic 原生", "Anthropic Native")),
        ])
        .gap(2.0)
        .pad(2.0, 2.0, 2.0, 2.0)
        .radius(8.0)
        .background(theme.muted)
        .border(theme.border);

        let make_input = |value: &str,
                          hint: &str,
                          name_attr: &'static str,
                          secret: bool,
                          apply: fn(&mut ProviderDraft, String)|
         -> Element {
            let mut txt = typed(theme, value, hint);
            txt.secret = secret;
            txt.changed = Some(hears(move |desk: &mut Self, next: String| {
                if let Some(d) = desk.settings_view.models.draft.as_mut() {
                    apply(d, next);
                }
            }));
            boxed(theme, field(txt).name(name_attr)).grow()
        };

        let name_field = make_input(
            &draft.name,
            self.say("例如：智谱 GLM、recodex", "e.g. Zhipu GLM, recodex"),
            "provider name",
            false,
            |d, v| d.name = v,
        );

        let url_field = make_input(
            &draft.base_url,
            self.say(
                "例如：https://api.example.com/v1",
                "e.g. https://api.example.com/v1",
            ),
            "provider base url",
            false,
            |d, v| d.base_url = v,
        );

        let key_hint = if draft.has_saved_key {
            if self.chinese {
                format!("已保存 {}（留空保持不变）", draft.key_mask)
            } else {
                format!("Saved {} (leave empty to keep)", draft.key_mask)
            }
        } else {
            self.say("sk-...", "sk-...").to_owned()
        };
        let key_field = make_input(
            &draft.api_key,
            &key_hint,
            "provider api key",
            true,
            |d, v| d.api_key = v,
        );

        // Pinned models editor: current chips + add custom model ID + pick from scanned models.
        let mut pinned_chips: Vec<Element> = draft
            .pinned_models
            .iter()
            .map(|m| {
                let target = m.clone();
                row([
                    words(m, 11.5, theme.foreground).medium(),
                    icon("xmark", 9.5, theme.muted_foreground),
                ])
                .gap(5.0)
                .height(24.0)
                .pad_x(8.0)
                .radius(6.0)
                .background(theme.muted)
                .border(theme.border)
                .hover(theme.accent)
                .on_click(on(move |desk| {
                    if let Some(d) = desk.settings_view.models.draft.as_mut() {
                        d.pinned_models.retain(|it| it != &target);
                    }
                }))
            })
            .collect();
        if pinned_chips.is_empty() {
            pinned_chips.push(words(
                self.say(
                    "暂无固定模型，可手动输入或从扫描列表勾选",
                    "No pinned models yet",
                ),
                11.5,
                theme.muted_foreground,
            ));
        }

        let mut add_txt = typed(
            theme,
            &draft.new_model_input,
            self.say(
                "输入模型 ID（如 GPT-6.3-Astra）",
                "Enter model ID (e.g. GPT-6.3-Astra)",
            ),
        );
        add_txt.changed = Some(hears(|desk: &mut Self, text: String| {
            if let Some(d) = desk.settings_view.models.draft.as_mut() {
                d.new_model_input = text;
            }
        }));
        add_txt.key = Some(Rc::new(|key| {
            let enter = matches!(key, Key::Enter { .. });
            if enter {
                crate::desk::enter(|desk| {
                    if let Some(d) = desk.settings_view.models.draft.as_mut() {
                        let id = d.new_model_input.trim().to_owned();
                        if !id.is_empty() && !d.pinned_models.contains(&id) {
                            d.pinned_models.push(id);
                        }
                        d.new_model_input.clear();
                    }
                });
            }
            enter
        }));
        let add_model_input = boxed(theme, field(add_txt).name("provider add model")).grow();
        let add_model_btn = button(
            theme,
            self.say("添加模型", "Add Model"),
            Kind::Secondary,
            on(|desk| {
                if let Some(d) = desk.settings_view.models.draft.as_mut() {
                    let id = d.new_model_input.trim().to_owned();
                    if !id.is_empty() && !d.pinned_models.contains(&id) {
                        d.pinned_models.push(id);
                    }
                    d.new_model_input.clear();
                }
            }),
        );

        let form_row = |label: &str, control: Element| {
            row([words(label, 12.5, theme.foreground).width(105.0), control]).gap(12.0)
        };

        let mut body_rows = vec![
            words(heading, 14.0, theme.foreground).semibold(),
            form_row(self.say("名称", "Name"), name_field),
            form_row(
                self.say("协议类型", "Protocol"),
                row([protocol_picker]).grow(),
            ),
            form_row(self.say("Base URL", "Base URL"), url_field),
            form_row(self.say("API Key", "API Key"), key_field),
            form_row(
                self.say("常用模型", "Models"),
                column([
                    row(pinned_chips).gap(6.0).wrap(),
                    row([add_model_input, add_model_btn]).gap(8.0),
                ])
                .gap(8.0)
                .grow(),
            ),
        ];

        // If this provider already scanned models, offer quick click-to-pin toggle chips.
        if let Some(avail) = existing
            .and_then(|p| p["availableModels"].as_array())
            .filter(|a| !a.is_empty())
        {
            let filter_low = draft.model_filter.trim().to_lowercase();
            let filter_field = make_input(
                &draft.model_filter,
                self.say("筛选已扫描的模型…", "Filter scanned models…"),
                "filter scanned models",
                false,
                |d, v| d.model_filter = v,
            );
            let pick_chips: Vec<Element> = avail
                .iter()
                .filter_map(|m| {
                    let id = m["id"].as_str()?;
                    let label = m["label"].as_str().unwrap_or(id);
                    if !filter_low.is_empty()
                        && !id.to_lowercase().contains(&filter_low)
                        && !label.to_lowercase().contains(&filter_low)
                    {
                        return None;
                    }
                    let selected = draft.pinned_models.iter().any(|p| p == id);
                    let target = id.to_owned();
                    Some(
                        row([words(
                            label,
                            11.5,
                            if selected {
                                theme.info
                            } else {
                                theme.muted_foreground
                            },
                        )])
                        .height(24.0)
                        .pad_x(8.0)
                        .radius(6.0)
                        .background(if selected {
                            theme.info.alpha(0.12)
                        } else {
                            theme.background
                        })
                        .border(if selected {
                            theme.info.alpha(0.55)
                        } else {
                            theme.border
                        })
                        .hover(theme.accent)
                        .on_click(on(move |desk| {
                            if let Some(d) = desk.settings_view.models.draft.as_mut() {
                                if let Some(pos) =
                                    d.pinned_models.iter().position(|it| it == &target)
                                {
                                    d.pinned_models.remove(pos);
                                } else {
                                    d.pinned_models.push(target.clone());
                                }
                            }
                        })),
                    )
                })
                .take(36)
                .collect();
            body_rows.push(form_row(
                self.say("已扫描模型", "Scanned"),
                column([filter_field, row(pick_chips).gap(5.0).wrap()])
                    .gap(6.0)
                    .grow(),
            ));
        }

        if let Some(ref err) = draft.error {
            body_rows.push(words(err, 12.0, theme.destructive).lines(2));
        }

        let mut footer: Vec<Element> = Vec::new();
        if let Some(ref del_id) = draft.id {
            let pid = del_id.clone();
            footer.push(button(
                theme,
                self.say("删除接口", "Delete"),
                Kind::Destructive,
                on(move |desk| desk.delete_provider(&pid)),
            ));
        }
        footer.push(space().grow());
        footer.push(button(
            theme,
            self.say("取消", "Cancel"),
            Kind::Secondary,
            on(|desk| desk.settings_view.models.draft = None),
        ));
        footer.push(if draft.saving {
            row([spinner(13.0)]).width(60.0).justify(Align::Center)
        } else {
            button(
                theme,
                self.say("保存", "Save"),
                Kind::Primary,
                on(Self::save_provider_draft),
            )
        });
        body_rows.push(line(theme.border));
        body_rows.push(row(footer).gap(8.0));

        column(body_rows)
            .gap(10.0)
            .pad(16.0, 16.0, 16.0, 16.0)
            .radius(12.0)
            .border(theme.primary.alpha(0.45))
            .background(theme.card)
    }
}
