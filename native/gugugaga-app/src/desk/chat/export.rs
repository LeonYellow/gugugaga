//! Batch 3 Full / Single-Turn Local Conversation Export (`.html`, `.md`, `.json`, `.zip` bundle)
//! with built-in Secret Scanner and one-click secret redaction before saving or copying.

use gugugaga_kit::element::*;
use serde_json::json;

use super::journal::{Body, Journal, Role};
use super::page::moment_full;
use crate::desk::parts::*;
use crate::desk::Desk;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ExportFormat {
    #[default]
    Html,
    Markdown,
    Json,
    Bundle,
}

impl ExportFormat {
    pub const ALL: [Self; 4] = [Self::Html, Self::Markdown, Self::Json, Self::Bundle];

    pub fn label(self, chinese: bool) -> &'static str {
        match (self, chinese) {
            (Self::Html, true) => "独立网页 (.html)",
            (Self::Html, false) => "Standalone HTML",
            (Self::Markdown, true) => "Markdown (.md)",
            (Self::Markdown, false) => "Markdown (.md)",
            (Self::Json, true) => "结构化 JSON",
            (Self::Json, false) => "Structured JSON",
            (Self::Bundle, true) => "完整归档包 (.zip)",
            (Self::Bundle, false) => "Archive Bundle (.zip)",
        }
    }

    pub fn ext(self) -> &'static str {
        match self {
            Self::Html => "html",
            Self::Markdown => "md",
            Self::Json => "json",
            Self::Bundle => "zip",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecretFinding {
    pub kind: &'static str,
    pub masked: String,
    pub raw: String,
}

pub struct ExportModal {
    pub chat_id: String,
    pub turn_item_id: Option<String>,
    pub title: String,
    pub format: ExportFormat,
    pub include_tools: bool,
    pub redact_secrets: bool,
    pub secrets: Vec<SecretFinding>,
    pub preview_md: String,
    pub exported_path: Option<String>,
}

/// Scans text for API keys, tokens, private keys, and credentials prior to export.
pub fn scan_secrets(text: &str) -> Vec<SecretFinding> {
    let mut findings: Vec<SecretFinding> = Vec::new();
    let mut seen = std::collections::HashSet::new();

    let push_match = |findings: &mut Vec<SecretFinding>,
                      seen: &mut std::collections::HashSet<String>,
                      kind: &'static str,
                      raw: &str| {
        if raw.len() < 12 || !seen.insert(raw.to_owned()) {
            return;
        }
        let prefix: String = raw.chars().take(6).collect();
        let suffix: String = raw
            .chars()
            .rev()
            .take(4)
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        findings.push(SecretFinding {
            kind,
            masked: format!("{prefix}••••{suffix}"),
            raw: raw.to_owned(),
        });
    };

    for line in text.lines() {
        if line.contains("BEGIN ") && line.contains("PRIVATE KEY") {
            push_match(&mut findings, &mut seen, "Private Key", line.trim());
        }
        for raw_tok in line.split(|c: char| {
            c.is_whitespace() || matches!(c, '"' | '\'' | '`' | ',' | ';' | '(' | ')' | '[' | ']')
        }) {
            let tok = raw_tok
                .split_once('=')
                .map_or(raw_tok, |(_, v)| v)
                .trim_matches(['"', '\'', '`']);
            if tok.starts_with("sk-ant-") && tok.len() >= 20 {
                push_match(&mut findings, &mut seen, "Anthropic API Key", tok);
            } else if (tok.starts_with("sk-") || tok.starts_with("sk_live_")) && tok.len() >= 20 {
                push_match(&mut findings, &mut seen, "API Secret Key", tok);
            } else if (tok.starts_with("ghp_") || tok.starts_with("github_pat_")) && tok.len() >= 20
            {
                push_match(&mut findings, &mut seen, "GitHub Token", tok);
            } else if tok.starts_with("AKIA")
                && tok.len() == 20
                && tok.chars().all(|c| c.is_ascii_alphanumeric())
            {
                push_match(&mut findings, &mut seen, "AWS Access Key", tok);
            } else if tok.starts_with("AIza") && tok.len() >= 30 {
                push_match(&mut findings, &mut seen, "Google API Key", tok);
            } else if tok.starts_with("xoxb-") || tok.starts_with("xoxp-") {
                push_match(&mut findings, &mut seen, "Slack Token", tok);
            }
        }
    }
    findings
}

/// Replaces all detected secret raw strings with `[REDACTED:<kind>]`.
pub fn redact_text(text: &str, findings: &[SecretFinding]) -> String {
    let mut out = text.to_owned();
    for f in findings {
        out = out.replace(&f.raw, &format!("[REDACTED:{}]", f.kind));
    }
    out
}

/// Collects `(role_label, timestamp_str, text)` entries from a journal (full or single turn).
pub fn collect_export_messages(
    journal: &Journal,
    turn_item_id: Option<&str>,
    include_tools: bool,
) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    let target_user_id: Option<String> = turn_item_id.and_then(|tid| {
        journal.get(tid).and_then(|it| match &it.body {
            Body::Turn(t) => t.user_item_id.clone(),
            _ => None,
        })
    });
    for item in &journal.items {
        if let Some(tid) = turn_item_id {
            let belongs = item.turn.as_deref() == Some(tid)
                || item.id == tid
                || target_user_id.as_deref() == Some(item.id.as_str());
            if !belongs {
                continue;
            }
        }
        let ts = if item.at > 0 {
            moment_full(item.at)
        } else {
            String::new()
        };
        match &item.body {
            Body::Said {
                role: Role::User,
                text,
                ..
            } => {
                if !text.trim().is_empty() {
                    out.push(("User".into(), ts, text.clone()));
                }
            }
            Body::Said {
                role: Role::Agent,
                text,
                ..
            } => {
                if !text.trim().is_empty() {
                    out.push(("Assistant".into(), ts, text.clone()));
                }
            }
            Body::Tool(tool) if include_tools => {
                let summary = format!(
                    "Tool `{}` ({:?})\n```\n{}\n```",
                    tool.name,
                    tool.state,
                    tool.output.chars().take(600).collect::<String>()
                );
                out.push(("Tool".into(), ts, summary));
            }
            _ => {}
        }
    }
    out
}

pub fn render_export_markdown(title: &str, msgs: &[(String, String, String)]) -> String {
    let mut md = format!("# {title}\n\n");
    for (role, ts, body) in msgs {
        if ts.is_empty() {
            md.push_str(&format!("## {role}\n\n{body}\n\n---\n\n"));
        } else {
            md.push_str(&format!("## {role} ({ts})\n\n{body}\n\n---\n\n"));
        }
    }
    md
}

use gugugaga_core::util::escape_html;

pub fn render_export_html(title: &str, msgs: &[(String, String, String)], dark: bool) -> String {
    let (bg, card, fg, muted, border) = if dark {
        ("#0f1115", "#171a21", "#eceef2", "#8e96a4", "#272c36")
    } else {
        ("#f7f8fa", "#ffffff", "#181a1f", "#646b78", "#e2e5ec")
    };
    let mut sections = String::new();
    for (role, ts, body) in msgs {
        let is_user = role == "User";
        let pill_bg = if is_user { "#2563eb22" } else { "#10b98122" };
        let pill_fg = if is_user { "#3b82f6" } else { "#10b981" };
        sections.push_str(&format!(
            "<article class=\"msg\"><header><span class=\"role\" style=\"background:{pill_bg};color:{pill_fg}\">{}</span><time>{}</time></header><pre class=\"body\">{}</pre></article>\n",
            escape_html(role),
            escape_html(ts),
            escape_html(body),
        ));
    }
    format!(
        "<!doctype html>\n<html lang=\"zh-CN\"><head><meta charset=\"utf-8\"/><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"/><title>{}</title>\
        <style>body{{margin:0;background:{bg};color:{fg};font:15px/1.65 -apple-system,BlinkMacSystemFont,sans-serif;padding:32px 16px}}\
        main{{max-width:820px;margin:0 auto}}h1{{font-size:22px;margin:0 0 20px}}.msg{{background:{card};border:1px solid {border};border-radius:12px;padding:16px 18px;margin-bottom:14px}}\
        .msg header{{display:flex;justify-content:space-between;align-items:center;margin-bottom:10px}}.role{{font-size:12px;font-weight:600;padding:2px 8px;border-radius:999px}}\
        time{{font-size:12px;color:{muted}}}.body{{margin:0;white-space:pre-wrap;word-break:break-word;font-family:inherit}}footer{{margin-top:24px;text-align:center;font-size:12px;color:{muted}}}</style></head>\
        <body><main><h1>{}</h1>{sections}<footer>Exported from GuguGaga</footer></main></body></html>",
        escape_html(title),
        escape_html(title),
    )
}

pub fn render_export_json(title: &str, msgs: &[(String, String, String)]) -> String {
    let entries: Vec<_> = msgs
        .iter()
        .map(|(role, ts, text)| json!({ "role": role, "timestamp": ts, "content": text }))
        .collect();
    serde_json::to_string_pretty(&json!({
        "title": title,
        "exportedBy": "GuguGaga",
        "messages": entries,
    }))
    .unwrap_or_default()
}

/// Writes a minimal uncompressed (STORE) standard ZIP archive containing `(filename, bytes)` entries.
pub fn build_store_zip(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in files {
        let offset = out.len() as u32;
        let crc = crc32(data);
        let len = data.len() as u32;
        let nbytes = name.as_bytes();
        let nlen = nbytes.len() as u16;
        // Local file header
        out.extend_from_slice(&0x04034b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // STORE
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&nlen.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(nbytes);
        out.extend_from_slice(data);

        // Central directory header
        central.extend_from_slice(&0x02014b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&len.to_le_bytes());
        central.extend_from_slice(&len.to_le_bytes());
        central.extend_from_slice(&nlen.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(nbytes);
    }
    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    out.extend_from_slice(&central);
    // End of central directory
    let count = files.len() as u16;
    out.extend_from_slice(&0x06054b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

impl Desk {
    pub(in crate::desk) fn open_export_modal(&mut self, chat_id: &str, turn_item_id: Option<&str>) {
        let Some(chat) = self.chats.get(chat_id) else {
            return;
        };
        let title = self
            .chat_names
            .get(chat_id)
            .filter(|s| !s.trim().is_empty())
            .cloned()
            .or_else(|| {
                self.global_chats
                    .get(chat_id)
                    .map(|g| g.display_title(self.chinese))
            })
            .unwrap_or_else(|| self.say("对话导出", "Conversation Export").to_owned());
        let msgs = {
            let book = chat.book.borrow();
            collect_export_messages(&book.journal, turn_item_id, false)
        };
        let md = render_export_markdown(&title, &msgs);
        let secrets = scan_secrets(&md);
        let redact = !secrets.is_empty();
        self.uncover();
        self.export_modal = Some(ExportModal {
            chat_id: chat_id.to_owned(),
            turn_item_id: turn_item_id.map(ToOwned::to_owned),
            title,
            format: ExportFormat::Html,
            include_tools: false,
            redact_secrets: redact,
            secrets,
            preview_md: md,
            exported_path: None,
        });
    }

    fn refresh_export_preview(&mut self) {
        let Some(modal) = self.export_modal.as_ref() else {
            return;
        };
        let (cid, tid, title, inc) = (
            modal.chat_id.clone(),
            modal.turn_item_id.clone(),
            modal.title.clone(),
            modal.include_tools,
        );
        let Some(chat) = self.chats.get(&cid) else {
            return;
        };
        let msgs = {
            let book = chat.book.borrow();
            collect_export_messages(&book.journal, tid.as_deref(), inc)
        };
        let md = render_export_markdown(&title, &msgs);
        let secrets = scan_secrets(&md);
        if let Some(m) = self.export_modal.as_mut() {
            m.preview_md = md;
            m.secrets = secrets;
        }
    }

    fn perform_export(&mut self, copy_only: bool) {
        let Some(modal) = self.export_modal.as_ref() else {
            return;
        };
        let Some(chat) = self.chats.get(&modal.chat_id) else {
            return;
        };
        let mut msgs = {
            let book = chat.book.borrow();
            collect_export_messages(
                &book.journal,
                modal.turn_item_id.as_deref(),
                modal.include_tools,
            )
        };
        if modal.redact_secrets && !modal.secrets.is_empty() {
            for (_, _, body) in &mut msgs {
                *body = redact_text(body, &modal.secrets);
            }
        }
        let title = modal.title.clone();
        let format = modal.format;
        let dark = self.theme.dark;
        let md = render_export_markdown(&title, &msgs);
        let html = render_export_html(&title, &msgs, dark);
        let json_str = render_export_json(&title, &msgs);

        if copy_only {
            let text = match format {
                ExportFormat::Html => html,
                ExportFormat::Json => json_str,
                ExportFormat::Markdown | ExportFormat::Bundle => md,
            };
            gugugaga_kit::clipboard::write(&text);
            let msg = self
                .say(
                    "已复制导出内容到剪贴板",
                    "Exported content copied to clipboard",
                )
                .to_owned();
            self.tell(msg, None);
            return;
        }

        let safe_stem: String = title
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '-'
                }
            })
            .take(40)
            .collect::<String>()
            .trim_matches('-')
            .to_owned();
        let stem = if safe_stem.is_empty() {
            "gugugaga-chat".into()
        } else {
            safe_stem
        };
        let dir = crate::platform::home_dir().join("Downloads");
        let _ = std::fs::create_dir_all(&dir);
        let stamp = crate::backend::now() / 1000;
        let path = dir.join(format!("{stem}-{stamp}.{}", format.ext()));
        let bytes: Vec<u8> = match format {
            ExportFormat::Html => html.into_bytes(),
            ExportFormat::Markdown => md.into_bytes(),
            ExportFormat::Json => json_str.into_bytes(),
            ExportFormat::Bundle => build_store_zip(&[
                ("conversation.html", html.as_bytes()),
                ("conversation.md", md.as_bytes()),
                ("conversation.json", json_str.as_bytes()),
            ]),
        };
        match std::fs::write(&path, &bytes) {
            Ok(_) => {
                let p_str = path.to_string_lossy().into_owned();
                if let Some(m) = self.export_modal.as_mut() {
                    m.exported_path = Some(p_str.clone());
                }
                let msg = if self.chinese {
                    format!("已导出到 {p_str}")
                } else {
                    format!("Exported to {p_str}")
                };
                let reveal_p = p_str.clone();
                let open_lbl = self.reveal_in_files().to_owned();
                self.tell(
                    msg,
                    Some((
                        open_lbl,
                        on(move |desk| {
                            desk.client.tell("shell:openInFileManager", json!(reveal_p));
                        }),
                    )),
                );
            }
            Err(err) => self.complain(format!("导出失败: {err}")),
        }
    }

    pub(in crate::desk) fn export_modal_layer(&self) -> Option<Element> {
        let modal = self.export_modal.as_ref()?;
        let theme = &self.theme;
        let scope_lbl = if modal.turn_item_id.is_some() {
            self.say("导出单轮对话", "Export Single Turn")
        } else {
            self.say("导出完整对话", "Export Conversation")
        };
        let header = row([
            icon("square.and.arrow.up", 14.0, theme.primary),
            words(scope_lbl, 14.0, theme.foreground).semibold().grow(),
            symbol(
                theme,
                "xmark",
                self.say("关闭", "Close"),
                on(|desk| desk.export_modal = None),
            ),
        ])
        .gap(8.0)
        .pad(12.0, 14.0, 10.0, 14.0);

        let fmt_chips: Vec<Element> = ExportFormat::ALL
            .iter()
            .map(|f| {
                let active = modal.format == *f;
                let fv = *f;
                row([words(
                    f.label(self.chinese),
                    11.5,
                    if active {
                        theme.primary_foreground
                    } else {
                        theme.foreground
                    },
                )
                .medium()])
                .name(format!("export format {:?}", f))
                .height(26.0)
                .pad_x(10.0)
                .radius(7.0)
                .background(if active {
                    theme.primary
                } else {
                    theme.muted.alpha(0.6)
                })
                .hover(if active { theme.primary } else { theme.accent })
                .on_click(on(move |desk| {
                    if let Some(m) = desk.export_modal.as_mut() {
                        m.format = fv;
                    }
                }))
            })
            .collect();

        let mut body: Vec<Element> = vec![
            words(
                self.say("选择导出格式", "Export Format"),
                12.0,
                theme.muted_foreground,
            )
            .medium(),
            row(fmt_chips).gap(6.0).wrap(),
        ];

        // Include tools toggle
        let inc_on = modal.include_tools;
        body.push(
            row([
                icon(
                    if inc_on {
                        "checkmark.square.fill"
                    } else {
                        "square"
                    },
                    13.0,
                    if inc_on {
                        theme.primary
                    } else {
                        theme.muted_foreground
                    },
                ),
                words(
                    self.say(
                        "包含工具调用与终端输出摘要",
                        "Include tool calls & output summaries",
                    ),
                    12.0,
                    theme.foreground,
                ),
            ])
            .gap(7.0)
            .height(26.0)
            .pad_x(4.0)
            .radius(6.0)
            .hover(theme.accent.alpha(0.5))
            .on_click(on(|desk| {
                if let Some(m) = desk.export_modal.as_mut() {
                    m.include_tools = !m.include_tools;
                }
                desk.refresh_export_preview();
            })),
        );

        // Secret scanner alert card!
        if !modal.secrets.is_empty() {
            let red_on = modal.redact_secrets;
            let warn_title = if self.chinese {
                format!(
                    "敏感信息扫描：检测到 {} 处疑似密钥/令牌",
                    modal.secrets.len()
                )
            } else {
                format!(
                    "Secret Scanner: detected {} potential keys/tokens",
                    modal.secrets.len()
                )
            };
            let list_txt = modal
                .secrets
                .iter()
                .take(4)
                .map(|s| format!("• {} ({})", s.kind, s.masked))
                .collect::<Vec<_>>()
                .join("\n");
            body.push(
                column([
                    row([
                        icon("exclamationmark.shield.fill", 14.0, theme.warning),
                        words(warn_title, 12.5, theme.warning).semibold().grow(),
                        row([
                            icon(
                                if red_on {
                                    "checkmark.square.fill"
                                } else {
                                    "square"
                                },
                                12.0,
                                theme.warning,
                            ),
                            words(self.say("自动脱敏", "Auto-redact"), 11.5, theme.foreground)
                                .medium(),
                        ])
                        .gap(4.0)
                        .height(22.0)
                        .pad_x(6.0)
                        .radius(5.0)
                        .hover(theme.accent)
                        .on_click(on(|desk| {
                            if let Some(m) = desk.export_modal.as_mut() {
                                m.redact_secrets = !m.redact_secrets;
                            }
                        })),
                    ])
                    .gap(6.0),
                    words(list_txt, 11.5, theme.muted_foreground)
                        .mono()
                        .lines(5),
                ])
                .name("secret scanner warning")
                .gap(6.0)
                .pad(9.0, 11.0, 9.0, 11.0)
                .radius(9.0)
                .border(theme.warning.alpha(0.45))
                .background(theme.warning.alpha(0.10)),
            );
        } else {
            body.push(
                row([
                    icon("checkmark.shield.fill", 13.0, theme.success),
                    words(
                        self.say(
                            "敏感信息扫描通过：未发现 API Key 或私钥泄露风险",
                            "Secret Scanner passed: no API keys or private keys detected",
                        ),
                        11.5,
                        theme.success,
                    ),
                ])
                .gap(6.0)
                .pad(6.0, 10.0, 6.0, 10.0)
                .radius(8.0)
                .background(theme.success.alpha(0.10)),
            );
        }

        // Content preview snippet
        let preview_txt = if modal.redact_secrets && !modal.secrets.is_empty() {
            redact_text(&modal.preview_md, &modal.secrets)
        } else {
            modal.preview_md.clone()
        };
        let snippet: String = preview_txt.chars().take(900).collect();
        body.push(
            scroll([words(snippet, 11.5, theme.muted_foreground)
                .mono()
                .lines(24)
                .pad(8.0, 10.0, 8.0, 10.0)])
            .up_to(160.0)
            .radius(8.0)
            .border(theme.border)
            .background(theme.muted.alpha(0.35)),
        );

        if let Some(p) = &modal.exported_path {
            body.push(
                row([
                    icon("checkmark.circle.fill", 12.5, theme.success),
                    words(p, 11.5, theme.success).mono().shrink(),
                ])
                .gap(6.0),
            );
        }

        let footer = row([
            space(),
            button(
                theme,
                self.say("取消", "Cancel"),
                Kind::Quiet,
                on(|desk| desk.export_modal = None),
            ),
            button(
                theme,
                self.say("复制内容", "Copy"),
                Kind::Secondary,
                on(|desk| desk.perform_export(true)),
            ),
            button(
                theme,
                self.say("保存到下载目录", "Save to Downloads"),
                Kind::Primary,
                on(|desk| desk.perform_export(false)),
            )
            .name("confirm export save"),
        ])
        .gap(8.0)
        .pad(10.0, 14.0, 12.0, 14.0);

        let panel = column([
            header,
            line(theme.border),
            column(body).gap(10.0).pad(12.0, 14.0, 12.0, 14.0),
            line(theme.border),
            footer,
        ])
        .width((self.size.width - 80.0).clamp(480.0, 660.0));
        Some(floating(theme, "export modal", panel))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_and_redacts_common_api_secrets() {
        let sample = "Here is key sk-ant-api03-abcdef1234567890xyz and AKIAIOSFODNN7EXAMPLE and ghp_1234567890abcdefghij";
        let hits = scan_secrets(sample);
        assert_eq!(hits.len(), 3);
        let cleaned = redact_text(sample, &hits);
        assert!(!cleaned.contains("sk-ant-api03"));
        assert!(!cleaned.contains("AKIAIOSFODNN7EXAMPLE"));
        assert!(cleaned.contains("[REDACTED:Anthropic API Key]"));
    }

    #[test]
    fn builds_valid_store_zip_archive() {
        let zip = build_store_zip(&[("a.txt", b"hello"), ("b.md", b"# world")]);
        assert!(zip.starts_with(b"PK\x03\x04"));
        assert!(zip.windows(4).any(|w| w == b"PK\x05\x06"));
    }
}
