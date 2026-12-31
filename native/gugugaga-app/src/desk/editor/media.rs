//! Inline Audio/Video media player backed by a lightweight guest WebView loading `media.html`
//! and streaming bytes from `gugugaga-media://file/` with HTTP byte-range support.

use gugugaga_kit::element::*;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU32, Ordering};

use super::page::size as format_size;
use super::{Content, Document};
use crate::backend::MAIN;
use crate::desk::parts::{button, on, Kind as BtnKind};
use crate::desk::Desk;
use crate::UserEvent;

// Disjoint range above browser guests (which start at 1).
static NEXT_MEDIA_GUEST: AtomicU32 = AtomicU32::new(100_000);

pub struct MediaState {
    pub url: String,
    pub mime: String,
    pub size_bytes: u64,
    pub is_3d: bool,
    pub guest_id: Option<u32>,
    pub placed: Option<Value>,
    pub loaded_dark: Option<bool>,
    /// Real `ffmpeg` waveform peaks (`0.0..=1.0`), duration & selected review span `[span_start, span_end]`.
    pub peaks: Vec<f32>,
    pub duration_sec: f64,
    pub span_start: f64,
    pub span_end: f64,
    pub analyzing: bool,
    pub mean_db: Option<f64>,
    pub max_db: Option<f64>,
    pub clipping: bool,
    pub silent: bool,
    pub clip_path: Option<String>,
    pub frame_path: Option<String>,
    pub analysis_error: Option<String>,
    pub ffmpeg_missing: bool,
}

impl MediaState {
    pub fn new(url: String, mime: String, size_bytes: u64) -> Self {
        Self {
            url,
            mime,
            size_bytes,
            is_3d: false,
            guest_id: None,
            placed: None,
            loaded_dark: None,
            peaks: Vec::new(),
            duration_sec: 0.0,
            span_start: 0.0,
            span_end: 5.0,
            analyzing: false,
            mean_db: None,
            max_db: None,
            clipping: false,
            silent: false,
            clip_path: None,
            frame_path: None,
            analysis_error: None,
            ffmpeg_missing: false,
        }
    }

    pub fn new_3d(url: String, size_bytes: u64) -> Self {
        Self {
            url,
            mime: "model/gltf-binary".into(),
            size_bytes,
            is_3d: true,
            guest_id: None,
            placed: None,
            loaded_dark: None,
            peaks: Vec::new(),
            duration_sec: 0.0,
            span_start: 0.0,
            span_end: 0.0,
            analyzing: false,
            mean_db: None,
            max_db: None,
            clipping: false,
            silent: false,
            clip_path: None,
            frame_path: None,
            analysis_error: None,
            ffmpeg_missing: false,
        }
    }

    fn format_badge(&self, path: &str) -> String {
        path.rsplit('.')
            .next()
            .unwrap_or(&self.mime)
            .to_ascii_uppercase()
    }
}

fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn media_html_url(media: &MediaState, name: &str, dark: bool, chinese: bool) -> Option<String> {
    let page = if media.is_3d {
        "vendor/model3d.html"
    } else {
        "vendor/media.html"
    };
    let raw = crate::host::host_root().join(page);
    let path = std::fs::canonicalize(&raw).unwrap_or(raw);
    if !path.exists() {
        return None;
    }
    let clean = crate::platform::strip_unc(path)
        .to_string_lossy()
        .replace('\\', "/");
    let query = format!(
        "src={}&mime={}&name={}&dark={}&zh={}",
        percent_encode(&media.url),
        percent_encode(&media.mime),
        percent_encode(name),
        if dark { "1" } else { "0" },
        if chinese { "1" } else { "0" }
    );
    if cfg!(windows) {
        Some(format!("file:///{clean}#{query}"))
    } else {
        Some(format!("file://{clean}#{query}"))
    }
}

impl Desk {
    pub(super) fn destroy_media_guest(&mut self, guest_id: Option<u32>) {
        if let Some(gid) = guest_id {
            self.backend
                .tell_shell(json!({ "op": "guest.destroy", "guest": gid }));
        }
    }

    pub(super) fn ensure_media_guest(&mut self, id: u64) {
        let dark = self.theme.dark;
        let Some((name, media_url, mime, size_bytes, is_3d, existing, loaded_dark)) =
            self.documents.iter().find(|d| d.id == id).and_then(|d| {
                let Content::Media(m) = &d.content else {
                    return None;
                };
                let name = crate::desk::home::split(&d.path).1.to_owned();
                Some((
                    name,
                    m.url.clone(),
                    m.mime.clone(),
                    m.size_bytes,
                    m.is_3d,
                    m.guest_id,
                    m.loaded_dark,
                ))
            })
        else {
            return;
        };
        let gid = existing.unwrap_or_else(|| {
            let gid = NEXT_MEDIA_GUEST.fetch_add(1, Ordering::Relaxed);
            self.backend.tell_shell(json!({
                "op": "guest.create",
                "win": MAIN,
                "guest": gid,
                "store": if is_3d { "model3d-viewer" } else { "media-viewer" },
                "schemes": ["gugugaga-media"],
                "scripts": [],
                "transparent": false,
            }));
            gid
        });
        let reload = existing.is_none() || loaded_dark != Some(dark);
        if reload {
            let mut tmp = MediaState::new(media_url, mime, size_bytes);
            tmp.is_3d = is_3d;
            if let Some(url) = media_html_url(&tmp, &name, dark, self.chinese) {
                self.backend.tell_shell(json!({
                    "op": "guest.load",
                    "guest": gid,
                    "url": url,
                }));
            }
        }
        if let Some(Content::Media(m)) = self
            .documents
            .iter_mut()
            .find(|d| d.id == id)
            .map(|d| &mut d.content)
        {
            m.guest_id = Some(gid);
            if reload {
                m.loaded_dark = Some(dark);
                m.placed = None;
            }
        }
    }

    pub(in crate::desk) fn place_media(&mut self) {
        let has_any = self
            .documents
            .iter()
            .any(|d| matches!(&d.content, Content::Media(m) if m.guest_id.is_some()));
        if !has_any {
            return;
        }
        let covered = self.is_covered() || self.carried.is_some();
        let zoom = self.zoom.by();
        let doc_ids: Vec<u64> = self
            .documents
            .iter()
            .filter_map(|d| match &d.content {
                Content::Media(m) if m.guest_id.is_some() => Some(d.id),
                _ => None,
            })
            .collect();
        for id in doc_ids {
            let Some(gid) =
                self.documents
                    .iter()
                    .find(|d| d.id == id)
                    .and_then(|d| match &d.content {
                        Content::Media(m) => m.guest_id,
                        _ => None,
                    })
            else {
                continue;
            };
            let place = if covered {
                json!({ "guest": gid, "visible": false })
            } else if let Some((x, y, w, h)) = self.tree.frame(&format!("media-viewport-{id}")) {
                if w > 1.0 && h > 1.0 {
                    json!({
                        "guest": gid,
                        "x": x,
                        "y": y,
                        "width": w,
                        "height": h,
                        "scale": 1.0,
                        "zoom": zoom,
                        "visible": true,
                        "holes": [],
                    })
                } else {
                    json!({ "guest": gid, "visible": false })
                }
            } else {
                json!({ "guest": gid, "visible": false })
            };
            if let Some(Content::Media(m)) = self
                .documents
                .iter_mut()
                .find(|d| d.id == id)
                .map(|d| &mut d.content)
            {
                if m.placed.as_ref() != Some(&place) {
                    m.placed = Some(place.clone());
                    let _ = self.proxy.send_event(UserEvent::Place(MAIN, place));
                }
            }
        }
    }

    pub(in crate::desk) fn analyze_media_span(&mut self, id: u64) {
        let Some((path, s0, s1, is_video)) = self.documents.iter_mut().find_map(|d| {
            if d.id != id {
                return None;
            }
            let Content::Media(m) = &mut d.content else {
                return None;
            };
            m.analyzing = true;
            m.analysis_error = None;
            m.ffmpeg_missing = false;
            Some((
                d.path.clone(),
                m.span_start,
                m.span_end,
                m.mime.starts_with("video/"),
            ))
        }) else {
            return;
        };
        let req = json!({
            "filePath": path,
            "startSec": s0,
            "endSec": s1,
            "isVideo": is_video,
        });
        self.client
            .ask("media:analyzeSpan", vec![req], move |desk, ans| {
                if let Some(Content::Media(m)) = desk
                    .documents
                    .iter_mut()
                    .find(|d| d.id == id)
                    .map(|d| &mut d.content)
                {
                    m.analyzing = false;
                    match ans {
                        Ok(v) if v["ok"] == true => {
                            m.duration_sec = v["durationSec"].as_f64().unwrap_or(m.duration_sec);
                            m.span_start = v["startSec"].as_f64().unwrap_or(m.span_start);
                            m.span_end = v["endSec"].as_f64().unwrap_or(m.span_end);
                            m.peaks = v["peaks"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .filter_map(|x| x.as_f64().map(|f| f as f32))
                                .collect();
                            m.mean_db = v["meanVolumeDb"].as_f64();
                            m.max_db = v["maxVolumeDb"].as_f64();
                            m.clipping = v["clipping"] == true;
                            m.silent = v["silent"] == true;
                            m.clip_path = v["clipPath"].as_str().map(ToOwned::to_owned);
                            m.frame_path = v["framePath"].as_str().map(ToOwned::to_owned);
                        }
                        Ok(v) => {
                            m.ffmpeg_missing = v["ffmpegMissing"] == true;
                            m.analysis_error = v["error"].as_str().map(ToOwned::to_owned);
                        }
                        Err(e) => {
                            m.ffmpeg_missing = e.to_ascii_lowercase().contains("ffmpeg");
                            m.analysis_error = Some(e);
                        }
                    }
                }
            });
    }

    /// Runs a dependency install/setup command in a built-in terminal tab (or copies it when no workspace is open).
    pub(in crate::desk) fn run_setup_in_builtin_terminal(&mut self, title: &str, command: &str) {
        let Some(workspace) = self.workspace.clone() else {
            gugugaga_kit::clipboard::write(command);
            let said = self.say(
                "安装命令已复制，请打开终端粘贴运行。",
                "Install command copied — paste and run it in a terminal.",
            );
            return self.tell(said.into(), None);
        };
        let tab = crate::backend::new_id();
        let params = json!({
            "worktree": format!("id:{workspace}"),
            "windowTab": true,
            "command": command,
            "windowTabCreate": {
                "type": "createTerminalTab",
                "workspace": workspace,
                "title": title,
                "tabId": tab,
                "leafId": crate::backend::new_id(),
                "groupId": self.current_group(&workspace),
            },
        });
        self.wanted = Some(tab);
        self.client.call("terminal.create", params, |desk, made| {
            if let Err(error) = made {
                desk.complain(error);
            }
        });
    }

    pub(super) fn media_view(&self, doc: &Document, media: &MediaState) -> Element {
        let theme = &self.theme;
        let id = doc.id;
        let open_path = doc.path.clone();
        let reveal_path = doc.path.clone();
        let badge = media.format_badge(&doc.path);
        let mut bar_parts = vec![
            row([words(badge, 11.0, theme.foreground).mono().medium()])
                .pad_x(6.0)
                .height(18.0)
                .radius(4.0)
                .background(theme.accent),
            words(format_size(media.size_bytes), 11.5, theme.muted_foreground).mono(),
            space(),
        ];
        if doc.home.host.is_none() {
            bar_parts.push(
                button(
                    theme,
                    self.say("用默认程序打开", "Open Default"),
                    BtnKind::Secondary,
                    on(move |desk: &mut Self| desk.open_with_its_program(&open_path)),
                )
                .height(22.0),
            );
            bar_parts.push(
                button(
                    theme,
                    self.reveal_in_files(),
                    BtnKind::Secondary,
                    on(move |desk: &mut Self| {
                        desk.client
                            .tell("shell:openInFileManager", json!(reveal_path));
                    }),
                )
                .height(22.0),
            );
        }
        let viewport = row([])
            .key(format!("media-viewport-{id}"))
            .name(format!("media-viewport-{id}"))
            .background(theme.editor)
            .grow();
        if media.is_3d {
            // Detect sibling `.blend` source file alongside `.gltf`/`.glb`
            let blend_sibling = std::path::Path::new(&doc.path).with_extension("blend");
            let has_blend = blend_sibling.is_file();
            let blend_path_str = blend_sibling.to_string_lossy().into_owned();
            if has_blend {
                bar_parts.insert(
                    2,
                    row([
                        icon("cube.transparent", 11.0, theme.primary),
                        words(
                            self.say("已发现同名 .blend 源文件", "Sibling .blend source detected"),
                            11.0,
                            theme.primary,
                        )
                        .medium(),
                    ])
                    .hint(blend_path_str.clone())
                    .gap(4.0)
                    .height(20.0)
                    .pad_x(7.0)
                    .radius(5.0)
                    .background(theme.primary.alpha(0.14)),
                );
            }
            if let Some((node, mat, pos, norm)) = self.doc_stage.last_3d_pick.get(&doc.path) {
                let (p_r, n_r, m_r, pos_r, norm_r) =
                    (doc.path.clone(), node.clone(), mat.clone(), *pos, *norm);
                let blend_opt = has_blend.then_some(blend_path_str);
                bar_parts.insert(
                    2,
                    button(
                        theme,
                        &format!(
                            "{} ({node})",
                            self.say("批注此 3D 表面点", "Review 3D Surface Hit")
                        ),
                        BtnKind::Primary,
                        on(move |desk| {
                            desk.add_3d_raycast_review(
                                &p_r,
                                &n_r,
                                &m_r,
                                pos_r,
                                norm_r,
                                blend_opt.as_deref(),
                            );
                        }),
                    )
                    .height(22.0),
                );
            }
        }
        if !media.is_3d && doc.home.host.is_none() {
            // Audio/Video Waveform + Span Selection + Real ffmpeg Telemetry panel
            let mut wf_header = vec![
                icon("waveform", 12.5, theme.primary),
                words(
                    if media.duration_sec > 0.0 {
                        format!(
                            "{} [{:.1}s – {:.1}s / {:.1}s]",
                            self.say("波形与区间审阅", "Waveform & Span Review"),
                            media.span_start,
                            media.span_end,
                            media.duration_sec
                        )
                    } else {
                        self.say(
                            "音视频波形与区间审阅 (ffmpeg)",
                            "Waveform & Span Review (ffmpeg)",
                        )
                        .to_owned()
                    },
                    11.5,
                    theme.foreground,
                )
                .semibold(),
                space(),
            ];
            if let Some(mean) = media.mean_db {
                let max_s = media
                    .max_db
                    .map(|m| format!(" · peak {m:.1} dB"))
                    .unwrap_or_default();
                let flag = if media.clipping {
                    " ⚠ CLIP"
                } else if media.silent {
                    " (静音)"
                } else {
                    ""
                };
                wf_header.push(
                    words(
                        format!("mean {mean:.1} dBFS{max_s}{flag}"),
                        10.5,
                        if media.clipping {
                            theme.destructive
                        } else {
                            theme.info
                        },
                    )
                    .mono(),
                );
            }
            wf_header.push(
                button(
                    theme,
                    if media.analyzing {
                        self.say("分析中…", "Analyzing…")
                    } else {
                        self.say("提取波形 & 分析区间", "Analyze Span (ffmpeg)")
                    },
                    BtnKind::Secondary,
                    on(move |desk| desk.analyze_media_span(id)),
                )
                .name("media analyze span")
                .height(22.0),
            );
            let p_rev = doc.path.clone();
            let (s0, s1) = (media.span_start, media.span_end);
            let telem = format!(
                "{}{}{}",
                media
                    .mean_db
                    .map(|m| format!("(mean {m:.1} dBFS"))
                    .unwrap_or_default(),
                media
                    .max_db
                    .map(|m| format!(", peak {m:.1} dBFS)"))
                    .unwrap_or_default(),
                media
                    .clip_path
                    .as_deref()
                    .map(|c| format!(" clip:`{c}`"))
                    .unwrap_or_default(),
            );
            wf_header.push(
                button(
                    theme,
                    self.say("批注此时间段", "Review Span"),
                    BtnKind::Primary,
                    on(move |desk| desk.add_av_span_review(&p_rev, s0, s1, &telem)),
                )
                .height(22.0),
            );

            let mut wf_parts = vec![row(wf_header).gap(6.0)];
            if let Some(ref err) = media.analysis_error {
                let mut err_row = vec![
                    icon("exclamationmark.triangle.fill", 12.0, theme.destructive),
                    words(err, 11.0, theme.destructive).lines(2).grow(),
                ];
                if media.ffmpeg_missing {
                    let install_cmd = if cfg!(windows) {
                        "winget install -e --id Gyan.FFmpeg"
                    } else if cfg!(target_os = "macos") {
                        "brew install ffmpeg"
                    } else {
                        "sudo apt install -y ffmpeg"
                    };
                    err_row.push(
                        button(
                            theme,
                            self.say("在内置终端安装 ffmpeg", "Install ffmpeg in Terminal"),
                            BtnKind::Primary,
                            on(move |desk| {
                                desk.run_setup_in_builtin_terminal("Install ffmpeg", install_cmd);
                            }),
                        )
                        .name("install ffmpeg in terminal")
                        .height(22.0),
                    );
                    err_row.push(
                        button(
                            theme,
                            self.say("重试分析", "Retry"),
                            BtnKind::Secondary,
                            on(move |desk| desk.analyze_media_span(id)),
                        )
                        .height(22.0),
                    );
                }
                wf_parts.push(
                    row(err_row)
                        .name("media analysis error bar")
                        .gap(6.0)
                        .pad(6.0, 8.0, 6.0, 8.0)
                        .radius(6.0)
                        .border(theme.destructive.alpha(0.35))
                        .background(theme.destructive.alpha(0.08)),
                );
            }
            if !media.peaks.is_empty() && media.duration_sec > 0.0 {
                let n = media.peaks.len();
                let dur = media.duration_sec;
                let bars: Vec<Element> = media
                    .peaks
                    .iter()
                    .enumerate()
                    .map(|(i, &amp)| {
                        let t = (i as f64 / n as f64) * dur;
                        let inside = t >= media.span_start && t <= media.span_end;
                        let bh = (f64::from(amp) * 40.0).clamp(3.0, 40.0);
                        row([row([]).size(4.0, bh).radius(2.0).background(if inside {
                            theme.primary
                        } else {
                            theme.muted_foreground.alpha(0.45)
                        })])
                        .height(42.0)
                        .align(Align::End)
                        .on_click(on(move |desk| {
                            if let Some(Content::Media(m)) = desk
                                .documents
                                .iter_mut()
                                .find(|d| d.id == id)
                                .map(|d| &mut d.content)
                            {
                                // Click sets start or extends end cleanly
                                if t < m.span_start
                                    || (m.span_end - m.span_start) > 0.1 && t > m.span_end
                                {
                                    m.span_end = (t + (dur * 0.1).max(1.0)).min(dur);
                                    if t < m.span_start {
                                        m.span_start = t;
                                    }
                                } else {
                                    m.span_start = t;
                                    m.span_end = (t + (dur * 0.15).max(2.0)).min(dur);
                                }
                            }
                        }))
                    })
                    .collect();
                wf_parts.push(
                    row(bars)
                        .name("audio waveform bars")
                        .gap(2.0)
                        .height(46.0)
                        .pad_x(6.0)
                        .radius(6.0)
                        .background(theme.background)
                        .border(theme.border),
                );
            }
            let wf_panel = column(wf_parts)
                .gap(6.0)
                .pad(6.0, 10.0, 8.0, 10.0)
                .background(theme.card);
            return column([
                viewport,
                line(theme.border),
                wf_panel,
                line(theme.border),
                row(bar_parts)
                    .name("media-toolbar")
                    .gap(6.0)
                    .height(34.0)
                    .pad_x(10.0)
                    .background(theme.sidebar),
            ])
            .name("media-viewer")
            .background(theme.editor);
        }
        column([
            viewport,
            line(theme.border),
            row(bar_parts)
                .name("media-bar")
                .gap(8.0)
                .height(34.0)
                .pad_x(12.0)
                .background(theme.sidebar),
        ])
        .name("media-viewer")
    }
}
