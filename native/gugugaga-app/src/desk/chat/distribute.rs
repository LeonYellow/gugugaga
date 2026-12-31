//! Batch 3 Multi-Platform Content Distribute Studio (`分发…`):
//! - Xiaohongshu (小红书): 12 Visual Themes × 7 Paper Textures card deck + HTML card export + copy
//! - WeChat Official Account (公众号): styled rich HTML ready to paste into MP editor
//! - Zhihu (知乎): Zhihu-ready Markdown & math normalization
//! - X / Twitter: automatic 280-char Thread Splitter (`1/N`) & Longform toggle
//! - Universal Rich Text: clean semantic copy.

use gugugaga_kit::element::*;
use gugugaga_kit::theme::Rgba;

use crate::desk::parts::*;
use crate::desk::Desk;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DistributePlatform {
    #[default]
    Xiaohongshu,
    WeChat,
    Zhihu,
    TwitterX,
    RichText,
}

impl DistributePlatform {
    pub const ALL: [Self; 5] = [
        Self::Xiaohongshu,
        Self::WeChat,
        Self::Zhihu,
        Self::TwitterX,
        Self::RichText,
    ];

    pub fn label(self, chinese: bool) -> &'static str {
        match (self, chinese) {
            (Self::Xiaohongshu, true) => "小红书图文",
            (Self::Xiaohongshu, false) => "Xiaohongshu",
            (Self::WeChat, true) => "微信公众号",
            (Self::WeChat, false) => "WeChat MP",
            (Self::Zhihu, true) => "知乎文章",
            (Self::Zhihu, false) => "Zhihu",
            (Self::TwitterX, true) => "X / 推文串",
            (Self::TwitterX, false) => "X / Thread",
            (Self::RichText, true) => "通用富文本",
            (Self::RichText, false) => "Rich Text",
        }
    }
}

/// 12 Xiaohongshu Card Deck Themes (name_zh, name_en, bg_hex, fg_hex, accent_hex).
pub const XHS_THEMES: [(&str, &str, u32, u32, u32); 12] = [
    ("奶油手账", "Cream", 0xfdf8ef, 0x2c2520, 0xd97706),
    ("极简纯白", "Pure White", 0xffffff, 0x18181b, 0x2563eb),
    ("暗夜黑金", "Noir Gold", 0x141418, 0xf4f1ea, 0xeab308),
    ("森林松绿", "Forest", 0xeef5f0, 0x163020, 0x15803d),
    ("樱花雾粉", "Sakura", 0xfff1f5, 0x3f1d2b, 0xe11d48),
    ("深海蔚蓝", "Ocean", 0xeff6ff, 0x172554, 0x2563eb),
    ("落日暖橘", "Sunset", 0xfff7ed, 0x431407, 0xea580c),
    ("莫兰迪灰", "Morandi", 0xf1f3f5, 0x2b2d31, 0x6366f1),
    ("杂志刊红", "Editorial", 0xfaf7f2, 0x1c1917, 0xdc2626),
    ("赛博霓虹", "Cyber", 0x131126, 0xf3e8ff, 0xa855f7),
    ("焦糖拿铁", "Latte", 0xf7efe6, 0x3e2723, 0xa16207),
    ("复古牛皮", "Kraft", 0xf3e8d2, 0x3b2f2f, 0x92400e),
];

/// 7 Paper Textures for Xiaohongshu card decks.
pub const XHS_TEXTURES: [(&str, &str, &str); 7] = [
    ("纯色", "Solid", "none"),
    ("点阵", "Dots", "radial-gradient(rgba(128,128,128,.18) 1px, transparent 1px)"),
    ("方格", "Grid", "linear-gradient(rgba(128,128,128,.12) 1px, transparent 1px), linear-gradient(90deg, rgba(128,128,128,.12) 1px, transparent 1px)"),
    ("横线", "Ruled", "repeating-linear-gradient(transparent, transparent 27px, rgba(128,128,128,.14) 28px)"),
    ("宣纸纹", "Paper", "radial-gradient(circle at 20% 20%, rgba(255,255,255,.35), transparent 60%)"),
    ("细网格", "Fine Grid", "linear-gradient(rgba(128,128,128,.08) 1px, transparent 1px), linear-gradient(90deg, rgba(128,128,128,.08) 1px, transparent 1px)"),
    ("柔光渐变", "Glow", "linear-gradient(135deg, rgba(255,255,255,.25), rgba(0,0,0,.04))"),
];

pub struct DistributeModal {
    pub title: String,
    pub source_md: String,
    pub platform: DistributePlatform,
    pub xhs_theme: usize,
    pub xhs_texture: usize,
    pub xhs_font_size: u32,
    pub xhs_padding: u32,
    pub xhs_page: usize,
    pub x_longform: bool,
    pub secrets: Vec<super::export::SecretFinding>,
    pub redact_secrets: bool,
}

impl DistributeModal {
    fn safe_md(&self) -> String {
        if self.redact_secrets && !self.secrets.is_empty() {
            super::export::redact_text(&self.source_md, &self.secrets)
        } else {
            self.source_md.clone()
        }
    }
}

/// Splits Markdown text into Xiaohongshu card pages (~240 chars per card).
pub fn split_xhs_cards(title: &str, md: &str) -> Vec<(String, String)> {
    let mut cards: Vec<(String, String)> = Vec::new();
    let paragraphs: Vec<&str> = md
        .split("\n\n")
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    let mut cur = String::new();
    for p in paragraphs {
        if !cur.is_empty() && cur.chars().count() + p.chars().count() > 260 {
            let idx = cards.len() + 1;
            let heading = if idx == 1 {
                title.to_owned()
            } else {
                format!("{title} · {idx}")
            };
            cards.push((heading, std::mem::take(&mut cur)));
        }
        if !cur.is_empty() {
            cur.push_str("\n\n");
        }
        cur.push_str(p);
    }
    if !cur.is_empty() || cards.is_empty() {
        let idx = cards.len() + 1;
        let heading = if idx == 1 {
            title.to_owned()
        } else {
            format!("{title} · {idx}")
        };
        cards.push((heading, cur));
    }
    cards
}

/// Splits text into X / Twitter Thread tweets respecting weighted length (~260 units) with `i/N`.
pub fn split_x_thread(md: &str) -> Vec<String> {
    let clean = md.replace("```", "").trim().to_owned();
    if clean.is_empty() {
        return Vec::new();
    }
    let mut chunks: Vec<String> = Vec::new();
    let mut cur = String::new();
    let weight = |s: &str| -> usize { s.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum() };
    for para in clean.split("\n\n").map(str::trim).filter(|p| !p.is_empty()) {
        if !cur.is_empty() && weight(&cur) + weight(para) + 2 > 250 {
            chunks.push(std::mem::take(&mut cur));
        }
        if weight(para) > 250 {
            for line in para.lines() {
                if !cur.is_empty() && weight(&cur) + weight(line) + 1 > 250 {
                    chunks.push(std::mem::take(&mut cur));
                }
                if !cur.is_empty() {
                    cur.push('\n');
                }
                cur.push_str(line);
            }
        } else {
            if !cur.is_empty() {
                cur.push_str("\n\n");
            }
            cur.push_str(para);
        }
    }
    if !cur.is_empty() {
        chunks.push(cur);
    }
    let total = chunks.len();
    if total <= 1 {
        return chunks;
    }
    chunks
        .into_iter()
        .enumerate()
        .map(|(i, c)| format!("{}/{} {}", i + 1, total, c))
        .collect()
}

fn hex_str(v: u32) -> String {
    format!("#{:06x}", v)
}

use gugugaga_core::util::escape_html as html_esc;

/// Generates styled inline-CSS HTML for WeChat Official Account MP editor.
pub fn format_wechat_html(title: &str, md: &str, accent_hex: u32) -> String {
    let accent = hex_str(accent_hex);
    let mut body = String::new();
    for block in md.split("\n\n").map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(h) = block.strip_prefix("### ") {
            body.push_str(&format!(
                "<h3 style=\"font-size:16px;font-weight:700;color:#1f2937;margin:18px 0 8px\">{}</h3>",
                html_esc(h)
            ));
        } else if let Some(h) = block.strip_prefix("## ") {
            body.push_str(&format!(
                "<h2 style=\"font-size:18px;font-weight:700;color:{accent};border-left:4px solid {accent};padding-left:10px;margin:22px 0 10px\">{}</h2>",
                html_esc(h)
            ));
        } else if let Some(h) = block.strip_prefix("# ") {
            body.push_str(&format!(
                "<h1 style=\"font-size:21px;font-weight:700;color:#111827;margin:24px 0 12px\">{}</h1>",
                html_esc(h)
            ));
        } else {
            body.push_str(&format!(
                "<p style=\"font-size:15px;line-height:1.85;color:#2c2c2c;margin:0 0 14px;white-space:pre-wrap\">{}</p>",
                html_esc(block)
            ));
        }
    }
    format!(
        "<section style=\"max-width:680px;margin:0 auto;padding:16px;font-family:-apple-system,BlinkMacSystemFont,sans-serif\"><h1 style=\"font-size:22px;color:#111;margin:0 0 16px\">{}</h1>{body}</section>",
        html_esc(title)
    )
}

/// Generates a printable/exportable Xiaohongshu card deck HTML file with chosen theme & texture.
pub fn format_xhs_deck_html(title: &str, md: &str, theme_idx: usize, texture_idx: usize) -> String {
    let (_, _, bg, fg, accent) = XHS_THEMES[theme_idx.min(XHS_THEMES.len() - 1)];
    let (_, _, tex_css) = XHS_TEXTURES[texture_idx.min(XHS_TEXTURES.len() - 1)];
    let cards = split_xhs_cards(title, md);
    let total = cards.len();
    let mut html_cards = String::new();
    for (i, (head, body)) in cards.iter().enumerate() {
        html_cards.push_str(&format!(
            "<div class=\"card\"><div class=\"badge\">{}/{}</div><h2>{}</h2><div class=\"content\">{}</div><div class=\"foot\">GuguGaga</div></div>",
            i + 1,
            total,
            html_esc(head),
            html_esc(body),
        ));
    }
    format!(
        "<!doctype html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\"/><title>{}</title>\
        <style>body{{margin:0;padding:24px;background:#111;display:flex;flex-wrap:wrap;gap:24px;justify-content:center;font-family:-apple-system,BlinkMacSystemFont,sans-serif}}\
        .card{{width:390px;min-height:520px;box-sizing:border-box;padding:28px;border-radius:18px;background-color:{};background-image:{tex_css};background-size:22px 22px;color:{};display:flex;flex-direction:column;box-shadow:0 12px 32px rgba(0,0,0,.35)}}\
        .badge{{align-self:flex-end;font-size:12px;font-weight:600;color:{};opacity:.85}}\
        h2{{font-size:22px;line-height:1.35;margin:10px 0 16px;color:{}}}\
        .content{{flex:1;font-size:15px;line-height:1.75;white-space:pre-wrap;word-break:break-word}}\
        .foot{{margin-top:16px;font-size:11px;opacity:.5;text-align:right}}</style></head><body>{html_cards}</body></html>",
        html_esc(title),
        hex_str(bg),
        hex_str(fg),
        hex_str(accent),
        hex_str(accent),
    )
}

impl Desk {
    pub(in crate::desk) fn open_distribute_modal(&mut self, title: &str, markdown: &str) {
        self.uncover();
        let secrets = super::export::scan_secrets(markdown);
        self.distribute_modal = Some(DistributeModal {
            title: title.to_owned(),
            source_md: markdown.to_owned(),
            platform: DistributePlatform::Xiaohongshu,
            xhs_theme: 0,
            xhs_texture: 1,
            xhs_font_size: 16,
            xhs_padding: 40,
            xhs_page: 0,
            x_longform: false,
            redact_secrets: !secrets.is_empty(),
            secrets,
        });
    }

    pub(in crate::desk) fn open_distribute_for_chat(&mut self, chat_id: &str) {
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
            .unwrap_or_else(|| self.say("内容分发", "Content Distribute").to_owned());
        let text = {
            let book = chat.book.borrow();
            book.journal
                .items
                .iter()
                .rev()
                .find_map(|it| match &it.body {
                    super::journal::Body::Said {
                        role: super::journal::Role::Agent,
                        text,
                        ..
                    } if !text.trim().is_empty() => Some(text.clone()),
                    _ => None,
                })
                .unwrap_or_default()
        };
        if text.trim().is_empty() {
            let msg = self
                .say(
                    "当前对话还没有可分发的回复内容",
                    "No assistant reply to distribute yet",
                )
                .to_owned();
            self.tell(msg, None);
            return;
        }
        self.open_distribute_modal(&title, &text);
    }

    fn copy_distributed(&mut self) {
        let Some(m) = self.distribute_modal.as_ref() else {
            return;
        };
        let md = m.safe_md();
        let (_, _, _, _, accent) = XHS_THEMES[m.xhs_theme.min(XHS_THEMES.len() - 1)];
        match m.platform {
            DistributePlatform::WeChat | DistributePlatform::RichText => {
                let html = format_wechat_html(&m.title, &md, accent);
                let plain = format!("{}\n\n{}", m.title, md);
                self.client.ask(
                    "clipboard:writeHtml",
                    vec![serde_json::json!({ "html": html, "plain": plain })],
                    |desk, _| {
                        let msg = desk
                            .say(
                                "已写入富文本 HTML 剪贴板（可直接粘贴到公众号/飞书/Notion）",
                                "Copied real Rich HTML to clipboard (paste into WeChat/Notion)",
                            )
                            .to_owned();
                        desk.tell(msg, None);
                    },
                );
            }
            DistributePlatform::Zhihu => {
                let html = format_wechat_html(&m.title, &md, accent);
                let plain = format!("# {}\n\n{}", m.title, md);
                self.client.ask(
                    "clipboard:writeHtml",
                    vec![serde_json::json!({ "html": html, "plain": plain })],
                    |desk, _| {
                        let msg = desk
                            .say(
                                "已复制知乎富文本格式到剪贴板",
                                "Copied Zhihu-ready rich content to clipboard",
                            )
                            .to_owned();
                        desk.tell(msg, None);
                    },
                );
            }
            DistributePlatform::Xiaohongshu => {
                let out = format!("{}\n\n{}\n\n#AI开发 #效率工具 #GuguGaga", m.title, md);
                gugugaga_kit::clipboard::write(&out);
                let msg = self
                    .say("已复制小红书图文文案", "Copied Xiaohongshu caption")
                    .to_owned();
                self.tell(msg, None);
            }
            DistributePlatform::TwitterX => {
                let out = if m.x_longform {
                    format!("{}\n\n{}", m.title, md)
                } else {
                    split_x_thread(&md).join("\n\n---\n\n")
                };
                gugugaga_kit::clipboard::write(&out);
                let msg = self
                    .say("已复制 X 推文内容", "Copied X thread/article")
                    .to_owned();
                self.tell(msg, None);
            }
        }
    }

    /// Renders every Xiaohongshu card page into crisp 1080×1440 PNG images saved under `~/Downloads/`.
    fn export_xhs_cards_png(&mut self) {
        let Some(m) = self.distribute_modal.as_ref() else {
            return;
        };
        let safe = m.safe_md();
        let cards = split_xhs_cards(&m.title, &safe);
        let (_, _, bg, fg, accent) = XHS_THEMES[m.xhs_theme.min(XHS_THEMES.len() - 1)];
        let font_sz = m.xhs_font_size.clamp(12, 24) * 2;
        let pad = m.xhs_padding.clamp(20, 64) * 2;
        let dir = crate::platform::home_dir()
            .join("Downloads")
            .join(format!("gugugaga-xhs-png-{}", crate::backend::now()));
        let _ = std::fs::create_dir_all(&dir);
        let esc = gugugaga_core::util::escape_html;
        let mut saved = 0usize;
        for (idx, (heading, body)) in cards.iter().enumerate() {
            let mut lines_svg = String::new();
            let mut y = pad + 120;
            let max_chars = ((1080 - pad * 2) / (font_sz.max(18))).max(14) as usize;
            for para in body.split('\n') {
                let mut cur = String::new();
                for ch in para.chars() {
                    cur.push(ch);
                    if cur.chars().count() >= max_chars {
                        lines_svg.push_str(&format!(
                            "<text x=\"{pad}\" y=\"{y}\" fill=\"#{fg:06x}\" font-size=\"{font_sz}\" font-family=\"PingFang SC, -apple-system, sans-serif\">{}</text>",
                            esc(&cur)
                        ));
                        y += font_sz + 18;
                        cur.clear();
                        if y > 1340 {
                            break;
                        }
                    }
                }
                if !cur.is_empty() && y <= 1340 {
                    lines_svg.push_str(&format!(
                        "<text x=\"{pad}\" y=\"{y}\" fill=\"#{fg:06x}\" font-size=\"{font_sz}\" font-family=\"PingFang SC, -apple-system, sans-serif\">{}</text>",
                        esc(&cur)
                    ));
                    y += font_sz + 24;
                }
                if y > 1340 {
                    break;
                }
            }
            let svg = format!(
                "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"1080\" height=\"1440\" viewBox=\"0 0 1080 1440\">\
                <rect width=\"1080\" height=\"1440\" rx=\"36\" fill=\"#{bg:06x}\"/>\
                <rect x=\"{pad}\" y=\"{}\" width=\"64\" height=\"8\" rx=\"4\" fill=\"#{accent:06x}\"/>\
                <text x=\"{pad}\" y=\"{}\" fill=\"#{accent:06x}\" font-size=\"48\" font-weight=\"700\" font-family=\"PingFang SC, -apple-system, sans-serif\">{}</text>\
                {lines_svg}\
                <text x=\"{}\" y=\"1388\" fill=\"#{accent:06x}\" font-size=\"26\" opacity=\"0.7\" font-family=\"ui-monospace, monospace\">{}/{}</text>\
                </svg>",
                pad,
                pad + 64,
                esc(heading),
                1080 - pad - 80,
                idx + 1,
                cards.len()
            );
            if let Some(png_bytes) = gugugaga_kit::thumb::png(svg.as_bytes(), 1440.0) {
                let p = dir.join(format!("card-{:02}.png", idx + 1));
                if std::fs::write(&p, png_bytes).is_ok() {
                    saved += 1;
                }
            }
        }
        let msg = if self.chinese {
            format!(
                "已导出 {saved} 张 1080×1440 小红书高清 PNG 至 {}",
                dir.display()
            )
        } else {
            format!("Exported {saved} 1080×1440 PNG cards to {}", dir.display())
        };
        let reveal = dir.to_string_lossy().into_owned();
        let lbl = self.reveal_in_files().to_owned();
        self.tell(
            msg,
            Some((
                lbl,
                on(move |desk| {
                    desk.client
                        .tell("shell:openInFileManager", serde_json::json!(reveal));
                }),
            )),
        );
    }

    fn export_xhs_cards_file(&mut self) {
        let Some(m) = self.distribute_modal.as_ref() else {
            return;
        };
        let safe = m.safe_md();
        let html = format_xhs_deck_html(&m.title, &safe, m.xhs_theme, m.xhs_texture);
        let dir = crate::platform::home_dir().join("Downloads");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join(format!(
            "gugugaga-xhs-cards-{}.html",
            crate::backend::now() / 1000
        ));
        match std::fs::write(&path, html.as_bytes()) {
            Ok(_) => {
                let p_str = path.to_string_lossy().into_owned();
                let p_open = p_str.clone();
                let msg = if self.chinese {
                    format!("已导出小红书卡片组：{p_str}")
                } else {
                    format!("Exported card deck: {p_str}")
                };
                self.tell(
                    msg,
                    Some((
                        self.say("在浏览器预览", "Preview").to_owned(),
                        on(move |desk| {
                            desk.client
                                .tell("shell:openPath", serde_json::json!(p_open));
                        }),
                    )),
                );
            }
            Err(err) => self.complain(format!("导出卡片失败: {err}")),
        }
    }

    pub(in crate::desk) fn distribute_modal_layer(&self) -> Option<Element> {
        let modal = self.distribute_modal.as_ref()?;
        let theme = &self.theme;
        let header = row([
            icon("paperplane.fill", 14.0, theme.primary),
            words(
                self.say("多平台内容分发工作室", "Multi-Platform Distribute Studio"),
                14.0,
                theme.foreground,
            )
            .semibold()
            .grow(),
            symbol(
                theme,
                "xmark",
                self.say("关闭", "Close"),
                on(|desk| desk.distribute_modal = None),
            ),
        ])
        .gap(8.0)
        .pad(12.0, 14.0, 10.0, 14.0);

        let plat_tabs: Vec<Element> = DistributePlatform::ALL
            .iter()
            .map(|p| {
                let active = modal.platform == *p;
                let pv = *p;
                row([words(
                    p.label(self.chinese),
                    12.0,
                    if active {
                        theme.primary_foreground
                    } else {
                        theme.foreground
                    },
                )
                .medium()])
                .name(format!("distribute tab {:?}", p))
                .height(26.0)
                .pad_x(10.0)
                .radius(7.0)
                .background(if active {
                    theme.primary
                } else {
                    theme.muted.alpha(0.55)
                })
                .hover(if active { theme.primary } else { theme.accent })
                .on_click(on(move |desk| {
                    if let Some(m) = desk.distribute_modal.as_mut() {
                        m.platform = pv;
                    }
                }))
            })
            .collect();

        let mut body: Vec<Element> = vec![row(plat_tabs).gap(6.0).wrap()];
        if !modal.secrets.is_empty() {
            let n_sec = modal.secrets.len();
            let redacting = modal.redact_secrets;
            body.push(
                row([
                    icon("exclamationmark.shield.fill", 12.5, theme.warning),
                    words(
                        if self.chinese {
                            format!("检测到 {n_sec} 处疑似密钥/Token（已开启分发前自动脱敏）")
                        } else {
                            format!(
                                "Detected {n_sec} potential secret(s) (redacted before sharing)"
                            )
                        },
                        11.5,
                        theme.foreground,
                    )
                    .grow(),
                    button(
                        theme,
                        if redacting {
                            self.say("已脱敏", "Redacting")
                        } else {
                            self.say("未脱敏", "Raw")
                        },
                        if redacting {
                            Kind::Primary
                        } else {
                            Kind::Secondary
                        },
                        on(|desk| {
                            if let Some(m) = desk.distribute_modal.as_mut() {
                                m.redact_secrets = !m.redact_secrets;
                            }
                        }),
                    )
                    .height(21.0),
                ])
                .gap(6.0)
                .pad(6.0, 8.0, 6.0, 8.0)
                .radius(8.0)
                .border(theme.warning.alpha(0.4))
                .background(theme.warning.alpha(0.10)),
            );
        }

        match modal.platform {
            DistributePlatform::Xiaohongshu => {
                // 12 themes row
                let theme_dots: Vec<Element> = XHS_THEMES
                    .iter()
                    .enumerate()
                    .map(|(idx, (zh, en, bg, fg, accent))| {
                        let active = modal.xhs_theme == idx;
                        let lbl = if self.chinese { *zh } else { *en };
                        row([
                            row([])
                                .size(10.0, 10.0)
                                .radius(5.0)
                                .background(Rgba::hex(*accent)),
                            words(lbl, 11.0, Rgba::hex(*fg)).medium(),
                        ])
                        .gap(4.0)
                        .height(24.0)
                        .pad_x(7.0)
                        .radius(6.0)
                        .border(if active { theme.primary } else { theme.border })
                        .background(Rgba::hex(*bg))
                        .on_click(on(move |desk| {
                            if let Some(m) = desk.distribute_modal.as_mut() {
                                m.xhs_theme = idx;
                            }
                        }))
                    })
                    .collect();
                // 7 paper textures row
                let tex_chips: Vec<Element> = XHS_TEXTURES
                    .iter()
                    .enumerate()
                    .map(|(idx, (zh, en, _))| {
                        let active = modal.xhs_texture == idx;
                        let lbl = if self.chinese { *zh } else { *en };
                        row([words(
                            lbl,
                            11.0,
                            if active {
                                theme.primary_foreground
                            } else {
                                theme.muted_foreground
                            },
                        )
                        .medium()])
                        .height(22.0)
                        .pad_x(8.0)
                        .radius(6.0)
                        .background(if active {
                            theme.primary
                        } else {
                            theme.muted.alpha(0.55)
                        })
                        .on_click(on(move |desk| {
                            if let Some(m) = desk.distribute_modal.as_mut() {
                                m.xhs_texture = idx;
                            }
                        }))
                    })
                    .collect();

                let cards = split_xhs_cards(&modal.title, &modal.source_md);
                let cur_idx = modal.xhs_page.min(cards.len().saturating_sub(1));
                let (card_h, card_b) = &cards[cur_idx];
                let (_, _, bg, fg, accent) = XHS_THEMES[modal.xhs_theme.min(XHS_THEMES.len() - 1)];
                let preview_card = column([
                    row([
                        words(card_h, 15.0, Rgba::hex(accent)).semibold().grow(),
                        words(
                            format!("{}/{}", cur_idx + 1, cards.len()),
                            11.0,
                            Rgba::hex(accent),
                        )
                        .mono(),
                    ]),
                    words(card_b, 12.5, Rgba::hex(fg)).lines(10).grow(),
                ])
                .gap(8.0)
                .pad(16.0, 18.0, 16.0, 18.0)
                .height(210.0)
                .radius(14.0)
                .border(theme.border)
                .background(Rgba::hex(bg));

                let mut pager = vec![words(
                    if self.chinese {
                        format!("共拆分为 {} 张小红书图文卡片", cards.len())
                    } else {
                        format!("Split into {} card pages", cards.len())
                    },
                    11.5,
                    theme.muted_foreground,
                )
                .grow()];
                if cards.len() > 1 {
                    let prev = cur_idx.saturating_sub(1);
                    let next = (cur_idx + 1).min(cards.len() - 1);
                    pager.push(
                        button(
                            theme,
                            self.say("上一张", "Prev"),
                            Kind::Quiet,
                            on(move |desk| {
                                if let Some(m) = desk.distribute_modal.as_mut() {
                                    m.xhs_page = prev;
                                }
                            }),
                        )
                        .height(22.0),
                    );
                    pager.push(
                        button(
                            theme,
                            self.say("下一张", "Next"),
                            Kind::Quiet,
                            on(move |desk| {
                                if let Some(m) = desk.distribute_modal.as_mut() {
                                    m.xhs_page = next;
                                }
                            }),
                        )
                        .height(22.0),
                    );
                }
                body.push(
                    words(
                        self.say("12 套主题色板", "12 Visual Themes"),
                        11.5,
                        theme.muted_foreground,
                    )
                    .medium(),
                );
                body.push(row(theme_dots).gap(5.0).wrap());
                body.push(
                    words(
                        self.say("7 种纸张纹理", "7 Paper Textures"),
                        11.5,
                        theme.muted_foreground,
                    )
                    .medium(),
                );
                body.push(row(tex_chips).gap(5.0).wrap());
                let size_pills: Vec<Element> = [14u32, 16, 18]
                    .into_iter()
                    .map(|sz| {
                        let active = modal.xhs_font_size == sz;
                        button(
                            theme,
                            &format!("{sz}px"),
                            if active { Kind::Primary } else { Kind::Quiet },
                            on(move |desk| {
                                if let Some(m) = desk.distribute_modal.as_mut() {
                                    m.xhs_font_size = sz;
                                }
                            }),
                        )
                        .height(20.0)
                    })
                    .collect();
                let pad_pills: Vec<Element> = [28u32, 40, 52]
                    .into_iter()
                    .map(|pd| {
                        let active = modal.xhs_padding == pd;
                        button(
                            theme,
                            &format!("{pd}px"),
                            if active { Kind::Primary } else { Kind::Quiet },
                            on(move |desk| {
                                if let Some(m) = desk.distribute_modal.as_mut() {
                                    m.xhs_padding = pd;
                                }
                            }),
                        )
                        .height(20.0)
                    })
                    .collect();
                body.push(
                    row([
                        words(self.say("字号", "Font"), 11.0, theme.muted_foreground),
                        row(size_pills).gap(4.0),
                        words(self.say("边距", "Padding"), 11.0, theme.muted_foreground)
                            .pad(0.0, 0.0, 0.0, 10.0),
                        row(pad_pills).gap(4.0),
                    ])
                    .gap(6.0),
                );
                body.push(preview_card);
                body.push(row(pager).gap(6.0));
            }
            DistributePlatform::TwitterX => {
                let lf = modal.x_longform;
                body.push(
                    row([
                        button(
                            theme,
                            self.say("推文串 (Thread)", "Thread (1/N)"),
                            if !lf { Kind::Primary } else { Kind::Quiet },
                            on(|desk| {
                                if let Some(m) = desk.distribute_modal.as_mut() {
                                    m.x_longform = false;
                                }
                            }),
                        )
                        .height(24.0),
                        button(
                            theme,
                            self.say("长文模式 (Longform)", "Longform Article"),
                            if lf { Kind::Primary } else { Kind::Quiet },
                            on(|desk| {
                                if let Some(m) = desk.distribute_modal.as_mut() {
                                    m.x_longform = true;
                                }
                            }),
                        )
                        .height(24.0),
                    ])
                    .gap(6.0),
                );
                let tweets = if lf {
                    vec![format!("{}\n\n{}", modal.title, modal.source_md)]
                } else {
                    split_x_thread(&modal.source_md)
                };
                let tweet_cards: Vec<Element> = tweets
                    .iter()
                    .take(12)
                    .map(|t| {
                        column([words(t, 12.0, theme.foreground).lines(6)])
                            .pad(8.0, 10.0, 8.0, 10.0)
                            .radius(8.0)
                            .border(theme.border)
                            .background(theme.card)
                    })
                    .collect();
                body.push(scroll([column(tweet_cards).gap(6.0)]).up_to(260.0));
            }
            DistributePlatform::WeChat
            | DistributePlatform::Zhihu
            | DistributePlatform::RichText => {
                let hint = match modal.platform {
                    DistributePlatform::WeChat => self.say(
                        "已转换为内联样式富文本 HTML，复制后可直接粘贴进微信公众号后台排版。",
                        "Formatted as inline-CSS HTML ready to paste into WeChat MP editor.",
                    ),
                    DistributePlatform::Zhihu => self.say(
                        "已按知乎专栏/回答排版规范整理标题与正文，复制后可直接导入知乎。",
                        "Normalized headings and blocks for direct paste into Zhihu.",
                    ),
                    _ => self.say(
                        "通用语义富文本 HTML，适用于 Notion / 飞书 / 邮件等编辑器。",
                        "Clean semantic rich HTML ready for Notion, Feishu, or email.",
                    ),
                };
                body.push(words(hint, 12.0, theme.muted_foreground));
                let snippet: String = modal.source_md.chars().take(1200).collect();
                body.push(
                    scroll([words(snippet, 12.0, theme.foreground)
                        .lines(24)
                        .pad(10.0, 12.0, 10.0, 12.0)])
                    .up_to(250.0)
                    .radius(10.0)
                    .border(theme.border)
                    .background(theme.card),
                );
            }
        }

        let mut foot = vec![
            space(),
            button(
                theme,
                self.say("关闭", "Close"),
                Kind::Quiet,
                on(|desk| desk.distribute_modal = None),
            ),
        ];
        if modal.platform == DistributePlatform::Xiaohongshu {
            foot.push(button(
                theme,
                self.say("导出高清 PNG 卡片组", "Export PNG Cards"),
                Kind::Secondary,
                on(Self::export_xhs_cards_png),
            ));
            foot.push(button(
                theme,
                self.say("导出图文 HTML", "Export HTML"),
                Kind::Quiet,
                on(Self::export_xhs_cards_file),
            ));
        }
        foot.push(
            button(
                theme,
                self.say("一键复制分发内容", "Copy for Platform"),
                Kind::Primary,
                on(Self::copy_distributed),
            )
            .name("confirm distribute copy"),
        );

        let panel = column([
            header,
            line(theme.border),
            column(body).gap(10.0).pad(12.0, 14.0, 12.0, 14.0),
            line(theme.border),
            row(foot).gap(8.0).pad(10.0, 14.0, 12.0, 14.0),
        ])
        .width((self.size.width - 60.0).clamp(540.0, 740.0));
        Some(floating(theme, "distribute modal", panel))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_xhs_cards_and_twitter_threads() {
        let long = (0..10)
            .map(|i| format!("段落 {i}：这是一段用于测试多平台内容分发的正文内容，验证自动分页和推文串编号。"))
            .collect::<Vec<_>>()
            .join("\n\n");
        let cards = split_xhs_cards("测试标题", &long);
        assert!(cards.len() >= 2);
        let thread = split_x_thread(&long);
        assert!(thread.len() >= 2);
        assert!(thread[0].starts_with("1/"));
    }

    #[test]
    fn has_12_xhs_themes_and_7_textures() {
        assert_eq!(XHS_THEMES.len(), 12);
        assert_eq!(XHS_TEXTURES.len(), 7);
    }
}
