//! Batch 1 rich chat & composer enhancements aligned with mir:
//! - Smart egress / network / auth error diagnostics
//! - Structured reply choices extraction (`回复选项` + `都按你的推荐`)
//! - Turn deliverables (`本轮交付`) & viewed images (`查看过的图片`) extraction
//! - `/btw` non-interrupting side-question card state
//! - Per-turn ratings, inline side comments (`chatComment`), and Fork-with-Prompt modal
//! - Dedicated Code Block composer drawer, Pinned Skills, Inline Schedule composer,
//!   Multi-Category `@` Mentions, and Context Usage Breakdown popover.

use base64::{engine::general_purpose::STANDARD, Engine};
use gugugaga_kit::element::*;
use gugugaga_kit::markdown::Block;
use gugugaga_kit::thumb::Thumb;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;

use super::composer::SendDelivery;
use super::journal::{message, Body, Item, Journal, Role, Tool};
use super::Chat;
use crate::backend::{new_id, now};
use crate::desk::editor::DiagramEntry;
use crate::desk::parts::*;
use crate::desk::Desk;

/// A clickable structured option parsed from the end of an assistant reply.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplyChoice {
    pub mark: String,
    pub label: String,
    pub recommended: bool,
    pub send_text: String,
}

/// A deliverable file produced/written during a turn (document, image, video, audio, table, archive).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Deliverable {
    pub path: String,
    pub name: String,
    pub kind: DeliverableKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeliverableKind {
    Doc,
    Media,
    Data,
    Web,
    Archive,
}

impl DeliverableKind {
    pub fn icon(self) -> &'static str {
        match self {
            Self::Doc => "doc.richtext",
            Self::Media => "photo",
            Self::Data => "tablecells",
            Self::Web => "globe",
            Self::Archive => "archivebox",
        }
    }

    pub fn label(self, chinese: bool) -> &'static str {
        match (self, chinese) {
            (Self::Doc, true) => "文档",
            (Self::Doc, false) => "Doc",
            (Self::Media, true) => "媒体",
            (Self::Media, false) => "Media",
            (Self::Data, true) => "表格",
            (Self::Data, false) => "Data",
            (Self::Web, true) => "网页",
            (Self::Web, false) => "Web",
            (Self::Archive, true) => "压缩包",
            (Self::Archive, false) => "Archive",
        }
    }
}

/// A `/btw` non-interrupting side-question entry floating above the composer.
#[derive(Clone, Debug)]
pub struct BtwEntry {
    pub id: String,
    pub question: String,
    pub answer: Option<String>,
    pub error: Option<String>,
    pub loading: bool,
}

/// A local side comment attached to a specific turn, optionally handed off to the agent.
#[derive(Clone, Debug)]
pub struct TurnComment {
    pub id: String,
    pub text: String,
    pub at: u64,
    pub resolved: bool,
}

/// Modal dialog letting the user fork a conversation from a turn with an optional new prompt.
#[derive(Clone, Debug)]
pub struct ForkPromptModal {
    pub chat_id: String,
    pub turn_item_id: String,
    pub prompt: String,
    pub to_worktree: bool,
    pub can_worktree: bool,
}

/// Dedicated monospace code-block editing drawer inside the composer.
#[derive(Clone, Debug, Default)]
pub struct CodeBlockDraft {
    pub open: bool,
    pub language: String,
    pub code: String,
}

/// Inline automation-schedule creation bar inside the composer.
#[derive(Clone, Debug, Default)]
pub struct ScheduleDraft {
    pub open: bool,
    pub preset: SchedulePreset,
    pub saving: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SchedulePreset {
    Hourly,
    #[default]
    Daily9,
    Weekdays9,
    WeeklyMon9,
}

impl SchedulePreset {
    pub const ALL: [Self; 4] = [
        Self::Hourly,
        Self::Daily9,
        Self::Weekdays9,
        Self::WeeklyMon9,
    ];

    pub fn label(self, chinese: bool) -> &'static str {
        match (self, chinese) {
            (Self::Hourly, true) => "每小时",
            (Self::Hourly, false) => "Hourly",
            (Self::Daily9, true) => "每天 09:00",
            (Self::Daily9, false) => "Daily 09:00",
            (Self::Weekdays9, true) => "工作日 09:00",
            (Self::Weekdays9, false) => "Weekdays 09:00",
            (Self::WeeklyMon9, true) => "每周一 09:00",
            (Self::WeeklyMon9, false) => "Mon 09:00",
        }
    }

    pub fn cron(self) -> &'static str {
        match self {
            Self::Hourly => "FREQ=HOURLY;INTERVAL=1",
            Self::Daily9 => "FREQ=DAILY;BYHOUR=9;BYMINUTE=0",
            Self::Weekdays9 => "FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR;BYHOUR=9;BYMINUTE=0",
            Self::WeeklyMon9 => "FREQ=WEEKLY;BYDAY=MO;BYHOUR=9;BYMINUTE=0",
        }
    }
}

/// Active category tab inside the `@` mention popover.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MentionTab {
    #[default]
    All,
    Files,
    Sessions,
    Todos,
}

impl MentionTab {
    pub const ALL: [Self; 4] = [Self::All, Self::Files, Self::Sessions, Self::Todos];

    pub fn label(self, chinese: bool) -> &'static str {
        match (self, chinese) {
            (Self::All, true) => "全部",
            (Self::All, false) => "All",
            (Self::Files, true) => "文件",
            (Self::Files, false) => "Files",
            (Self::Sessions, true) => "会话",
            (Self::Sessions, false) => "Chats",
            (Self::Todos, true) => "待办",
            (Self::Todos, false) => "Todos",
        }
    }
}

/// Human-friendly network/egress diagnostic derived from a provider failure string.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ErrorDiagnosis {
    pub title: String,
    pub detail: String,
    pub open_models: bool,
}

/// Diagnoses common network/egress/proxy/TLS/API-key/model errors so users immediately know
/// whether the failure is regional blocking, proxy rejection, TLS MITM, wrong model, or auth.
pub fn diagnose_error(raw: &str, chinese: bool) -> Option<ErrorDiagnosis> {
    let low = raw.to_lowercase();
    let say = |zh: &str, en: &str| if chinese { zh } else { en }.to_owned();
    if low.contains("unsupported_country_region_territory")
        || low.contains("country, region, or territory not supported")
        || low.contains("region is not supported")
        || low.contains("geo-blocked")
    {
        return Some(ErrorDiagnosis {
            title: say("网络地域受限（非登录问题）", "Region Restricted (Not a Sign-in Issue)"),
            detail: say(
                "模型服务拒绝了当前出口地区的请求。请切换可用线路/代理，或在「设置 → 模型」配置中转接口。",
                "The model service rejected requests from your current egress region. Switch proxy/network or configure a relay in Settings → Models.",
            ),
            open_models: true,
        });
    }
    if low.contains("proxy")
        && (low.contains("refused") || low.contains("407") || low.contains("failed"))
    {
        return Some(ErrorDiagnosis {
            title: say("代理拒绝转发请求", "Proxy Refused Request"),
            detail: say(
                "当前代理地址拒绝了连接或需要鉴权，请检查系统代理与终端 HTTP_PROXY/HTTPS_PROXY 配置。",
                "Your proxy refused to forward the request or requires authentication. Check system proxy or HTTP_PROXY/HTTPS_PROXY.",
            ),
            open_models: false,
        });
    }
    if low.contains("self signed certificate")
        || low.contains("unable to verify the first certificate")
        || low.contains("unknown ca")
        || low.contains("certificate verify failed")
        || low.contains("invalid peer certificate")
    {
        return Some(ErrorDiagnosis {
            title: say("TLS 证书校验失败（可能存在网关解密）", "TLS Certificate Verification Failed"),
            detail: say(
                "连接出示的证书不受信任。如使用公司代理或抓包工具，请安装其根证书或配置 NODE_EXTRA_CA_CERTS。",
                "The TLS certificate was not trusted. If behind a corporate proxy/gateway, install its root CA or set NODE_EXTRA_CA_CERTS.",
            ),
            open_models: false,
        });
    }
    if low.contains("model_not_found")
        || low.contains("model does not exist")
        || low.contains("does not have access to model")
        || low.contains("unknown model")
    {
        return Some(ErrorDiagnosis {
            title: say("当前接口不支持所选模型", "Selected Model Unavailable on Provider"),
            detail: say(
                "所选模型 ID 不在当前接口的可用目录中，请切换模型或在「设置 → 模型」重新扫描模型列表。",
                "The selected model ID is unavailable on the active provider. Pick another model or re-scan in Settings → Models.",
            ),
            open_models: true,
        });
    }
    if low.contains("insufficient_quota") || low.contains("exceeded your current quota") {
        return Some(ErrorDiagnosis {
            title: say("接口额度已用完", "Provider Quota Exhausted"),
            detail: say(
                "当前账号或自定义接口余额不足，请充值或在「设置 → 模型」切换其他已接入接口。",
                "Quota or balance is exhausted on the active account/provider. Top up or switch provider in Settings → Models.",
            ),
            open_models: true,
        });
    }
    if low.contains("connection refused")
        || low.contains("dns error")
        || low.contains("failed to lookup address")
        || low.contains("timed out")
        || low.contains("network is unreachable")
    {
        return Some(ErrorDiagnosis {
            title: say("无法连接模型接口", "Could Not Reach Model Endpoint"),
            detail: say(
                "请求没有收到应答，请检查网络连接、Base URL 地址是否正确，或本地服务（如 Ollama）是否已启动。",
                "No response from endpoint. Verify your network, Base URL, or whether your local model server is running.",
            ),
            open_models: true,
        });
    }
    None
}

/// Extracts structured clickable reply options from the tail of a finished assistant reply
/// (e.g., numbered/lettered choice lists with optional `(推荐)` / `(Recommended)` tags).
pub fn extract_reply_choices(text: &str) -> Vec<ReplyChoice> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    // Only scan the last ~35 non-empty lines so early outline lists aren't mistaken for choices.
    let lines: Vec<&str> = trimmed.lines().collect();
    let start = lines.len().saturating_sub(36);
    let tail = &lines[start..];

    // Require a decision/question cue near the end (question mark or explicit choice prompt).
    let tail_joined = tail.join("\n");
    let has_cue = tail_joined.contains('？')
        || tail_joined.contains('?')
        || tail_joined.contains("推荐")
        || tail_joined.to_lowercase().contains("recommended")
        || tail_joined.contains("选择")
        || tail_joined.contains("方案")
        || tail_joined.to_lowercase().contains("which option")
        || tail_joined.to_lowercase().contains("would you like");
    if !has_cue {
        return Vec::new();
    }

    let mut choices: Vec<ReplyChoice> = Vec::new();
    let mut in_fence = false;
    for line in tail {
        let t = line.trim();
        if t.starts_with("```") || t.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence || t.is_empty() {
            continue;
        }
        let Some((mark, rest)) = parse_choice_line(t) else {
            continue;
        };
        let low = rest.to_lowercase();
        let recommended = rest.contains("推荐") || low.contains("recommended");
        // Extract concise title (bold span or text before `: ` / `：` / ` — ` / ` - `).
        let clean = strip_md_inline(rest);
        let short = clean
            .split(['：', ':'])
            .next()
            .unwrap_or(&clean)
            .split(" — ")
            .next()
            .unwrap_or(&clean)
            .trim();
        let label: String = short.chars().take(44).collect();
        if label.chars().count() < 2 {
            continue;
        }
        let send_text = format!("选 {mark}：{label}");
        if !choices.iter().any(|c| c.mark == mark) {
            choices.push(ReplyChoice {
                mark,
                label,
                recommended,
                send_text,
            });
        }
    }
    if choices.len() < 2 || choices.len() > 6 {
        return Vec::new();
    }
    choices
}

fn parse_choice_line(line: &str) -> Option<(String, &str)> {
    // Strip optional leading bullet `- ` / `* ` before `**A**` or `选项 A`
    let s = line
        .strip_prefix("- ")
        .or_else(|| line.strip_prefix("* "))
        .unwrap_or(line)
        .trim();
    // Patterns:
    // 1. `1. ...` / `2) ...`
    // 2. `A. ...` / `B) ...` / `**A.** ...` / `**方案 A**...` / `选项 1...`
    let unbold = s.trim_start_matches("**");
    if let Some(first) = unbold.chars().next() {
        if first.is_ascii_digit() && ('1'..='6').contains(&first) {
            let after = &unbold[1..];
            if let Some(rest) = after
                .strip_prefix(". ")
                .or_else(|| after.strip_prefix(") "))
                .or_else(|| after.strip_prefix("、"))
            {
                return Some((first.to_string(), rest.trim()));
            }
        }
        if first.is_ascii_uppercase() && ('A'..='F').contains(&first) {
            let after = &unbold[1..];
            if let Some(rest) = after
                .strip_prefix(". ")
                .or_else(|| after.strip_prefix(") "))
                .or_else(|| after.strip_prefix("："))
                .or_else(|| after.strip_prefix(": "))
                .or_else(|| after.strip_prefix("**"))
            {
                let rest = rest
                    .trim_start_matches([':', '：', '.', ')', '—', '-', ' '])
                    .trim();
                if !rest.is_empty() {
                    return Some((first.to_string(), rest));
                }
            }
        }
    }
    for prefix in ["方案", "选项", "Option "] {
        if let Some(rest) = unbold.strip_prefix(prefix) {
            let rest = rest.trim_start();
            let mark_ch = rest.chars().next()?;
            if mark_ch.is_ascii_alphanumeric() {
                let after = rest[mark_ch.len_utf8()..]
                    .trim_start_matches("**")
                    .trim_start_matches([':', '：', '.', ')', '—', '-', ' '])
                    .trim();
                if !after.is_empty() {
                    return Some((mark_ch.to_string(), after));
                }
            }
        }
    }
    None
}

fn strip_md_inline(raw: &str) -> String {
    raw.replace("**", "")
        .replace('`', "")
        .replace("(推荐)", "")
        .replace("（推荐）", "")
        .replace("(Recommended)", "")
        .replace("(recommended)", "")
        .trim()
        .to_owned()
}

/// Classifies a file path as a deliverable artifact (excluding ordinary code source files).
pub fn classify_deliverable(path: &str) -> Option<DeliverableKind> {
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())?
        .to_ascii_lowercase();
    match ext.as_str() {
        "md" | "markdown" | "pdf" | "docx" | "doc" | "pptx" | "ppt" | "txt" | "rtf" => {
            Some(DeliverableKind::Doc)
        }
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "svg" | "mp4" | "mov" | "webm" | "mp3"
        | "wav" | "m4a" | "ogg" => Some(DeliverableKind::Media),
        "csv" | "tsv" | "xlsx" | "xls" | "ipynb" => Some(DeliverableKind::Data),
        "html" | "htm" => Some(DeliverableKind::Web),
        "zip" | "tar" | "gz" | "7z" => Some(DeliverableKind::Archive),
        _ => None,
    }
}

/// Collects non-code deliverable artifacts created or modified during `turn_idx`.
pub fn extract_turn_deliverables(journal: &Journal, turn_idx: usize) -> Vec<Deliverable> {
    let Some(turn_item) = journal.items.get(turn_idx) else {
        return Vec::new();
    };
    let turn_id = turn_item.id.as_str();
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<Deliverable> = Vec::new();
    let mut push_path = |raw: &str| {
        let p = raw.trim();
        if p.is_empty() || !seen.insert(p.to_owned()) {
            return;
        }
        let Some(kind) = classify_deliverable(p) else {
            return;
        };
        let name = Path::new(p)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(p)
            .to_owned();
        out.push(Deliverable {
            path: p.to_owned(),
            name,
            kind,
        });
    };

    if let Body::Turn(t) = &turn_item.body {
        if let Some(cp) = &t.checkpoint {
            for f in &cp.files {
                push_path(&f.path);
            }
        }
    }
    for item in &journal.items {
        if item.turn.as_deref() != Some(turn_id) || item.helper.is_some() {
            continue;
        }
        if let Body::Tool(tool) = &item.body {
            if matches!(tool.name.as_str(), "Write" | "Edit" | "NotebookEdit") {
                for key in ["file_path", "path", "notebook_path"] {
                    if let Some(p) = tool.input[key].as_str() {
                        push_path(p);
                    }
                }
                if let Some(changes) = tool.input["changes"].as_array() {
                    for ch in changes {
                        if let Some(p) = ch["path"].as_str() {
                            push_path(p);
                        }
                    }
                }
            }
        }
    }
    out
}

/// Collects local image paths viewed/read by the agent during a turn (`Read` / `imageView`).
pub fn extract_viewed_images(journal: &Journal, turn_idx: usize) -> Vec<String> {
    let Some(turn_item) = journal.items.get(turn_idx) else {
        return Vec::new();
    };
    let turn_id = turn_item.id.as_str();
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for item in &journal.items {
        if item.turn.as_deref() != Some(turn_id) || item.helper.is_some() {
            continue;
        }
        if let Body::Tool(Tool { name, input, .. }) = &item.body {
            if name == "Read" {
                if let Some(p) = input["file_path"]
                    .as_str()
                    .or_else(|| input["path"].as_str())
                {
                    let is_img = Path::new(p)
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|ext| {
                            matches!(
                                ext.to_ascii_lowercase().as_str(),
                                "png" | "jpg" | "jpeg" | "webp" | "gif"
                            )
                        });
                    if is_img && seen.insert(p.to_owned()) {
                        out.push(p.to_owned());
                    }
                }
            }
        }
    }
    out
}

/// Extracts unique HTTP(S) source URLs cited in assistant answers of a turn.
pub fn extract_turn_sources(journal: &Journal, answers: &[usize]) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for &idx in answers {
        let Some(Item {
            body:
                Body::Said {
                    role: Role::Agent,
                    text,
                    ..
                },
            ..
        }) = journal.items.get(idx)
        else {
            continue;
        };
        for word in text.split_whitespace() {
            let candidate = word
                .trim_matches(['(', ')', '[', ']', '<', '>', '"', '\'', ',', '.'])
                .split("](")
                .last()
                .unwrap_or_default()
                .trim_end_matches([')', ']', ',', '.', ';']);
            if (candidate.starts_with("https://") || candidate.starts_with("http://"))
                && candidate.len() > 10
                && seen.insert(candidate.to_owned())
            {
                out.push(candidate.to_owned());
            }
        }
    }
    out
}

/// Categorized context token breakdown extracted from `chat.context`.
#[derive(Clone, Debug, Default)]
pub struct ContextBreakdown {
    pub total_used: u64,
    pub window: u64,
    pub system_and_tools: u64,
    pub mcp_tools: u64,
    pub conversation_history: u64,
    pub input_tokens: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub output_tokens: u64,
    pub compact_reserve: u64,
    pub free_tokens: u64,
    pub pct: f64,
}

pub fn parse_context_breakdown(value: &Value) -> Option<ContextBreakdown> {
    let used_obj = &value["used"];
    let window = value["window"]["tokens"]
        .as_u64()
        .or_else(|| used_obj["windowTokens"].as_u64())
        .filter(|&n| n > 0)?;
    let usage = &used_obj["usage"];
    let input_tokens = usage["inputTokens"].as_u64().unwrap_or(0);
    let cache_write = usage["cacheCreationInputTokens"].as_u64().unwrap_or(0);
    let cache_read = usage["cacheReadInputTokens"].as_u64().unwrap_or(0);
    let output_tokens = usage["outputTokens"].as_u64().unwrap_or(0);
    let sum_usage = input_tokens + cache_write + cache_read + output_tokens;
    let total_used = used_obj["usedTokens"].as_u64().unwrap_or(sum_usage);
    if total_used == 0 {
        return None;
    }
    let sections = &value["sections"];
    let system_and_tools = sections["systemTools"]
        .as_u64()
        .unwrap_or_else(|| cache_write.min(total_used));
    let mcp_tools = sections["mcpTools"].as_u64().unwrap_or(0);
    let conversation_history = sections["history"]
        .as_u64()
        .unwrap_or_else(|| input_tokens.saturating_sub(mcp_tools));
    let compact_reserve = sections["compactReserve"].as_u64().unwrap_or(0);
    let free_tokens = window.saturating_sub(total_used);
    let pct = (total_used as f64 / window as f64 * 100.0).clamp(0.0, 100.0);
    Some(ContextBreakdown {
        total_used,
        window,
        system_and_tools,
        mcp_tools,
        conversation_history,
        input_tokens,
        cache_read,
        cache_write,
        output_tokens,
        compact_reserve,
        free_tokens,
        pct,
    })
}

pub fn format_tokens(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

/// Checks whether a note item represents a context compaction event.
pub fn is_compaction_note(text: &str) -> bool {
    text.contains("已压缩") || text.to_lowercase().contains("compacted")
}

fn color_hex(color: gugugaga_kit::theme::Rgba) -> String {
    format!("#{:02x}{:02x}{:02x}", color.rgb.0, color.rgb.1, color.rgb.2)
}

impl Desk {
    /// Pre-renders any Mermaid or KaTeX `$$` blocks in a chat's assistant answers via
    /// the offline `markdown:renderDiagram` host pipeline (shared with Markdown preview).
    pub(super) fn ensure_chat_diagrams(&mut self, chat_id: &str) {
        let mut pending: Vec<(String, String)> = Vec::new();
        if let Some(chat) = self.chats.get(chat_id) {
            let mut book = chat.book.borrow_mut();
            let count = book.journal.items.len();
            for at in 0..count {
                if !super::page::is_answer(&book.journal.items[at]) {
                    continue;
                }
                let blocks = book.blocks(at);
                let mut collect = |b: &Block| match b {
                    Block::Code { language, text } if language.eq_ignore_ascii_case("mermaid") => {
                        pending.push(("mermaid".into(), text.clone()));
                    }
                    Block::Math(tex) => {
                        pending.push(("katex".into(), tex.clone()));
                    }
                    _ => {}
                };
                for b in blocks.iter() {
                    collect(b);
                    if let Block::Quote(inner) = b {
                        for sub in inner {
                            collect(sub);
                        }
                    }
                }
            }
        }
        if pending.is_empty() {
            return;
        }
        self.ensure_diagrams(pending, 720, self.theme.background);
    }

    /// Unified Mermaid / KaTeX diagram rendering queue shared across Chat, Reader, Markdown, Mermaid & Notebook.
    pub(in crate::desk) fn ensure_diagrams(
        &mut self,
        pending: Vec<(String, String)>,
        max_width: u32,
        bg_color: gugugaga_kit::theme::Rgba,
    ) {
        if pending.is_empty() {
            return;
        }
        let dark = self.theme.dark;
        let bg = color_hex(bg_color);
        let fg = color_hex(self.theme.foreground);
        let muted = color_hex(self.theme.muted_foreground);
        let border = color_hex(self.theme.border);
        let surface = color_hex(self.theme.card);
        let accent = color_hex(self.theme.info);
        for (kind, source) in pending {
            let key = (kind.clone(), source.clone(), dark);
            if self.md.diagrams.contains_key(&key) {
                continue;
            }
            self.md.diagrams.insert(key.clone(), DiagramEntry::Pending);
            let req = json!({
                "kind": kind,
                "source": source,
                "dark": dark,
                "bg": bg,
                "fg": fg,
                "muted": muted,
                "border": border,
                "surface": surface,
                "accent": accent,
                "maxWidth": max_width,
            });
            let max_w = f64::from(max_width);
            self.client
                .ask("markdown:renderDiagram", vec![req], move |desk, answer| {
                    let entry = match answer {
                        Ok(val) if val["ok"] == true => {
                            let bytes = val["png"]
                                .as_str()
                                .and_then(|s| STANDARD.decode(s).ok())
                                .unwrap_or_default();
                            match Thumb::read(&bytes, max_w) {
                                Some(pic) => DiagramEntry::Ready(pic, bytes),
                                None => {
                                    DiagramEntry::Failed("Could not decode diagram image".into())
                                }
                            }
                        }
                        Ok(val) => DiagramEntry::Failed(
                            val["error"]
                                .as_str()
                                .unwrap_or("Diagram render failed")
                                .to_owned(),
                        ),
                        Err(err) => DiagramEntry::Failed(err),
                    };
                    desk.md.diagrams.insert(key, entry);
                });
        }
    }

    pub(in crate::desk) fn diagram_entries_for_theme(
        &self,
    ) -> HashMap<(String, String), DiagramEntry> {
        let mut out = HashMap::new();
        let dark = self.theme.dark;
        for ((kind, source, is_dark), entry) in &self.md.diagrams {
            if *is_dark == dark {
                out.insert((kind.clone(), source.clone()), entry.clone());
            }
        }
        out
    }

    pub(super) fn chat_diagram_entries(
        &self,
        _chat: &Chat,
    ) -> HashMap<(String, String), DiagramEntry> {
        self.diagram_entries_for_theme()
    }

    /// Sends a non-interrupting `/btw` side question that runs independently of the active turn.
    pub(super) fn send_btw(&mut self, chat_id: &str, question: &str) {
        let q = question.trim();
        if q.is_empty() {
            let msg = self
                .say(
                    "请输入旁路问题，例如：/btw 这个变量在哪个文件里定义？",
                    "Enter a side question, e.g. /btw where is this symbol defined?",
                )
                .to_owned();
            self.tell(msg, None);
            return;
        }
        let entry_id = new_id();
        if let Some(chat) = self.chats.get_mut(chat_id) {
            chat.btw.push(BtwEntry {
                id: entry_id.clone(),
                question: q.to_owned(),
                answer: None,
                error: None,
                loading: true,
            });
            if chat.btw.len() > 6 {
                chat.btw.remove(0);
            }
        }
        let cid = chat_id.to_owned();
        let eid = entry_id.clone();
        self.client.call(
            "agentSession.btw",
            json!({ "sessionId": chat_id, "question": q }),
            move |desk, res| {
                let no_resp = desk
                    .say("未返回回答内容", "No response returned")
                    .to_owned();
                let Some(chat) = desk.chats.get_mut(&cid) else {
                    return;
                };
                if let Some(entry) = chat.btw.iter_mut().find(|e| e.id == eid) {
                    entry.loading = false;
                    match res {
                        Ok(val) => {
                            let ans = val["answer"].as_str().unwrap_or_default().trim().to_owned();
                            if ans.is_empty() {
                                entry.error = Some(no_resp);
                            } else {
                                entry.answer = Some(ans);
                            }
                        }
                        Err(err) => {
                            entry.error = Some(err);
                        }
                    }
                }
            },
        );
    }

    pub(super) fn dismiss_btw(&mut self, chat_id: &str, entry_id: &str) {
        if let Some(chat) = self.chats.get_mut(chat_id) {
            chat.btw.retain(|e| e.id != entry_id);
        }
    }

    /// Floating `/btw` side-question cards displayed right above the composer without polluting the journal.
    pub(super) fn btw_cards(&self, chat: &Chat) -> Vec<Element> {
        if chat.btw.is_empty() {
            return Vec::new();
        }
        let theme = &self.theme;
        chat.btw
            .iter()
            .map(|entry| {
                let (cid_rm, eid_rm) = (chat.id.clone(), entry.id.clone());
                let mut header = vec![
                    icon("bubble.left.and.text.bubble.right", 12.5, theme.primary),
                    words("/btw", 11.5, theme.primary).mono().semibold(),
                    words(&entry.question, 12.0, theme.foreground)
                        .medium()
                        .grow(),
                ];
                if let Some(ans) = &entry.answer {
                    let copy_txt = ans.clone();
                    header.push(
                        symbol(
                            theme,
                            "doc.on.doc",
                            self.say("复制回答", "Copy answer"),
                            on(move |desk| {
                                gugugaga_kit::clipboard::write(&copy_txt);
                                let m = desk.say("已复制", "Copied").to_owned();
                                desk.tell(m, None);
                            }),
                        )
                        .size(20.0, 20.0),
                    );
                }
                header.push(
                    symbol(
                        theme,
                        "xmark",
                        self.say("关闭旁路卡片", "Dismiss side question"),
                        on(move |desk| desk.dismiss_btw(&cid_rm, &eid_rm)),
                    )
                    .size(20.0, 20.0),
                );
                let body = if entry.loading {
                    row([
                        spinner(12.0),
                        words(
                            self.say(
                                "正在旁路作答（不打断主对话）…",
                                "Answering on the side (main turn uninterrupted)…",
                            ),
                            12.0,
                            theme.muted_foreground,
                        ),
                    ])
                    .gap(8.0)
                } else if let Some(err) = &entry.error {
                    words(err, 12.0, theme.destructive).lines(4)
                } else if let Some(ans) = &entry.answer {
                    words(ans, 12.5, theme.foreground).lines(12)
                } else {
                    space()
                };
                column([row(header).gap(6.0), body])
                    .key(format!("btw {}", entry.id))
                    .name("btw card")
                    .gap(6.0)
                    .pad(9.0, 12.0, 10.0, 12.0)
                    .radius(12.0)
                    .border(theme.primary.alpha(0.35))
                    .background(theme.card)
            })
            .collect()
    }

    /// Re-runs a specific turn (rewinding conversation to before that turn, then re-sending).
    pub(super) fn rerun_turn(
        &mut self,
        chat_id: &str,
        turn_item_id: &str,
        prompt_override: Option<String>,
        images: Vec<String>,
    ) {
        if self.chats.get(chat_id).is_some_and(|c| c.working) {
            let msg = self
                .say(
                    "当前仍在回复中，请先停止后再重新运行",
                    "Stop the active turn before rerunning.",
                )
                .to_owned();
            self.tell(msg, None);
            return;
        }
        let mut req = json!({
            "sessionId": chat_id,
            "turnItemId": turn_item_id,
        });
        if let Some(p) = prompt_override.filter(|s| !s.trim().is_empty()) {
            req["prompt"] = json!(p);
        }
        if !images.is_empty() {
            req["images"] = json!(images);
        } else if let Some(chat) = self.chats.get(chat_id) {
            // Preserve the original turn's attached images when rerunning from the assistant ending bar.
            let book = chat.book.borrow();
            let orig_imgs: Vec<String> = book
                .journal
                .items
                .iter()
                .find_map(|it| {
                    if it.turn.as_deref() == Some(turn_item_id) {
                        if let Body::Said {
                            role: Role::User,
                            images,
                            ..
                        } = &it.body
                        {
                            if !images.is_empty() {
                                return Some(images.clone());
                            }
                        }
                    }
                    None
                })
                .unwrap_or_default();
            if !orig_imgs.is_empty() {
                req["images"] = json!(orig_imgs);
            }
        }
        let cid = chat_id.to_owned();
        self.client
            .call("agentSession.rerun", req, move |desk, res| match res {
                Ok(_) => {
                    if let Some(chat) = desk.chats.get_mut(&cid) {
                        chat.go_to_end();
                    }
                }
                Err(err) => desk.complain(err),
            });
    }

    /// Places a previous user message (and its images) into the composer without rewinding.
    pub(super) fn reuse_user_message(&mut self, chat_id: &str, text: &str, images: &[String]) {
        let txt = text.to_owned();
        self.write_in(chat_id, |it| {
            it.replace_text(txt);
        });
        if !images.is_empty() {
            self.attach(chat_id, images);
        }
        self.tree.focus("composer");
    }

    /// Rewinds conversation to before `turn_item_id` (keeping files) and loads the message into the
    /// composer so the user can edit and resend.
    pub(super) fn edit_and_resend_turn(
        &mut self,
        chat_id: &str,
        turn_item_id: &str,
        text: &str,
        images: &[String],
    ) {
        if self.chats.get(chat_id).is_some_and(|c| c.working) {
            let msg = self
                .say(
                    "当前仍在回复中，请先停止后再编辑重发",
                    "Stop the active turn before editing & resending.",
                )
                .to_owned();
            self.tell(msg, None);
            return;
        }
        let cid = chat_id.to_owned();
        let fallback_text = text.to_owned();
        let pics = images.to_vec();
        self.client.call(
            "agentSession.rewind",
            json!({
                "sessionId": chat_id,
                "turnItemId": turn_item_id,
                "mode": "conversation",
            }),
            move |desk, res| match res {
                Ok(v) => {
                    let restored = v["restoredPrompt"]
                        .as_str()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or(&fallback_text)
                        .to_owned();
                    desk.reuse_user_message(&cid, &restored, &pics);
                }
                Err(err) => desk.complain(err),
            },
        );
    }

    /// Opens the "Fork from turn with optional new prompt" modal dialog.
    pub(in crate::desk) fn open_fork_prompt_modal(&mut self, chat_id: &str, turn_item_id: &str) {
        let can_worktree = self.can_fork_chat_to_worktree(chat_id);
        self.uncover();
        self.fork_prompt_modal = Some(ForkPromptModal {
            chat_id: chat_id.to_owned(),
            turn_item_id: turn_item_id.to_owned(),
            prompt: String::new(),
            to_worktree: false,
            can_worktree,
        });
    }

    pub(in crate::desk) fn submit_fork_prompt_modal(&mut self) {
        let Some(modal) = self.fork_prompt_modal.take() else {
            return;
        };
        let prompt = modal.prompt.trim().to_owned();
        let chat_id = modal.chat_id;
        let turn_item_id = modal.turn_item_id;
        let in_new_worktree = modal.to_worktree && modal.can_worktree;
        if prompt.is_empty() {
            self.fork_chat_session(&chat_id, Some(&turn_item_id), in_new_worktree);
            return;
        }
        let mut params = json!({
            "id": chat_id,
            "turnItemId": turn_item_id,
            "focus": false,
            "surfaceTab": true,
        });
        if in_new_worktree {
            params["newWorktree"] = json!("fork");
            params["carryChanges"] = json!(true);
        }
        let src_id = chat_id.clone();
        self.client
            .call("agentSession.fork", params, move |desk, done| match done {
                Ok(res) => {
                    let Some(new_chat_id) = res["id"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                    else {
                        return;
                    };
                    let agent = res["agent"].as_str().unwrap_or("codex").to_owned();
                    let ws = res["worktree"]
                        .as_str()
                        .unwrap_or(crate::backend::chat::GLOBAL_WORKSPACE)
                        .to_owned();
                    if let Some(wt) = res.get("newWorktree").filter(|v| v.is_object()) {
                        if let Some(space) = crate::desk::model::Space::read(wt) {
                            let proj = space.project.clone();
                            let known = desk.spaces.entry(proj.clone()).or_default();
                            if !known.iter().any(|it| it.id == space.id) {
                                known.push(space);
                            }
                            desk.load_spaces(&proj);
                        }
                    }
                    if ws == crate::backend::chat::GLOBAL_WORKSPACE {
                        let ts = now();
                        let src_title = desk
                            .global_chats
                            .get(&src_id)
                            .map(|g| g.display_title(desk.chinese))
                            .or_else(|| desk.chat_names.get(&src_id).cloned())
                            .unwrap_or_else(|| desk.say("会话", "Chat").to_owned());
                        let fork_title = if desk.chinese {
                            format!("{src_title} (分叉)")
                        } else {
                            format!("{src_title} (Fork)")
                        };
                        let ctx_ws = res["contextWorkspace"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .map(ToOwned::to_owned);
                        let ctx_folder = desk
                            .global_chats
                            .get(&src_id)
                            .and_then(|g| g.context_folder.clone());
                        desk.global_chats
                            .entry(new_chat_id.clone())
                            .or_insert_with(|| super::GlobalChat {
                                id: new_chat_id.clone(),
                                agent: agent.clone(),
                                model: None,
                                title: fork_title,
                                status: None,
                                has_messages: true,
                                created: ts,
                                updated: ts,
                                context_workspace: ctx_ws,
                                context_folder: ctx_folder,
                            });
                    } else {
                        desk.chat_of.insert(
                            new_chat_id.clone(),
                            (ws.clone(), new_chat_id.clone(), agent),
                        );
                    }
                    desk.jump_to_chat(&new_chat_id);
                    // Immediately dispatch the user's new opening prompt into the forked session.
                    let op = new_id();
                    let body = message(&prompt, &[]);
                    let send_req = json!({
                        "sessionId": new_chat_id,
                        "envelope": { "sessionId": new_chat_id, "clientOperationId": op },
                        "body": body,
                    });
                    desk.client
                        .call("agentSession.send", send_req, |desk, sent| {
                            if let Err(err) = sent {
                                desk.complain(err);
                            }
                        });
                }
                Err(error) => desk.complain(error),
            });
    }

    pub(in crate::desk) fn fork_prompt_modal_layer(&self) -> Option<Element> {
        let modal = self.fork_prompt_modal.as_ref()?;
        let theme = &self.theme;
        let header = row([
            icon("arrow.triangle.branch", 14.0, theme.primary),
            words(
                self.say("带新首句分叉会话", "Fork Conversation with Prompt"),
                14.0,
                theme.foreground,
            )
            .semibold()
            .grow(),
            symbol(
                theme,
                "xmark",
                self.say("关闭", "Close"),
                on(|desk| desk.fork_prompt_modal = None),
            ),
        ])
        .gap(8.0)
        .pad(12.0, 14.0, 10.0, 14.0);

        let mut prompt_field = typed(
            theme,
            &modal.prompt,
            self.say(
                "可选：输入分叉后要立即发送的新方向或新问题（留空则仅分叉上下文）…",
                "Optional: enter a new opening prompt to send in the forked session…",
            ),
        );
        prompt_field.multiline = true;
        prompt_field.focused = true;
        prompt_field.changed = Some(hears(|desk: &mut Self, text| {
            if let Some(m) = desk.fork_prompt_modal.as_mut() {
                m.prompt = text;
            }
        }));
        prompt_field.key = Some(Rc::new(|key| match key {
            Key::Escape => {
                crate::desk::enter(|desk| desk.fork_prompt_modal = None);
                true
            }
            Key::Enter { command: true, .. } => {
                crate::desk::enter(Self::submit_fork_prompt_modal);
                true
            }
            _ => false,
        }));

        let mut body_parts = vec![
            words(
                self.say(
                    "将从所选回合切出一条独立分支，保留之前全部上下文，不影响原对话。",
                    "Branches a new conversation from this turn while keeping the original intact.",
                ),
                12.0,
                theme.muted_foreground,
            )
            .lines(2),
            boxed(
                theme,
                field(prompt_field)
                    .name("fork prompt input")
                    .min_height(76.0)
                    .max_height(180.0),
            ),
        ];
        if modal.can_worktree {
            let active = modal.to_worktree;
            body_parts.push(
                row([
                    icon(
                        if active {
                            "checkmark.square.fill"
                        } else {
                            "square"
                        },
                        13.0,
                        if active {
                            theme.primary
                        } else {
                            theme.muted_foreground
                        },
                    ),
                    words(
                        self.say(
                            "同时创建新 Git Worktree 并带入当前未提交改动",
                            "Also create a new Git worktree carrying uncommitted changes",
                        ),
                        12.0,
                        theme.foreground,
                    ),
                ])
                .gap(7.0)
                .pad(4.0, 6.0, 4.0, 6.0)
                .radius(6.0)
                .hover(theme.accent.alpha(0.5))
                .on_click(on(|desk| {
                    if let Some(m) = desk.fork_prompt_modal.as_mut() {
                        m.to_worktree = !m.to_worktree;
                    }
                })),
            );
        }

        let footer = row([
            space(),
            button(
                theme,
                self.say("取消", "Cancel"),
                Kind::Quiet,
                on(|desk| desk.fork_prompt_modal = None),
            ),
            button(
                theme,
                if modal.prompt.trim().is_empty() {
                    self.say("分叉会话", "Fork Session")
                } else {
                    self.say("分叉并发送", "Fork & Send")
                },
                Kind::Primary,
                on(Self::submit_fork_prompt_modal),
            )
            .name("confirm fork prompt"),
        ])
        .gap(8.0)
        .pad(10.0, 14.0, 12.0, 14.0);

        let panel = column([
            header,
            line(theme.border),
            column(body_parts).gap(10.0).pad(12.0, 14.0, 12.0, 14.0),
            line(theme.border),
            footer,
        ])
        .width((self.size.width - 80.0).clamp(420.0, 560.0));
        Some(floating(theme, "fork prompt modal", panel))
    }

    pub(super) fn rate_turn(&mut self, chat_id: &str, turn_id: &str, rating: i8) {
        if let Some(chat) = self.chats.get_mut(chat_id) {
            let cur = chat.turn_ratings.get(turn_id).copied().unwrap_or(0);
            if cur == rating {
                chat.turn_ratings.remove(turn_id);
            } else {
                chat.turn_ratings.insert(turn_id.to_owned(), rating);
            }
        }
    }

    pub(super) fn toggle_turn_comments(&mut self, chat_id: &str, turn_id: &str) {
        if let Some(chat) = self.chats.get_mut(chat_id) {
            if chat.open_comment_turn.as_deref() == Some(turn_id) {
                chat.open_comment_turn = None;
            } else {
                chat.open_comment_turn = Some(turn_id.to_owned());
            }
        }
    }

    pub(super) fn add_turn_comment(&mut self, chat_id: &str, turn_id: &str) {
        let Some(chat) = self.chats.get_mut(chat_id) else {
            return;
        };
        let text = chat.comment_draft.trim().to_owned();
        if text.is_empty() {
            return;
        }
        chat.comment_draft.clear();
        chat.turn_comments
            .entry(turn_id.to_owned())
            .or_default()
            .push(TurnComment {
                id: new_id(),
                text,
                at: now(),
                resolved: false,
            });
    }

    pub(super) fn delete_turn_comment(&mut self, chat_id: &str, turn_id: &str, comment_id: &str) {
        if let Some(chat) = self.chats.get_mut(chat_id) {
            if let Some(list) = chat.turn_comments.get_mut(turn_id) {
                list.retain(|c| c.id != comment_id);
            }
        }
    }

    pub(super) fn handoff_turn_comments(&mut self, chat_id: &str, turn_id: &str) {
        let comments: Vec<String> = self
            .chats
            .get_mut(chat_id)
            .and_then(|c| c.turn_comments.get_mut(turn_id))
            .map(|list| {
                let pending: Vec<String> = list
                    .iter()
                    .filter(|c| !c.resolved)
                    .map(|c| c.text.clone())
                    .collect();
                for c in list.iter_mut() {
                    c.resolved = true;
                }
                pending
            })
            .unwrap_or_default();
        if comments.is_empty() {
            return;
        }
        let formatted = if self.chinese {
            format!(
                "请处理以下针对上一轮回复的审阅评论：\n{}",
                comments
                    .iter()
                    .enumerate()
                    .map(|(i, c)| format!("{}. {c}", i + 1))
                    .collect::<Vec<_>>()
                    .join("\n")
            )
        } else {
            format!(
                "Please address these review comments on the previous turn:\n{}",
                comments
                    .iter()
                    .enumerate()
                    .map(|(i, c)| format!("{}. {c}", i + 1))
                    .collect::<Vec<_>>()
                    .join("\n")
            )
        };
        if let Some(chat) = self.chats.get_mut(chat_id) {
            chat.open_comment_turn = None;
        }
        self.quick_reply_in_chat(chat_id, &formatted);
    }

    /// Creates a local Todo item directly from an assistant turn's reply.
    pub(super) fn add_todo_from_turn(&mut self, chat_id: &str, text: &str) {
        let first_line = text
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or_default()
            .trim_start_matches(['#', '-', '*', '>', ' ']);
        let title: String = if first_line.is_empty() {
            self.say("跟进对话回复", "Follow up on chat reply")
                .to_owned()
        } else {
            first_line.chars().take(72).collect()
        };
        let notes: String = text.trim().chars().take(1200).collect();
        let _ = chat_id;
        let markdown = format!("- [ ] {title}\n\n{notes}\n");
        gugugaga_kit::clipboard::write(&markdown);
        let msg = self
            .say(
                "已复制待办 Markdown 到剪贴板",
                "Copied todo Markdown to clipboard",
            )
            .to_owned();
        self.tell(msg, None);
    }

    pub(super) fn toggle_pin_skill(&mut self, chat_id: &str, skill_name: &str) {
        let clean = skill_name.trim().trim_start_matches(['/', '$']);
        if clean.is_empty() {
            return;
        }
        if let Some(chat) = self.chats.get_mut(chat_id) {
            if let Some(pos) = chat
                .pinned_skills
                .iter()
                .position(|s| s.eq_ignore_ascii_case(clean))
            {
                chat.pinned_skills.remove(pos);
            } else {
                chat.pinned_skills.push(clean.to_owned());
            }
        }
    }

    pub(super) fn toggle_code_block_composer(&mut self, chat_id: &str) {
        if let Some(chat) = self.chats.get_mut(chat_id) {
            chat.code_block.open = !chat.code_block.open;
            if chat.code_block.open && chat.code_block.language.is_empty() {
                chat.code_block.language = "rust".into();
            }
        }
    }

    pub(super) fn insert_code_block_to_composer(&mut self, chat_id: &str) {
        let Some((lang, code)) = self.chats.get_mut(chat_id).map(|c| {
            let lang = c.code_block.language.trim().to_owned();
            let code = std::mem::take(&mut c.code_block.code);
            c.code_block.open = false;
            (lang, code)
        }) else {
            return;
        };
        if code.trim().is_empty() {
            return;
        }
        let fenced = format!("```{lang}\n{}\n```", code.trim_end());
        self.insert_in_chat(chat_id, &fenced);
        self.tree.focus("composer");
    }

    pub(super) fn toggle_inline_schedule(&mut self, chat_id: &str) {
        if let Some(chat) = self.chats.get_mut(chat_id) {
            chat.schedule.open = !chat.schedule.open;
        }
    }

    pub(super) fn submit_inline_schedule(&mut self, chat_id: &str) {
        let Some((prompt, preset, agent, model)) = self.chats.get(chat_id).map(|c| {
            (
                c.writing.text.trim().to_owned(),
                c.schedule.preset,
                c.agent.clone(),
                c.options["current"]["model"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
            )
        }) else {
            return;
        };
        if prompt.is_empty() {
            let msg = self
                .say(
                    "请先在输入框中写好定时执行的提示词",
                    "Write the scheduled prompt in the composer first.",
                )
                .to_owned();
            self.tell(msg, None);
            return;
        }
        let Some(home) = self.chat_home(chat_id).or_else(|| self.here()) else {
            let msg = self
                .say(
                    "创建定时任务需要先绑定一个项目或工作区",
                    "Attach a project or workspace before creating a scheduled automation.",
                )
                .to_owned();
            self.tell(msg, None);
            return;
        };
        if let Some(c) = self.chats.get_mut(chat_id) {
            c.schedule.saving = true;
        }
        let snippet = format!(
            "# Schedule: {}\n# Workspace: {}\n# Agent: {} ({})\n\n{}\n",
            preset.cron(),
            home.workspace,
            agent,
            if model.is_empty() { "default" } else { &model },
            prompt.trim()
        );
        gugugaga_kit::clipboard::write(&snippet);
        if let Some(c) = self.chats.get_mut(chat_id) {
            c.schedule.saving = false;
            c.schedule.open = false;
        }
        let msg = self
            .say(
                "已将定时任务配置复制到剪贴板",
                "Copied schedule spec to clipboard",
            )
            .to_owned();
        self.tell(msg, None);
    }

    pub(super) fn toggle_context_breakdown(&mut self, chat_id: &str) {
        if let Some(chat) = self.chats.get_mut(chat_id) {
            chat.context_open = !chat.context_open;
        }
    }

    /// Rich clickable Context Usage Breakdown card floating above the composer.
    pub(super) fn context_breakdown_card(&self, chat: &Chat) -> Option<Element> {
        if !chat.context_open {
            return None;
        }
        let bd = parse_context_breakdown(&chat.context)?;
        let theme = &self.theme;
        let cid_close = chat.id.clone();
        let cid_compact = chat.id.clone();
        let does_compact = chat.does("compact");

        let metric = |label: &str, tokens: u64, color: gugugaga_kit::theme::Rgba| {
            let share = if bd.window > 0 {
                (tokens as f64 / bd.window as f64 * 100.0).clamp(0.0, 100.0)
            } else {
                0.0
            };
            row([
                row([]).size(8.0, 8.0).radius(4.0).background(color),
                words(label, 11.5, theme.muted_foreground).grow(),
                words(format_tokens(tokens), 11.5, theme.foreground)
                    .mono()
                    .medium(),
                words(format!("{share:.1}%"), 11.0, theme.muted_foreground)
                    .mono()
                    .width(42.0),
            ])
            .gap(6.0)
            .height(20.0)
        };

        let bar_w = 300.0;
        let seg = |tokens: u64, color: gugugaga_kit::theme::Rgba| {
            let w = if bd.window > 0 {
                (tokens as f64 / bd.window as f64 * bar_w).max(0.0)
            } else {
                0.0
            };
            (w >= 1.5).then(|| row([]).size(w, 6.0).background(color))
        };
        let mut bar_segs: Vec<Element> = Vec::new();
        bar_segs.extend(seg(bd.input_tokens, theme.info));
        bar_segs.extend(seg(bd.cache_read, theme.success));
        bar_segs.extend(seg(bd.cache_write, theme.warning));
        bar_segs.extend(seg(bd.output_tokens, theme.primary));
        bar_segs.push(space());
        let bar = row(bar_segs)
            .height(6.0)
            .radius(3.0)
            .clip()
            .background(theme.muted);

        let mut head = vec![
            icon("gauge.with.dots.needle.67percent", 13.0, theme.primary),
            words(
                format!(
                    "{} · {:.0}% ({} / {})",
                    self.say("上下文用量明细", "Context Usage Breakdown"),
                    bd.pct,
                    format_tokens(bd.total_used),
                    format_tokens(bd.window)
                ),
                12.0,
                theme.foreground,
            )
            .semibold()
            .grow(),
        ];
        if does_compact && !chat.working {
            head.push(
                button(
                    theme,
                    self.say("压缩对话", "Compact"),
                    Kind::Secondary,
                    on(move |desk| {
                        if let Some(c) = desk.chats.get_mut(&cid_compact) {
                            c.context_open = false;
                        }
                        let op = new_id();
                        desk.client.call(
                            "agentSession.conversationCommand",
                            json!({
                                "sessionId": cid_compact,
                                "envelope": { "sessionId": cid_compact, "clientOperationId": op },
                                "command": "compact",
                                "instructions": "",
                            }),
                            |desk, res| {
                                if let Err(err) = res {
                                    desk.complain(err);
                                }
                            },
                        );
                    }),
                )
                .height(22.0),
            );
        }
        head.push(
            symbol(
                theme,
                "xmark",
                self.say("关闭", "Close"),
                on(move |desk| {
                    if let Some(c) = desk.chats.get_mut(&cid_close) {
                        c.context_open = false;
                    }
                }),
            )
            .size(20.0, 20.0),
        );

        Some(
            column([
                row(head).gap(6.0),
                bar,
                column([
                    metric(
                        self.say("内置提示与工具", "Built-in prompt & tools"),
                        bd.system_and_tools,
                        theme.warning,
                    ),
                    metric(
                        self.say("MCP 工具定义", "MCP tools"),
                        bd.mcp_tools,
                        theme.info.alpha(0.75),
                    ),
                    metric(
                        self.say("对话历史", "Conversation history"),
                        bd.conversation_history,
                        theme.info,
                    ),
                    metric(
                        self.say("缓存命中", "Cache read"),
                        bd.cache_read,
                        theme.success,
                    ),
                    metric(
                        self.say("模型输出", "Output tokens"),
                        bd.output_tokens,
                        theme.primary,
                    ),
                    metric(
                        self.say("自动压缩预留", "Auto-compact reserve"),
                        bd.compact_reserve,
                        theme.muted_foreground.alpha(0.65),
                    ),
                    metric(
                        self.say("剩余可用", "Available"),
                        bd.free_tokens,
                        theme.muted_foreground.alpha(0.35),
                    ),
                ])
                .gap(2.0),
            ])
            .key("context breakdown")
            .name("context breakdown card")
            .gap(8.0)
            .pad(10.0, 12.0, 10.0, 12.0)
            .radius(12.0)
            .border(theme.border)
            .background(theme.card),
        )
    }

    /// Sends a quick non-interrupting guidance message from the interactive Task Board.
    pub(super) fn send_task_board_guidance(&mut self, chat_id: &str, text: &str) {
        let delivery = if self
            .chats
            .get(chat_id)
            .is_some_and(|c| c.working && c.can_inject_steer())
        {
            "steer"
        } else {
            "queue-if-active"
        };
        let op = new_id();
        let body = message(text, &[]);
        self.client.call(
            "agentSession.send",
            json!({
                "sessionId": chat_id,
                "envelope": { "sessionId": chat_id, "clientOperationId": op },
                "body": body,
                "delivery": delivery,
            }),
            |desk, res| {
                if let Err(err) = res {
                    desk.complain(err);
                }
            },
        );
    }

    /// Sends a one-click reply (from Reply Choices or Turn Comments handoff) directly in the chat.
    pub(in crate::desk) fn quick_reply_in_chat(&mut self, chat_id: &str, text: &str) {
        let txt = text.trim().to_owned();
        if txt.is_empty() {
            return;
        }
        self.write_in(chat_id, |it| {
            it.replace_text(txt);
        });
        self.send_chat(chat_id, SendDelivery::Default);
    }

    pub(super) fn toggle_compaction_note(&mut self, chat_id: &str, item_id: &str) {
        if let Some(chat) = self.chats.get_mut(chat_id) {
            if !chat.expanded_compactions.remove(item_id) {
                chat.expanded_compactions.insert(item_id.to_owned());
            }
        }
    }

    /// Calls `net:diagnoseEgress` in the backend and displays real proxy/CA/TCP diagnostics inside the chat.
    pub(super) fn probe_egress_for_chat(&mut self, chat_id: &str) {
        if let Some(chat) = self.chats.get_mut(chat_id) {
            chat.egress_probing = true;
        }
        let cid = chat_id.to_owned();
        self.client
            .ask("net:diagnoseEgress", vec![], move |desk, ans| {
                if let Some(chat) = desk.chats.get_mut(&cid) {
                    chat.egress_probing = false;
                    match ans {
                        Ok(v) => chat.egress_probe = Some(v),
                        Err(e) => {
                            chat.egress_probe = Some(json!({ "error": e }));
                        }
                    }
                }
            });
    }

    /// Downscales oversized composer images into temporary PNGs (preserving originals) and reports MB saved.
    pub(super) fn shrink_chat_images(&mut self, chat_id: &str) {
        let paths: Vec<String> = self
            .chats
            .get(chat_id)
            .map(|c| c.writing.paths())
            .unwrap_or_default();
        if paths.is_empty() {
            return;
        }
        let mut from_bytes = 0u64;
        let mut to_bytes = 0u64;
        let mut next_paths: Vec<String> = Vec::with_capacity(paths.len());
        let dir = std::env::temp_dir().join("gugugaga-img-shrink");
        let _ = std::fs::create_dir_all(&dir);
        for p in &paths {
            let orig_sz = std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
            from_bytes += orig_sz;
            if orig_sz > 350 * 1024 {
                if let Ok(raw) = std::fs::read(p) {
                    if let Some(data) = gugugaga_kit::thumb::png(&raw, 1280.0) {
                        if (data.len() as u64) < orig_sz {
                            let out = dir.join(format!("shrunk-{}.png", new_id()));
                            if std::fs::write(&out, &data).is_ok() {
                                to_bytes += data.len() as u64;
                                next_paths.push(out.to_string_lossy().into_owned());
                                continue;
                            }
                        }
                    }
                }
            }
            to_bytes += orig_sz;
            next_paths.push(p.clone());
        }
        if let Some(chat) = self.chats.get_mut(chat_id) {
            chat.writing.pictures = next_paths
                .iter()
                .map(|p| super::composer::Picture::of_path(p))
                .collect();
            chat.image_shrink_report = Some((from_bytes, to_bytes));
        }
        let msg = if self.chinese {
            format!(
                "已压缩图片：{:.2} MB → {:.2} MB（原图未改动）",
                from_bytes as f64 / 1_048_576.0,
                to_bytes as f64 / 1_048_576.0
            )
        } else {
            format!(
                "Shrunk images: {:.2} MB → {:.2} MB (originals preserved)",
                from_bytes as f64 / 1_048_576.0,
                to_bytes as f64 / 1_048_576.0
            )
        };
        self.tell(msg, None);
    }

    /// Reads a long-pasted text file back into the composer text box and removes the file chip.
    pub(super) fn restore_pasted_text_to_composer(&mut self, chat_id: &str, path: &str) {
        match std::fs::read_to_string(path) {
            Ok(content) => {
                let p = path.to_owned();
                self.write_in(chat_id, |it| {
                    it.pasted_texts.retain(|x| x != &p);
                    if !it.text.is_empty() && !it.text.ends_with('\n') {
                        it.text.push('\n');
                    }
                    it.text.push_str(&content);
                    it.replace_text(it.text.clone());
                });
                self.tree.focus("composer");
            }
            Err(_) => {
                let msg = self
                    .say("无法读取该粘贴文件内容", "Could not read pasted text file")
                    .to_owned();
                self.complain(msg);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn diagnoses_common_egress_and_provider_errors() {
        let region = diagnose_error("403 unsupported_country_region_territory", true).unwrap();
        assert!(region.title.contains("地域"));
        assert!(region.open_models);

        let tls =
            diagnose_error("Error: self signed certificate in certificate chain", false).unwrap();
        assert!(tls.title.contains("TLS"));

        let model = diagnose_error("model_not_found: GPT-99", true).unwrap();
        assert!(model.open_models);

        assert!(diagnose_error("some generic ok text", true).is_none());
    }

    #[test]
    fn extracts_structured_reply_choices_with_recommendations() {
        let reply = "你可以选择下面任一方案继续？\n\n1. **直接重构路由层**（推荐）：彻底消除重复代码\n2. **局部打补丁**：改动最小\n3. **保留现状**：仅补单测";
        let choices = extract_reply_choices(reply);
        assert_eq!(choices.len(), 3);
        assert_eq!(choices[0].mark, "1");
        assert!(choices[0].recommended);
        assert_eq!(choices[0].label, "直接重构路由层");
        assert!(!choices[1].recommended);
        assert_eq!(choices[2].mark, "3");

        // Plain prose without question/choice cue should not trigger spurious buttons.
        assert!(extract_reply_choices("已完成修改。\n1. 更新了 A\n2. 更新了 B").is_empty());
    }

    #[test]
    fn classifies_deliverables_and_parses_context_breakdown() {
        assert_eq!(
            classify_deliverable("/tmp/report.md"),
            Some(DeliverableKind::Doc)
        );
        assert_eq!(
            classify_deliverable("/tmp/chart.png"),
            Some(DeliverableKind::Media)
        );
        assert_eq!(
            classify_deliverable("/tmp/data.csv"),
            Some(DeliverableKind::Data)
        );
        assert_eq!(
            classify_deliverable("/tmp/demo.html"),
            Some(DeliverableKind::Web)
        );
        assert_eq!(
            classify_deliverable("/tmp/bundle.zip"),
            Some(DeliverableKind::Archive)
        );
        assert_eq!(classify_deliverable("/tmp/main.rs"), None);

        let ctx = json!({
            "window": { "tokens": 200_000 },
            "used": {
                "usage": {
                    "inputTokens": 12_000,
                    "cacheReadInputTokens": 30_000,
                    "cacheCreationInputTokens": 4_000,
                    "outputTokens": 4_000
                }
            }
        });
        let bd = parse_context_breakdown(&ctx).unwrap();
        assert_eq!(bd.total_used, 50_000);
        assert_eq!(bd.free_tokens, 150_000);
        assert!((bd.pct - 25.0).abs() < 0.01);
        assert_eq!(format_tokens(50_000), "50.0k");
        assert_eq!(format_tokens(1_250_000), "1.2M");
    }
}
