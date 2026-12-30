//! Editor code navigation (definitions, references, peek, hover, symbols, completions, nav history,
//! linked JSX/HTML tags, and JSON validation overlays).

use gugugaga_kit::editor::{Problem, Severity, Spot};
use gugugaga_kit::element::*;
use gugugaga_kit::list::{List, RowHeight};
use gugugaga_kit::native::Native;
use serde_json::{json, Value};
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use super::complete::{completions_for, validate_json, CompletionItem};
use super::symbols::{
    extract_document_symbols, extract_imports, find_definitions_in_text, hover_for_symbol,
    is_definition_line, is_ident_char, matching_tag_ranges, rank_workspace_matches, HoverInfo,
    Location, SymbolKind,
};
use super::Document;
use crate::desk::files::Opening;
use crate::desk::keys::Chord;
use crate::desk::palette::Goal;
use crate::desk::parts::on;
use crate::desk::Desk;

const MAX_NAV_HISTORY: usize = 100;
const MAX_RECENT_FILES: usize = 50;
const MAX_VALIDATE_BYTES: usize = 128 * 1024;
const PEEK_HEIGHT: f64 = 200.0;
const POPUP_ROWS: usize = 8;
const POPUP_ROW_H: f64 = 24.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NavSpot {
    pub path: String,
    pub line: usize,
    pub col: usize,
}

pub struct PeekState {
    pub origin_path: String,
    pub title: String,
    pub items: Vec<Location>,
    pub selected: usize,
    pub loading: bool,
    pub request_token: String,
}

pub struct HoverOverlay {
    pub path: String,
    pub x: f64,
    pub y: f64,
    pub problem: Option<(Severity, String)>,
    pub info: Option<HoverInfo>,
}

pub struct SuggestState {
    pub path: String,
    pub range: Range<usize>,
    pub items: Vec<CompletionItem>,
    pub selected: usize,
    pub x: f64,
    pub y: f64,
    pub line_h: f64,
}

pub struct WorkspaceSymbols {
    pub query: String,
    pub round: u64,
    pub loading: bool,
    pub items: Vec<Location>,
}

#[derive(Default)]
pub struct EditorNav {
    pub back: Vec<NavSpot>,
    pub forward: Vec<NavSpot>,
    pub recent_files: Vec<String>,
    pub peek: Option<PeekState>,
    pub hover: Option<HoverOverlay>,
    pub suggest: Option<SuggestState>,
    pub work_syms: Option<WorkspaceSymbols>,
    pub linked_tag_guard: bool,
    last_tag: Option<(u64, Range<usize>, Range<usize>, String)>,
    next_token: u64,
    hover_round: u64,
    suggest_round: u64,
}

/// Converts a UTF-16 code-unit offset in `text` into 0-based LSP `(line, character)`.
fn utf16_unit_to_lsp_pos(text: &str, unit: usize) -> (u64, u64) {
    let mut line = 0_u64;
    let mut offset = 0_usize;
    for part in text.split('\n') {
        let len = part.encode_utf16().count();
        if unit <= offset + len {
            return (line, (unit.saturating_sub(offset)) as u64);
        }
        offset += len + 1;
        line += 1;
    }
    (line.saturating_sub(1), 0)
}

/// Converts a 0-based LSP `(line, character)` into a clamped UTF-16 code-unit offset in `text`.
fn lsp_pos_to_utf16_unit(text: &str, target_line: u64, target_char: u64) -> usize {
    let mut offset = 0_usize;
    for (idx, part) in text.split('\n').enumerate() {
        let len = part.encode_utf16().count();
        if idx as u64 == target_line {
            return offset + (target_char as usize).min(len);
        }
        offset += len + 1;
    }
    text.encode_utf16().count()
}

fn lsp_kind_to_symbol_kind(kind: &str) -> SymbolKind {
    match kind {
        "function" => SymbolKind::Function,
        "field" => SymbolKind::Property,
        "struct" => SymbolKind::Struct,
        "module" => SymbolKind::Module,
        "enum" => SymbolKind::Enum,
        "const" => SymbolKind::Const,
        _ => SymbolKind::Variable,
    }
}

fn parse_lsp_hover(word: &str, raw: &str) -> HoverInfo {
    let cleaned = raw.trim();
    // Extract first fenced code block as signature if present, rest as doc.
    if let Some(after_open) = cleaned.strip_prefix("```") {
        let after_lang = after_open
            .split_once('\n')
            .map_or(after_open, |(_, rest)| rest);
        if let Some((sig, rest)) = after_lang.split_once("```") {
            return HoverInfo {
                title: word.to_owned(),
                signature: sig.trim().to_owned(),
                doc: rest.trim().to_owned(),
                location: Some("LSP".into()),
            };
        }
    }
    let mut lines = cleaned.lines();
    let first = lines.next().unwrap_or_default().trim().to_owned();
    let rest: Vec<&str> = lines.collect();
    HoverInfo {
        title: word.to_owned(),
        signature: first,
        doc: rest.join("\n").trim().to_owned(),
        location: Some("LSP".into()),
    }
}

fn utf16_slice(text: &str, range: &Range<usize>) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    let end = range.end.min(units.len());
    let start = range.start.min(end);
    String::from_utf16_lossy(&units[start..end])
}

fn parse_search_locations(root: &str, answer: &Value) -> Vec<Location> {
    let mut out = Vec::new();
    for file in answer["files"].as_array().into_iter().flatten() {
        let Some(rel) = file["relativePath"].as_str() else {
            continue;
        };
        let path = if root.is_empty() || rel.starts_with('/') {
            rel.to_owned()
        } else {
            format!("{}/{rel}", root.trim_end_matches('/'))
        };
        for m in file["matches"].as_array().into_iter().flatten() {
            let Some(line) = m["line"].as_u64().map(|v| v as usize) else {
                continue;
            };
            let col = m["column"].as_u64().map_or(1, |v| v as usize);
            let preview = m["lineContent"]
                .as_str()
                .unwrap_or_default()
                .trim()
                .to_owned();
            out.push(Location {
                path: path.clone(),
                line,
                col,
                preview,
                score: 0,
            });
        }
    }
    out
}

fn is_valid_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_alphabetic() || first == '_' || first == '$') && chars.all(is_ident_char)
}

fn problem_summary(problems: &[Problem]) -> (usize, usize) {
    let mut errs = 0;
    let mut warns = 0;
    for p in problems {
        match p.severity {
            Severity::Error => errs += 1,
            Severity::Warning => warns += 1,
        }
    }
    (errs, warns)
}

impl Desk {
    pub(in crate::desk) fn record_recent_file(&mut self, path: &str) {
        self.nav.recent_files.retain(|it| it != path);
        self.nav.recent_files.insert(0, path.to_owned());
        self.nav.recent_files.truncate(MAX_RECENT_FILES);
    }

    pub(super) fn current_nav_spot(&self) -> Option<NavSpot> {
        let doc = self.current_document()?;
        let spot = doc.editor()?.caret();
        Some(NavSpot {
            path: doc.path.clone(),
            line: spot.line,
            col: spot.column,
        })
    }

    pub(super) fn push_nav_spot(&mut self, spot: NavSpot) {
        if self.nav.back.last() == Some(&spot) {
            return;
        }
        self.nav.back.push(spot);
        if self.nav.back.len() > MAX_NAV_HISTORY {
            let extra = self.nav.back.len() - MAX_NAV_HISTORY;
            self.nav.back.drain(0..extra);
        }
        self.nav.forward.clear();
    }

    pub(super) fn jump_to_location(&mut self, path: &str, line: usize, col: usize) {
        if let Some(cur) = self.current_nav_spot() {
            if cur.path != path || cur.line != line {
                self.push_nav_spot(cur);
            }
        }
        let spot = Spot {
            line: line.max(1),
            column: col.max(1),
            length: 0,
        };
        self.open_document(
            path,
            Opening {
                spot: Some(spot),
                ..Opening::default()
            },
        );
    }

    pub(in crate::desk) fn editor_nav_back(&mut self) {
        let Some(target) = self.nav.back.pop() else {
            return;
        };
        if let Some(cur) = self.current_nav_spot() {
            self.nav.forward.push(cur);
        }
        let spot = Spot {
            line: target.line.max(1),
            column: target.col.max(1),
            length: 0,
        };
        self.open_document(
            &target.path,
            Opening {
                spot: Some(spot),
                ..Opening::default()
            },
        );
    }

    pub(in crate::desk) fn editor_nav_forward(&mut self) {
        let Some(target) = self.nav.forward.pop() else {
            return;
        };
        if let Some(cur) = self.current_nav_spot() {
            self.nav.back.push(cur);
        }
        let spot = Spot {
            line: target.line.max(1),
            column: target.col.max(1),
            length: 0,
        };
        self.open_document(
            &target.path,
            Opening {
                spot: Some(spot),
                ..Opening::default()
            },
        );
    }

    // ---- command palette modes ----

    pub(in crate::desk) fn open_document_symbols(&mut self) {
        self.open_files_with_query("@");
    }

    pub(in crate::desk) fn open_workspace_symbols(&mut self) {
        self.open_files_with_query("#");
    }

    pub(in crate::desk) fn open_go_to_line(&mut self) {
        self.open_files_with_query(":");
    }

    pub(in crate::desk) fn search_workspace_symbols_if_needed(&mut self) {
        let Some(query) = self.palette.as_ref().and_then(|p| p.files_query()) else {
            return;
        };
        let Some(raw) = query.trim().strip_prefix('#') else {
            return;
        };
        let needle = raw.trim().to_owned();
        if needle.len() < 2 {
            self.nav.work_syms = None;
            return;
        }
        if self
            .nav
            .work_syms
            .as_ref()
            .is_some_and(|w| w.query == needle)
        {
            return;
        }
        let Some(home) = self.here() else {
            return;
        };
        self.nav.next_token += 1;
        let round = self.nav.next_token;
        self.nav.work_syms = Some(WorkspaceSymbols {
            query: needle.clone(),
            round,
            loading: true,
            items: Vec::new(),
        });
        let root = home.folder.clone();
        self.later(Duration::from_millis(120), move |desk| {
            if !desk
                .nav
                .work_syms
                .as_ref()
                .is_some_and(|w| w.round == round)
            {
                return;
            }
            let req = home.about(json!({
                "rootPath": root,
                "query": needle,
                "caseSensitive": false,
                "wholeWord": false,
                "useRegex": false,
                "maxResults": 120,
                "requestToken": format!("desk-wsym-{round}"),
            }));
            let origin = desk.current_file().unwrap_or_default();
            let root_owned = root.clone();
            let needle_owned = needle.clone();
            desk.client
                .ask("fs:search", vec![req], move |desk, answer| {
                    let Some(ws) = desk.nav.work_syms.as_mut().filter(|w| w.round == round) else {
                        return;
                    };
                    ws.loading = false;
                    let Ok(answer) = answer else {
                        return;
                    };
                    let mut items = parse_search_locations(&root_owned, &answer);
                    // Keep definitions first and avoid drowning symbols in plain call sites.
                    for loc in &mut items {
                        let ext = loc
                            .path
                            .rsplit_once('.')
                            .map_or("", |it| it.1)
                            .to_ascii_lowercase();
                        let ident = needle_owned
                            .split_whitespace()
                            .next()
                            .unwrap_or(&needle_owned);
                        if is_definition_line(&ext, &loc.preview, ident) {
                            loc.score = 100;
                        }
                    }
                    items = rank_workspace_matches(&origin, &[], &needle_owned, items, false);
                    items.truncate(40);
                    ws.items = items;
                });
        });
    }

    pub(in crate::desk) fn special_file_goals(
        &self,
        query: &str,
    ) -> Option<(&'static str, Vec<Goal>)> {
        let trimmed = query.trim();
        if let Some(rest) = trimmed.strip_prefix(':') {
            let doc = self.current_document()?;
            let total = doc.editor().map_or(1, |e| e.line_count());
            let digits = rest.trim();
            let parsed = digits.parse::<usize>().ok().filter(|n| *n >= 1);
            let title = if let Some(n) = parsed {
                let target = n.min(total);
                format!("{} {target}", self.say("跳转到第", "Go to line"))
                    + if self.chinese { " 行" } else { "" }
            } else {
                format!("{} (1–{total})", self.say("输入行号", "Enter line number"))
            };
            let path = doc.path.clone();
            let target = parsed.unwrap_or(1).min(total);
            return Some((
                self.say("转到行", "Go to Line"),
                vec![Goal {
                    key: format!("goto-line-{target}"),
                    sign: icon("arrow.right.to.line", 13.0, self.theme.muted_foreground),
                    title,
                    detail: doc.short().to_owned(),
                    words: String::new(),
                    tail: format!("1–{total}"),
                    go: Rc::new(move |desk| desk.jump_to_location(&path, target, 1)),
                }],
            ));
        }
        if let Some(rest) = trimmed.strip_prefix('@') {
            let doc = self.current_document()?;
            let text = doc.text().unwrap_or_default();
            let filter = rest.trim().to_ascii_lowercase();
            let path = doc.path.clone();
            let goals: Vec<Goal> = extract_document_symbols(&path, &text)
                .into_iter()
                .filter(|s| {
                    filter.is_empty()
                        || s.name.to_ascii_lowercase().contains(&filter)
                        || s.detail.to_ascii_lowercase().contains(&filter)
                })
                .map(|s| {
                    let p = path.clone();
                    let (line, col) = (s.line, s.col);
                    Goal {
                        key: format!("sym-{line}-{}-{}", col, s.name),
                        sign: icon(s.kind.icon(), 13.0, self.theme.muted_foreground),
                        title: s.name,
                        detail: if s.detail.is_empty() {
                            s.kind.label().to_owned()
                        } else {
                            format!("{} · {}", s.kind.label(), s.detail)
                        },
                        words: String::new(),
                        tail: format!(":{line}"),
                        go: Rc::new(move |desk| desk.jump_to_location(&p, line, col)),
                    }
                })
                .collect();
            return Some((self.say("文件符号", "Document Symbols"), goals));
        }
        if let Some(rest) = trimmed.strip_prefix('#') {
            let needle = rest.trim();
            let folder = self.here().map(|h| h.folder).unwrap_or_default();
            let items = self
                .nav
                .work_syms
                .as_ref()
                .filter(|w| w.query == needle)
                .map(|w| w.items.clone())
                .unwrap_or_default();
            let goals: Vec<Goal> = items
                .into_iter()
                .map(|loc| {
                    let rel = loc
                        .path
                        .strip_prefix(folder.trim_end_matches('/'))
                        .and_then(|s| s.strip_prefix('/'))
                        .unwrap_or(&loc.path)
                        .to_owned();
                    let (p, line, col) = (loc.path, loc.line, loc.col);
                    Goal {
                        key: format!("wsym-{p}-{line}-{col}"),
                        sign: icon("function", 13.0, self.theme.muted_foreground),
                        title: loc.preview,
                        detail: rel,
                        words: String::new(),
                        tail: format!(":{line}"),
                        go: Rc::new(move |desk| desk.jump_to_location(&p, line, col)),
                    }
                })
                .collect();
            return Some((self.say("工作区符号", "Workspace Symbols"), goals));
        }
        if trimmed.starts_with('/') || trimmed.starts_with("~/") {
            let (raw_path, spot) = (
                crate::desk::files::linked(trimmed),
                crate::desk::files::linked_spot(trimmed),
            );
            let expanded = if let Some(rest) = raw_path.strip_prefix("~/") {
                let home = crate::platform::home_dir();
                if home.as_os_str().is_empty() {
                    raw_path.clone()
                } else {
                    format!(
                        "{}/{rest}",
                        home.to_string_lossy().trim_end_matches(['/', '\\'])
                    )
                }
            } else {
                raw_path
            };
            let target = expanded.clone();
            let tail = match spot {
                Some(Spot { line, column, .. }) if column > 1 => format!(":{line}:{column}"),
                Some(Spot { line, .. }) => format!(":{line}"),
                None => String::new(),
            };
            return Some((
                self.say("打开路径", "Open Path"),
                vec![Goal {
                    key: format!("abs-{expanded}"),
                    sign: self.icons.file(&self.theme, &expanded, 13.0),
                    title: expanded,
                    detail: self.say("绝对路径", "Absolute path").to_owned(),
                    words: String::new(),
                    tail,
                    go: Rc::new(move |desk| {
                        desk.open_document(
                            &target,
                            Opening {
                                spot,
                                ..Opening::default()
                            },
                        )
                    }),
                }],
            ));
        }
        None
    }

    // ---- definitions, references, peek, hover ----

    pub(in crate::desk) fn go_to_definition(&mut self) {
        let Some((id, unit)) = self.current_document().and_then(|d| {
            let unit = d.editor()?.caret_unit();
            Some((d.id, unit))
        }) else {
            return;
        };
        self.resolve_symbol(id, unit, ResolveMode::GoToDef);
    }

    pub(in crate::desk) fn peek_definition(&mut self) {
        let Some((id, unit)) = self.current_document().and_then(|d| {
            let unit = d.editor()?.caret_unit();
            Some((d.id, unit))
        }) else {
            return;
        };
        self.resolve_symbol(id, unit, ResolveMode::PeekDef);
    }

    pub(in crate::desk) fn find_references(&mut self) {
        let Some((id, unit)) = self.current_document().and_then(|d| {
            let unit = d.editor()?.caret_unit();
            Some((d.id, unit))
        }) else {
            return;
        };
        self.resolve_symbol(id, unit, ResolveMode::References);
    }

    pub(super) fn command_hover_at(&mut self, id: u64, unit: Option<usize>) {
        let Some(doc) = self.documents.iter().find(|d| d.id == id) else {
            return;
        };
        let Some(editor) = doc.editor() else {
            return;
        };
        let Some(unit) = unit else {
            editor.set_link(None);
            return;
        };
        let Some((word, range)) = editor.word_range_at(unit) else {
            editor.set_link(None);
            return;
        };
        if is_valid_ident(&word) && word.len() >= 2 {
            editor.set_link(Some(range));
        } else {
            editor.set_link(None);
        }
    }

    pub(super) fn follow_at(&mut self, id: u64, unit: usize) {
        self.resolve_symbol(id, unit, ResolveMode::GoToDef);
    }

    fn resolve_symbol(&mut self, id: u64, unit: usize, mode: ResolveMode) {
        let Some((origin_path, home, text, ident)) =
            self.documents.iter().find(|d| d.id == id).and_then(|d| {
                let editor = d.editor()?;
                let (word, _) = editor.word_range_at(unit)?;
                is_valid_ident(&word).then(|| (d.path.clone(), d.home.clone(), editor.text(), word))
            })
        else {
            return;
        };

        // Try semantic LSP first for local workspaces; fall back to heuristic search if empty/absent.
        if home.host.is_none() && crate::backend::lsp::codec::spec_for_path(&origin_path).is_some()
        {
            let (line, character) = utf16_unit_to_lsp_pos(&text, unit);
            let channel = match mode {
                ResolveMode::References => "lsp:references",
                _ => "lsp:definition",
            };
            self.nav.next_token += 1;
            let token = format!("desk-lsp-nav-{}", self.nav.next_token);
            let title = match mode {
                ResolveMode::References => format!("{} “{ident}”", self.say("引用", "References")),
                _ => format!("{} “{ident}”", self.say("定义", "Definition")),
            };
            if mode != ResolveMode::GoToDef {
                self.nav.peek = Some(PeekState {
                    origin_path: origin_path.clone(),
                    title: title.clone(),
                    items: Vec::new(),
                    selected: 0,
                    loading: true,
                    request_token: token.clone(),
                });
            }
            let req = json!({
                "rootPath": home.folder,
                "filePath": origin_path,
                "line": line,
                "character": character,
            });
            let origin_for_cb = origin_path.clone();
            let home_for_cb = home.clone();
            let text_for_cb = text.clone();
            let ident_for_cb = ident.clone();
            self.client.ask(channel, vec![req], move |desk, answer| {
                let locs: Vec<Location> = answer
                    .ok()
                    .and_then(|v| v["locations"].as_array().cloned())
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|item| {
                        let path = item["path"].as_str()?.to_owned();
                        let line = item["line"].as_u64()? as usize;
                        let col = item["col"].as_u64().unwrap_or(1) as usize;
                        let preview = desk
                            .document(&path)
                            .and_then(Document::text)
                            .or_else(|| std::fs::read_to_string(&path).ok())
                            .and_then(|src| {
                                src.lines()
                                    .nth(line.saturating_sub(1))
                                    .map(|l| l.trim().to_owned())
                            })
                            .unwrap_or_else(|| {
                                format!("{}:{line}", path.rsplit('/').next().unwrap_or(&path))
                            });
                        Some(Location {
                            path,
                            line,
                            col,
                            preview,
                            score: 200,
                        })
                    })
                    .collect();
                if !locs.is_empty() {
                    if mode == ResolveMode::GoToDef && locs.len() == 1 {
                        let loc = &locs[0];
                        desk.jump_to_location(&loc.path, loc.line, loc.col);
                    } else {
                        desk.nav.peek = Some(PeekState {
                            origin_path: origin_for_cb,
                            title,
                            items: locs,
                            selected: 0,
                            loading: false,
                            request_token: token,
                        });
                    }
                    return;
                }
                desk.resolve_symbol_fallback(
                    origin_for_cb,
                    home_for_cb,
                    text_for_cb,
                    ident_for_cb,
                    mode,
                );
            });
            return;
        }
        self.resolve_symbol_fallback(origin_path, home, text, ident, mode);
    }

    fn resolve_symbol_fallback(
        &mut self,
        origin_path: String,
        home: crate::desk::home::Home,
        text: String,
        ident: String,
        mode: ResolveMode,
    ) {
        let imports = extract_imports(&origin_path, &text);
        let local_defs = find_definitions_in_text(&origin_path, &text, &ident);
        if mode == ResolveMode::GoToDef && local_defs.len() == 1 {
            let loc = &local_defs[0];
            return self.jump_to_location(&loc.path, loc.line, loc.col);
        }
        self.nav.next_token += 1;
        let token = format!("desk-nav-{}", self.nav.next_token);
        let title = match mode {
            ResolveMode::References => format!("{} “{ident}”", self.say("引用", "References")),
            _ => format!("{} “{ident}”", self.say("定义", "Definition")),
        };
        if mode != ResolveMode::GoToDef {
            self.nav.peek = Some(PeekState {
                origin_path: origin_path.clone(),
                title,
                items: if mode == ResolveMode::PeekDef {
                    local_defs.clone()
                } else {
                    Vec::new()
                },
                selected: 0,
                loading: true,
                request_token: token.clone(),
            });
        }
        let root = home.folder.clone();
        let req = home.about(json!({
            "rootPath": root,
            "query": ident,
            "caseSensitive": true,
            "wholeWord": true,
            "useRegex": false,
            "maxResults": 160,
            "requestToken": token,
        }));
        self.client
            .ask("fs:search", vec![req], move |desk, answer| {
                let Ok(answer) = answer else {
                    if let Some(peek) = desk.nav.peek.as_mut().filter(|p| p.request_token == token)
                    {
                        peek.loading = false;
                    }
                    return;
                };
                let mut matches = parse_search_locations(&root, &answer);
                for def in local_defs {
                    if !matches
                        .iter()
                        .any(|m| m.path == def.path && m.line == def.line)
                    {
                        matches.push(def);
                    }
                }
                let defs_only = mode != ResolveMode::References;
                let ranked =
                    rank_workspace_matches(&origin_path, &imports, &ident, matches, defs_only);
                if mode == ResolveMode::GoToDef {
                    if ranked.len() == 1 {
                        let loc = &ranked[0];
                        desk.jump_to_location(&loc.path, loc.line, loc.col);
                    } else if !ranked.is_empty() {
                        desk.nav.peek = Some(PeekState {
                            origin_path,
                            title: format!("{} “{ident}”", desk.say("定义", "Definitions")),
                            items: ranked,
                            selected: 0,
                            loading: false,
                            request_token: token,
                        });
                    } else {
                        let msg = format!(
                            "{} “{ident}”",
                            desk.say("未找到定义", "No definition found for")
                        );
                        desk.tell(msg, None);
                    }
                } else if let Some(peek) =
                    desk.nav.peek.as_mut().filter(|p| p.request_token == token)
                {
                    peek.loading = false;
                    peek.items = ranked;
                    peek.selected = 0;
                }
            });
    }

    pub(super) fn hover_at(&mut self, id: u64, unit: usize, x: f64, y: f64) {
        let Some((path, root, is_local, text, word, problem, info)) =
            self.documents.iter().find(|d| d.id == id).and_then(|d| {
                let editor = d.editor()?;
                let text = editor.text();
                let problem = d
                    .problems
                    .iter()
                    .find(|p| p.place.start <= unit && unit <= p.place.end)
                    .map(|p| (p.severity, p.message.clone()));
                let word = editor
                    .word_range_at(unit)
                    .filter(|(w, _)| is_valid_ident(w) && w.len() >= 2)
                    .map(|(w, _)| w);
                let info = word
                    .as_deref()
                    .and_then(|w| hover_for_symbol(&d.path, &text, w));
                Some((
                    d.path.clone(),
                    d.home.folder.clone(),
                    d.home.host.is_none(),
                    text,
                    word,
                    problem,
                    info,
                ))
            })
        else {
            self.nav.hover = None;
            return;
        };

        if problem.is_some() || info.is_some() {
            self.nav.hover = Some(HoverOverlay {
                path: path.clone(),
                x,
                y,
                problem: problem.clone(),
                info,
            });
        } else {
            self.nav.hover = None;
        }

        if is_local && word.is_some() && crate::backend::lsp::codec::spec_for_path(&path).is_some()
        {
            self.nav.hover_round += 1;
            let round = self.nav.hover_round;
            let (line, character) = utf16_unit_to_lsp_pos(&text, unit);
            let word_owned = word.unwrap_or_default();
            let req = json!({
                "rootPath": root,
                "filePath": path,
                "line": line,
                "character": character,
            });
            self.client
                .ask("lsp:hover", vec![req], move |desk, answer| {
                    if desk.nav.hover_round != round {
                        return;
                    }
                    let Ok(val) = answer else {
                        return;
                    };
                    let Some(md) = val["text"].as_str().filter(|s| !s.trim().is_empty()) else {
                        return;
                    };
                    let lsp_info = parse_lsp_hover(&word_owned, md);
                    desk.nav.hover = Some(HoverOverlay {
                        path,
                        x,
                        y,
                        problem,
                        info: Some(lsp_info),
                    });
                });
        }
    }

    // ---- completions ----

    pub(super) fn complete_at(&mut self, id: u64, explicit: bool) {
        let Some((path, root, is_local, text, caret, range, items, caret_x, caret_y, line_h)) =
            self.documents.iter().find(|d| d.id == id).and_then(|d| {
                let editor = d.editor()?;
                if !d.can_be_changed() {
                    return None;
                }
                let text = editor.text();
                let caret = editor.caret_unit();
                let (range, items) = completions_for(&d.path, &text, caret);
                if !explicit && range.len() < 2 {
                    // Auto-trigger on `<`, `:`, `"`, or `.` too.
                    let prev = if caret > 0 {
                        utf16_slice(&text, &(caret - 1..caret))
                    } else {
                        String::new()
                    };
                    if !matches!(prev.as_str(), "<" | ":" | "\"" | ".") {
                        return None;
                    }
                }
                let (cx, cy, lh) = editor.caret_rect();
                Some((
                    d.path.clone(),
                    d.home.folder.clone(),
                    d.home.host.is_none(),
                    text,
                    caret,
                    range,
                    items,
                    cx,
                    cy,
                    lh,
                ))
            })
        else {
            self.nav.suggest = None;
            return;
        };

        if items.is_empty() {
            self.nav.suggest = None;
        } else {
            self.nav.suggest = Some(SuggestState {
                path: path.clone(),
                range: range.clone(),
                items,
                selected: 0,
                x: caret_x,
                y: caret_y,
                line_h,
            });
        }

        if is_local && crate::backend::lsp::codec::spec_for_path(&path).is_some() {
            self.nav.suggest_round += 1;
            let round = self.nav.suggest_round;
            let (line, character) = utf16_unit_to_lsp_pos(&text, caret);
            let req = json!({
                "rootPath": root,
                "filePath": path,
                "line": line,
                "character": character,
            });
            self.client
                .ask("lsp:completion", vec![req], move |desk, answer| {
                    if desk.nav.suggest_round != round {
                        return;
                    }
                    let Ok(val) = answer else {
                        return;
                    };
                    let lsp_items: Vec<CompletionItem> = val["items"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|it| {
                            let label = it["label"].as_str()?.to_owned();
                            let insert = it["insert"].as_str().unwrap_or(&label).to_owned();
                            let detail = it["detail"].as_str().unwrap_or_default().to_owned();
                            let kind =
                                lsp_kind_to_symbol_kind(it["kind"].as_str().unwrap_or_default());
                            Some(CompletionItem {
                                label,
                                detail,
                                insert,
                                kind,
                            })
                        })
                        .collect();
                    if lsp_items.is_empty() {
                        return;
                    }
                    if let Some(suggest) = desk
                        .nav
                        .suggest
                        .as_mut()
                        .filter(|s| s.path == path && s.range == range)
                    {
                        let mut merged = lsp_items;
                        for existing in &suggest.items {
                            if !merged.iter().any(|m| m.label == existing.label) {
                                merged.push(existing.clone());
                            }
                        }
                        merged.truncate(50);
                        suggest.items = merged;
                        suggest.selected = 0;
                    } else {
                        desk.nav.suggest = Some(SuggestState {
                            path,
                            range,
                            items: lsp_items,
                            selected: 0,
                            x: caret_x,
                            y: caret_y,
                            line_h,
                        });
                    }
                });
        }
    }

    pub(super) fn accept_completion(&mut self) -> bool {
        let Some(suggest) = self.nav.suggest.take() else {
            return false;
        };
        let Some(item) = suggest.items.get(suggest.selected) else {
            return false;
        };
        let Some(editor) = self
            .document(&suggest.path)
            .and_then(Document::editor)
            .cloned()
        else {
            return false;
        };
        editor.replace_range(suggest.range, &item.insert);
        true
    }

    pub(in crate::desk) fn take_editor_overlay_key(&mut self, chord: &Chord) -> bool {
        if self.is_covered() || !chord.is_plain() {
            return false;
        }
        let cur_path = self.current_file();
        if let Some(suggest) = self.nav.suggest.as_ref() {
            if cur_path.as_deref() == Some(suggest.path.as_str()) {
                match chord.key.as_str() {
                    "Escape" => {
                        super::super::enter(|desk| desk.nav.suggest = None);
                        return true;
                    }
                    "ArrowDown" => {
                        super::super::enter(|desk| {
                            if let Some(s) =
                                desk.nav.suggest.as_mut().filter(|s| !s.items.is_empty())
                            {
                                s.selected = (s.selected + 1) % s.items.len();
                            }
                        });
                        return true;
                    }
                    "ArrowUp" => {
                        super::super::enter(|desk| {
                            if let Some(s) =
                                desk.nav.suggest.as_mut().filter(|s| !s.items.is_empty())
                            {
                                s.selected = (s.selected + s.items.len() - 1) % s.items.len();
                            }
                        });
                        return true;
                    }
                    "Enter" | "Tab" => {
                        super::super::enter(|desk| {
                            desk.accept_completion();
                        });
                        return true;
                    }
                    _ => {}
                }
            }
        }
        if let Some(peek) = self.nav.peek.as_ref() {
            if cur_path.as_deref() == Some(peek.origin_path.as_str()) {
                match chord.key.as_str() {
                    "Escape" => {
                        super::super::enter(|desk| desk.nav.peek = None);
                        return true;
                    }
                    "ArrowDown" => {
                        super::super::enter(|desk| {
                            if let Some(p) = desk.nav.peek.as_mut().filter(|p| !p.items.is_empty())
                            {
                                p.selected = (p.selected + 1) % p.items.len();
                            }
                        });
                        return true;
                    }
                    "ArrowUp" => {
                        super::super::enter(|desk| {
                            if let Some(p) = desk.nav.peek.as_mut().filter(|p| !p.items.is_empty())
                            {
                                p.selected = (p.selected + p.items.len() - 1) % p.items.len();
                            }
                        });
                        return true;
                    }
                    "Enter" if !peek.items.is_empty() => {
                        super::super::enter(|desk| {
                            let target = desk
                                .nav
                                .peek
                                .take()
                                .and_then(|p| p.items.get(p.selected).cloned());
                            if let Some(loc) = target {
                                desk.jump_to_location(&loc.path, loc.line, loc.col);
                            }
                        });
                        return true;
                    }
                    _ => {}
                }
            }
        }
        false
    }

    // ---- LSP synchronization & live diagnostics ----

    pub(super) fn lsp_did_open(&mut self, id: u64) {
        let Some((root, path, text)) = self.documents.iter().find(|d| d.id == id).and_then(|d| {
            if d.home.host.is_some() || d.large {
                return None;
            }
            crate::backend::lsp::codec::spec_for_path(&d.path)?;
            Some((d.home.folder.clone(), d.path.clone(), d.editor()?.text()))
        }) else {
            return;
        };
        self.client.tell(
            "lsp:didOpen",
            json!({ "rootPath": root, "filePath": path, "text": text }),
        );
    }

    pub(super) fn lsp_did_change_soon(&mut self, id: u64, round: u64) {
        let Some(path) = self.documents.iter().find(|d| d.id == id).and_then(|d| {
            (d.home.host.is_none()
                && !d.large
                && crate::backend::lsp::codec::spec_for_path(&d.path).is_some())
            .then(|| d.path.clone())
        }) else {
            return;
        };
        self.later(Duration::from_millis(220), move |desk| {
            let Some((root, text)) = desk
                .documents
                .iter()
                .find(|d| d.id == id && d.round == round)
                .and_then(|d| Some((d.home.folder.clone(), d.editor()?.text())))
            else {
                return;
            };
            desk.client.tell(
                "lsp:didChange",
                json!({ "rootPath": root, "filePath": path, "text": text }),
            );
        });
    }

    pub(super) fn lsp_did_save(&mut self, id: u64) {
        let Some((root, path, text)) = self.documents.iter().find(|d| d.id == id).and_then(|d| {
            if d.home.host.is_some() || d.large {
                return None;
            }
            crate::backend::lsp::codec::spec_for_path(&d.path)?;
            Some((d.home.folder.clone(), d.path.clone(), d.editor()?.text()))
        }) else {
            return;
        };
        self.client.tell(
            "lsp:didSave",
            json!({ "rootPath": root, "filePath": path, "text": text }),
        );
    }

    pub(super) fn lsp_did_close(&mut self, root: &str, path: &str) {
        if crate::backend::lsp::codec::spec_for_path(path).is_none() {
            return;
        }
        self.client.tell(
            "lsp:didClose",
            json!({ "rootPath": root, "filePath": path }),
        );
    }

    pub(in crate::desk) fn hear_lsp_diagnostics(&mut self, payload: &Value) {
        let Some(path) = payload["path"].as_str() else {
            return;
        };
        let Some((id, text, editor)) =
            self.documents
                .iter()
                .find(|d| d.path == path)
                .and_then(|d| {
                    let editor = d.editor()?.clone();
                    Some((d.id, editor.text(), editor))
                })
        else {
            return;
        };
        let total = text.encode_utf16().count();
        let problems: Vec<Problem> = payload["diagnostics"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|d| {
                let start = lsp_pos_to_utf16_unit(
                    &text,
                    d["startLine"].as_u64().unwrap_or(0),
                    d["startChar"].as_u64().unwrap_or(0),
                );
                let mut end = lsp_pos_to_utf16_unit(
                    &text,
                    d["endLine"].as_u64().unwrap_or(0),
                    d["endChar"].as_u64().unwrap_or(0),
                );
                if end <= start {
                    end = (start + 1).min(total);
                }
                let severity = match d["severity"].as_str() {
                    Some("warning") => Severity::Warning,
                    _ => Severity::Error,
                };
                let msg = d["message"].as_str()?.trim();
                let source = d["source"].as_str().unwrap_or_default();
                let full_msg = if source.is_empty() {
                    msg.to_owned()
                } else {
                    format!("[{source}] {msg}")
                };
                Some(Problem {
                    place: start..end,
                    severity,
                    message: full_msg,
                })
            })
            .collect();
        editor.set_problems(problems.clone());
        if let Some(doc) = self.by_id(id) {
            doc.problems = problems;
        }
    }

    // ---- JSON validation & problems ----

    pub(super) fn refresh_problems(&mut self, id: u64) {
        let Some((path, text, editor)) = self.documents.iter().find(|d| d.id == id).and_then(|d| {
            let editor = d.editor()?.clone();
            let text = editor.text();
            (text.len() <= MAX_VALIDATE_BYTES).then(|| (d.path.clone(), text, editor))
        }) else {
            return;
        };
        let problems = validate_json(&path, &text);
        editor.set_problems(problems.clone());
        if let Some(doc) = self.by_id(id) {
            doc.problems = problems;
        }
    }

    pub(super) fn jump_next_problem(&mut self, id: u64) {
        let Some(doc) = self.documents.iter().find(|d| d.id == id) else {
            return;
        };
        let Some(editor) = doc.editor() else {
            return;
        };
        let Some(first) = doc.problems.first() else {
            return;
        };
        let caret = editor.caret_unit();
        let next = doc
            .problems
            .iter()
            .find(|p| p.place.start > caret)
            .unwrap_or(first);
        let text = editor.text();
        let mut line_start = 0usize;
        for (line, part) in (1usize..).zip(text.split('\n')) {
            let len = part.encode_utf16().count();
            if next.place.start <= line_start + len {
                let col = next.place.start.saturating_sub(line_start) + 1;
                editor.go_to(Spot {
                    line,
                    column: col,
                    length: next.place.len(),
                });
                editor.focus();
                break;
            }
            line_start += len + 1;
        }
    }

    // ---- linked JSX/HTML tags ----

    pub(super) fn track_tag_pair(&mut self, id: u64) {
        if self.nav.linked_tag_guard {
            return;
        }
        let Some((caret, pair)) = self.documents.iter().find(|d| d.id == id).and_then(|d| {
            let editor = d.editor()?;
            let text = editor.text();
            let caret = editor.caret_unit();
            let pair = matching_tag_ranges(&d.path, &text, caret).map(|(open, close)| {
                let name = utf16_slice(&text, &open);
                (id, open, close, name)
            });
            Some((caret, pair))
        }) else {
            return;
        };
        if pair.is_some() {
            self.nav.last_tag = pair;
            return;
        }
        // Keep the previous pair when AppKit fires selection-change right after a tag edit,
        // before document_changed has mirrored the edit to the closing/opening tag.
        let keep = self
            .nav
            .last_tag
            .as_ref()
            .is_some_and(|(tid, open, close, _)| {
                *tid == id
                    && ((open.start..=open.end + 8).contains(&caret)
                        || (close.start..=close.end + 8).contains(&caret))
            });
        if !keep {
            self.nav.last_tag = None;
        }
    }

    pub(super) fn mirror_tag_edit(&mut self, id: u64) {
        if self.nav.linked_tag_guard {
            return;
        }
        let Some((tag_id, old_open, old_close, old_name)) = self.nav.last_tag.clone() else {
            return self.track_tag_pair(id);
        };
        if tag_id != id {
            return self.track_tag_pair(id);
        }
        let Some(editor) = self
            .documents
            .iter()
            .find(|d| d.id == id)
            .and_then(Document::editor)
            .cloned()
        else {
            return;
        };
        let text = editor.text();
        let total = text.encode_utf16().count();
        let old_len = old_name.encode_utf16().count() as isize;
        let caret = editor.caret_unit();
        // Check if caret is near opening tag name.
        let near_open = caret >= old_open.start && caret <= old_open.end + 12;
        let near_close = caret >= old_close.start.saturating_sub(12) && caret <= total;
        let close_unchanged_at = |new_name: &str| {
            let delta = new_name.encode_utf16().count() as isize - old_len;
            let cs = (old_close.start as isize + delta).max(0) as usize;
            let ce = (old_close.end as isize + delta).max(0) as usize;
            (cs <= ce && ce <= total && utf16_slice(&text, &(cs..ce)) == old_name).then_some(cs..ce)
        };
        if near_open {
            // Read new tag name starting at old_open.start until non-tag-name char.
            let mut end = old_open.start;
            let units: Vec<u16> = text.encode_utf16().collect();
            let rest = String::from_utf16_lossy(&units[old_open.start.min(units.len())..]);
            for ch in rest.chars() {
                if ch.is_alphanumeric() || matches!(ch, '_' | '-' | ':' | '.') {
                    end += ch.len_utf16();
                } else {
                    break;
                }
            }
            let new_name = utf16_slice(&text, &(old_open.start..end));
            if !new_name.is_empty() && new_name != old_name {
                if let Some(close_range) = close_unchanged_at(&new_name) {
                    self.nav.linked_tag_guard = true;
                    editor.patch_range(close_range.clone(), &new_name);
                    self.nav.linked_tag_guard = false;
                    let new_close_end = close_range.start + new_name.encode_utf16().count();
                    self.nav.last_tag = Some((
                        id,
                        old_open.start..end,
                        close_range.start..new_close_end,
                        new_name,
                    ));
                    return;
                }
            }
        } else if near_close {
            let open_ok = old_open.end <= total && utf16_slice(&text, &old_open) == old_name;
            if open_ok && old_close.start <= total {
                let units: Vec<u16> = text.encode_utf16().collect();
                let rest = String::from_utf16_lossy(&units[old_close.start..]);
                let mut end = old_close.start;
                for ch in rest.chars() {
                    if ch.is_alphanumeric() || matches!(ch, '_' | '-' | ':' | '.') {
                        end += ch.len_utf16();
                    } else {
                        break;
                    }
                }
                let new_name = utf16_slice(&text, &(old_close.start..end));
                if !new_name.is_empty() && new_name != old_name {
                    let delta = new_name.encode_utf16().count() as isize - old_len;
                    self.nav.linked_tag_guard = true;
                    editor.patch_range(old_open.clone(), &new_name);
                    self.nav.linked_tag_guard = false;
                    let cs = (old_close.start as isize + delta).max(0) as usize;
                    let ce = (end as isize + delta).max(0) as usize;
                    self.nav.last_tag = Some((
                        id,
                        old_open.start..old_open.start + new_name.encode_utf16().count(),
                        cs..ce,
                        new_name,
                    ));
                    return;
                }
            }
        }
        self.track_tag_pair(id);
    }

    // ---- UI overlays ----

    pub(super) fn problem_pill(&self, document: &Document) -> Option<Element> {
        let (errs, warns) = problem_summary(&document.problems);
        if errs == 0 && warns == 0 {
            return None;
        }
        let id = document.id;
        let theme = &self.theme;
        let (color, label) = if errs > 0 && warns > 0 {
            (theme.destructive, format!("{errs} · {warns}"))
        } else if errs > 0 {
            (
                theme.destructive,
                format!("{errs} {}", self.say("错误", "err")),
            )
        } else {
            (
                theme.warning,
                format!("{warns} {}", self.say("警告", "warn")),
            )
        };
        let sign = if errs > 0 {
            "xmark.circle.fill"
        } else {
            "exclamationmark.triangle.fill"
        };
        Some(
            row([icon(sign, 11.0, color), words(label, 11.5, color).medium()])
                .name("editor-problems")
                .gap(4.0)
                .height(20.0)
                .pad_x(6.0)
                .radius(5.0)
                .background(color.alpha(0.12))
                .hover(color.alpha(0.20))
                .on_click(on(move |desk| desk.jump_next_problem(id))),
        )
    }

    pub(super) fn hover_card_layer(&self, doc: &Document, area: (f64, f64)) -> Option<Element> {
        let hover = self.nav.hover.as_ref().filter(|h| h.path == doc.path)?;
        let theme = &self.theme;
        let mut parts = Vec::new();
        if let Some((sev, msg)) = &hover.problem {
            let color = match sev {
                Severity::Error => theme.destructive,
                Severity::Warning => theme.warning,
            };
            parts.push(
                row([
                    icon(
                        if *sev == Severity::Error {
                            "xmark.circle.fill"
                        } else {
                            "exclamationmark.triangle.fill"
                        },
                        11.0,
                        color,
                    ),
                    words(msg, 12.0, theme.foreground).lines(3).grow(),
                ])
                .gap(6.0),
            );
        }
        if let Some(info) = &hover.info {
            if !parts.is_empty() {
                parts.push(line(theme.border));
            }
            parts.push(
                words(&info.signature, 11.5, theme.foreground)
                    .mono()
                    .lines(2),
            );
            if !info.doc.is_empty() {
                parts.push(words(&info.doc, 11.5, theme.muted_foreground).lines(5));
            }
            if let Some(loc) = &info.location {
                parts.push(words(loc, 10.5, theme.muted_foreground));
            }
        }
        let max_w = 380.0_f64.min((area.0 - 24.0).max(160.0));
        let x = hover.x.clamp(12.0, (area.0 - max_w - 12.0).max(12.0));
        let y = if hover.y > 140.0 {
            hover.y - 96.0
        } else {
            hover.y + 22.0
        }
        .clamp(8.0, (area.1 - 120.0).max(8.0));
        let card = column(parts)
            .name("editor-hover")
            .gap(5.0)
            .pad(8.0, 10.0, 8.0, 10.0)
            .width(max_w)
            .radius(8.0)
            .background(theme.popover)
            .border(theme.border);
        Some(
            column([card])
                .align(Align::Start)
                .justify(Align::Start)
                .pad(y, 0.0, 0.0, x)
                .cover(),
        )
    }

    pub(super) fn completion_popup_layer(
        &self,
        doc: &Document,
        area: (f64, f64),
    ) -> Option<Element> {
        let suggest = self.nav.suggest.as_ref().filter(|s| s.path == doc.path)?;
        if suggest.items.is_empty() {
            return None;
        }
        let theme = &self.theme;
        let shown = suggest.items.len().min(POPUP_ROWS);
        let h = shown as f64 * POPUP_ROW_H + 8.0;
        let w = 280.0_f64.min((area.0 - 20.0).max(160.0));
        let x = suggest.x.clamp(8.0, (area.0 - w - 8.0).max(8.0));
        let below = suggest.y + suggest.line_h + 2.0;
        let y = if below + h <= area.1 - 32.0 {
            below
        } else {
            (suggest.y - h - 2.0).max(8.0)
        };
        let rows: Vec<Element> = suggest
            .items
            .iter()
            .take(POPUP_ROWS)
            .enumerate()
            .map(|(idx, item)| {
                let is_sel = idx == suggest.selected;
                let bg = if is_sel { theme.accent } else { theme.popover };
                row([
                    icon(item.kind.icon(), 12.0, theme.muted_foreground),
                    words(&item.label, 12.0, theme.foreground).mono().grow(),
                    words(&item.detail, 10.5, theme.muted_foreground),
                ])
                .key(format!("cand-{idx}"))
                .gap(7.0)
                .height(POPUP_ROW_H)
                .pad_x(8.0)
                .radius(4.0)
                .background(bg)
                .on_click(on(move |desk| {
                    if let Some(s) = desk.nav.suggest.as_mut() {
                        s.selected = idx;
                    }
                    desk.accept_completion();
                }))
            })
            .collect();
        let popup = column(rows)
            .name("completion-popup")
            .pad(4.0, 4.0, 4.0, 4.0)
            .width(w)
            .radius(7.0)
            .background(theme.popover)
            .border(theme.border);
        Some(
            column([popup])
                .align(Align::Start)
                .justify(Align::Start)
                .pad(y, 0.0, 0.0, x)
                .cover(),
        )
    }

    pub(super) fn peek_panel_view(&self, doc: &Document) -> Option<Element> {
        let peek = self
            .nav
            .peek
            .as_ref()
            .filter(|p| p.origin_path == doc.path)?;
        let theme = &self.theme;
        let count_text = if peek.loading {
            self.say("搜索中…", "Searching…").to_owned()
        } else {
            format!("{}", peek.items.len())
        };
        let header = row([
            icon("location.magnifyingglass", 12.0, theme.muted_foreground),
            words(&peek.title, 12.0, theme.foreground).medium(),
            words(count_text, 11.5, theme.muted_foreground).grow(),
            row([icon("xmark", 10.0, theme.muted_foreground)])
                .name("close peek")
                .size(22.0, 22.0)
                .radius(5.0)
                .justify(Align::Center)
                .hover(theme.accent)
                .on_click(on(|desk| desk.nav.peek = None)),
        ])
        .gap(6.0)
        .height(28.0)
        .pad(0.0, 8.0, 0.0, 12.0)
        .background(theme.sidebar);

        let folder = doc.home.folder.clone();
        let body = if peek.items.is_empty() && !peek.loading {
            row([words(
                self.say("没有找到匹配项", "No matches found"),
                12.0,
                theme.muted_foreground,
            )])
            .pad(12.0, 12.0, 12.0, 12.0)
            .grow()
        } else {
            let items = Rc::new(peek.items.clone());
            let selected = peek.selected;
            let theme_c = theme.clone();
            let rows = List::new(
                items.len(),
                RowHeight::Exactly(24.0),
                {
                    let items = Rc::clone(&items);
                    move |idx| format!("peek-{idx}-{}", items[idx].line)
                },
                move |idx| {
                    let loc = &items[idx];
                    let rel = loc
                        .path
                        .strip_prefix(folder.trim_end_matches('/'))
                        .and_then(|s| s.strip_prefix('/'))
                        .unwrap_or(&loc.path)
                        .to_owned();
                    let (p, line, col) = (loc.path.clone(), loc.line, loc.col);
                    row([
                        words(format!("{rel}:{line}"), 11.5, theme_c.info).mono(),
                        words(&loc.preview, 11.5, theme_c.foreground).mono().grow(),
                    ])
                    .key(format!("peek-{idx}"))
                    .gap(10.0)
                    .height(24.0)
                    .pad_x(12.0)
                    .background_if(idx == selected, theme_c.accent)
                    .hover(theme_c.accent)
                    .on_click(on(move |desk| {
                        desk.nav.peek = None;
                        desk.jump_to_location(&p, line, col);
                    }))
                },
            );
            column([list(rows)]).name("peek-list").grow()
        };
        Some(
            column([line(theme.border), header, body])
                .name("peek-panel")
                .height(PEEK_HEIGHT)
                .background(theme.editor),
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ResolveMode {
    GoToDef,
    PeekDef,
    References,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_utf16_offsets_and_lsp_positions_with_cjk_and_emoji() {
        let src = "fn 咕咕嘎嘎() {\n    let s = \"🚀ok\";\n}\n";
        // Line 0: "fn 咕咕嘎嘎() {" -> 11 UTF-16 units + '\n' = 12
        assert_eq!(utf16_unit_to_lsp_pos(src, 0), (0, 0));
        assert_eq!(utf16_unit_to_lsp_pos(src, 3), (0, 3));
        assert_eq!(lsp_pos_to_utf16_unit(src, 0, 3), 3);
        // Line 1 starts at UTF-16 offset 12; "    let s = \"🚀" has 13 + 2 (surrogate pair) = 15 units
        let emoji_after = lsp_pos_to_utf16_unit(src, 1, 15);
        assert_eq!(emoji_after, 27);
        assert_eq!(utf16_unit_to_lsp_pos(src, emoji_after), (1, 15));
    }

    #[test]
    fn parses_fenced_lsp_hover_into_signature_and_doc() {
        let info = parse_lsp_hover(
            "spawn",
            "```rust\npub fn spawn(cmd: &str) -> Result<()>\n```\n\nStarts a server.",
        );
        assert_eq!(info.title, "spawn");
        assert_eq!(info.signature, "pub fn spawn(cmd: &str) -> Result<()>");
        assert_eq!(info.doc, "Starts a server.");
        assert_eq!(info.location.as_deref(), Some("LSP"));
    }
}
