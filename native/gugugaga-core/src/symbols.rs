//! Pure-Rust symbol extraction, Go to Definition ranking, Hover docs, and linked JSX/HTML tags.

use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SymbolKind {
    Function,
    Method,
    Struct,
    Class,
    Enum,
    Trait,
    Interface,
    Type,
    Const,
    Variable,
    Module,
    Property,
    Heading,
    Tag,
}

impl SymbolKind {
    pub fn icon(self) -> &'static str {
        match self {
            Self::Function | Self::Method => "function",
            Self::Struct | Self::Class => "shippingbox",
            Self::Enum => "list.bullet",
            Self::Trait | Self::Interface => "rectangle.connected.to.line.below",
            Self::Type => "textformat",
            Self::Const | Self::Variable => "cube",
            Self::Module => "folder",
            Self::Property => "tag",
            Self::Heading => "number",
            Self::Tag => "chevron.left.forwardslash.chevron.right",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Function => "fn",
            Self::Method => "method",
            Self::Struct => "struct",
            Self::Class => "class",
            Self::Enum => "enum",
            Self::Trait => "trait",
            Self::Interface => "interface",
            Self::Type => "type",
            Self::Const => "const",
            Self::Variable => "var",
            Self::Module => "mod",
            Self::Property => "prop",
            Self::Heading => "heading",
            Self::Tag => "tag",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentSymbol {
    pub name: String,
    pub detail: String,
    pub kind: SymbolKind,
    /// 1-based line and UTF-16 column.
    pub line: usize,
    pub col: usize,
    pub end_line: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Location {
    pub path: String,
    /// 1-based line and UTF-16 column.
    pub line: usize,
    pub col: usize,
    pub preview: String,
    pub score: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HoverInfo {
    pub title: String,
    pub signature: String,
    pub doc: String,
    pub location: Option<String>,
}

fn extension(path: &str) -> String {
    path.rsplit_once('.')
        .map_or("", |it| it.1)
        .to_ascii_lowercase()
}

pub fn is_ident_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_' || ch == '$'
}

fn col_utf16(line: &str, byte_idx: usize) -> usize {
    line[..byte_idx.min(line.len())].encode_utf16().count() + 1
}

fn take_ident(s: &str) -> Option<&str> {
    let trimmed = s.trim_start();
    let end = trimmed
        .char_indices()
        .take_while(|(i, c)| {
            if *i == 0 {
                c.is_alphabetic() || *c == '_' || *c == '$'
            } else {
                is_ident_char(*c)
            }
        })
        .last()
        .map(|(i, c)| i + c.len_utf8())?;
    (end > 0).then_some(&trimmed[..end])
}

fn strip_rust_vis(line: &str) -> &str {
    let mut s = line.trim_start();
    if let Some(rest) = s.strip_prefix("pub") {
        let rest = rest.trim_start();
        if let Some(after) = rest.strip_prefix('(') {
            if let Some(close) = after.find(')') {
                s = after[close + 1..].trim_start();
            }
        } else if rest.len() < s.len() - 3 || rest.starts_with(char::is_whitespace) {
            s = rest.trim_start();
        }
    }
    for kw in ["unsafe ", "async ", "const ", "extern \"C\" ", "extern "] {
        if let Some(rest) = s.strip_prefix(kw) {
            s = rest.trim_start();
        }
    }
    s
}

fn strip_ts_mods(line: &str) -> &str {
    let mut s = line.trim_start();
    for _ in 0..4 {
        let mut moved = false;
        for kw in [
            "export ",
            "default ",
            "declare ",
            "abstract ",
            "public ",
            "private ",
            "protected ",
            "static ",
            "readonly ",
            "async ",
            "override ",
        ] {
            if let Some(rest) = s.strip_prefix(kw) {
                s = rest.trim_start();
                moved = true;
            }
        }
        if !moved {
            break;
        }
    }
    s
}

fn brace_delta(line: &str) -> i32 {
    let mut delta = 0i32;
    let mut in_str: Option<char> = None;
    let mut prev = '\0';
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if let Some(q) = in_str {
            if ch == q && prev != '\\' {
                in_str = None;
            }
        } else if ch == '/' && chars.get(i + 1) == Some(&'/') {
            break;
        } else if ch == '"' || ch == '\'' || ch == '`' {
            in_str = Some(ch);
        } else if ch == '{' {
            delta += 1;
        } else if ch == '}' {
            delta -= 1;
        }
        prev = ch;
        i += 1;
    }
    delta
}

fn line_indent(line: &str) -> usize {
    let mut cols = 0;
    for ch in line.chars() {
        match ch {
            ' ' => cols += 1,
            '\t' => cols += 4 - (cols % 4),
            _ => break,
        }
    }
    cols
}

fn close_brace_scopes(
    scopes: &mut Vec<(usize, String, i32)>,
    syms: &mut [DocumentSymbol],
    depth: i32,
    line: usize,
) {
    while let Some((sym_idx, _, start_depth)) = scopes.last().cloned() {
        if depth <= start_depth {
            scopes.pop();
            if let Some(sym) = syms.get_mut(sym_idx) {
                sym.end_line = line;
            }
        } else {
            break;
        }
    }
}

pub fn extract_document_symbols(path: &str, text: &str) -> Vec<DocumentSymbol> {
    let ext = extension(path);
    match ext.as_str() {
        "md" | "markdown" | "mdx" => extract_markdown_symbols(text),
        "py" | "pyw" => extract_python_symbols(text),
        "json" | "jsonc" => extract_json_symbols(text),
        "css" | "scss" | "less" => extract_css_symbols(text),
        "rs" => extract_rust_symbols(text),
        "ts" | "tsx" | "js" | "jsx" | "mts" | "cts" | "mjs" | "cjs" => extract_ts_symbols(text),
        "go" => extract_go_symbols(text),
        _ => extract_c_like_symbols(text),
    }
}

fn extract_markdown_symbols(text: &str) -> Vec<DocumentSymbol> {
    let mut syms: Vec<DocumentSymbol> = Vec::new();
    let mut stack: Vec<(usize, usize)> = Vec::new();
    let mut in_fence = false;
    let lines: Vec<&str> = text.lines().collect();
    for (idx, raw) in lines.iter().enumerate() {
        let trimmed = raw.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let hashes = trimmed.bytes().take_while(|b| *b == b'#').count();
        if (1..=6).contains(&hashes) && trimmed.as_bytes().get(hashes) == Some(&b' ') {
            let title = trimmed[hashes..].trim().trim_end_matches('#').trim();
            if title.is_empty() {
                continue;
            }
            while let Some((sym_idx, lvl)) = stack.last().cloned() {
                if lvl >= hashes {
                    stack.pop();
                    syms[sym_idx].end_line = idx;
                } else {
                    break;
                }
            }
            let detail = stack
                .last()
                .map(|(i, _)| syms[*i].name.clone())
                .unwrap_or_default();
            let sym_idx = syms.len();
            syms.push(DocumentSymbol {
                name: title.to_owned(),
                detail,
                kind: SymbolKind::Heading,
                line: idx + 1,
                col: raw.len() - trimmed.len() + 1,
                end_line: lines.len(),
            });
            stack.push((sym_idx, hashes));
        }
    }
    syms
}

fn extract_python_symbols(text: &str) -> Vec<DocumentSymbol> {
    let mut syms: Vec<DocumentSymbol> = Vec::new();
    let mut stack: Vec<(usize, String, usize)> = Vec::new();
    let lines: Vec<&str> = text.lines().collect();
    for (idx, raw) in lines.iter().enumerate() {
        let trimmed = raw.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = line_indent(raw);
        while let Some((sym_idx, _, scope_indent)) = stack.last().cloned() {
            if indent <= scope_indent {
                stack.pop();
                syms[sym_idx].end_line = idx;
            } else {
                break;
            }
        }
        let parsed = if let Some(rest) = trimmed
            .strip_prefix("async def ")
            .or_else(|| trimmed.strip_prefix("def "))
        {
            let kind = if stack.is_empty() {
                SymbolKind::Function
            } else {
                SymbolKind::Method
            };
            take_ident(rest).map(|name| (name, kind, true))
        } else if let Some(rest) = trimmed.strip_prefix("class ") {
            take_ident(rest).map(|name| (name, SymbolKind::Class, true))
        } else {
            None
        };
        if let Some((name, kind, opens)) = parsed {
            let detail = stack.last().map(|(_, n, _)| n.clone()).unwrap_or_default();
            let col = raw.find(name).map_or(1, |b| col_utf16(raw, b));
            let sym_idx = syms.len();
            syms.push(DocumentSymbol {
                name: name.to_owned(),
                detail,
                kind,
                line: idx + 1,
                col,
                end_line: lines.len(),
            });
            if opens {
                stack.push((sym_idx, name.to_owned(), indent));
            }
        }
    }
    syms
}

fn extract_json_symbols(text: &str) -> Vec<DocumentSymbol> {
    let mut syms = Vec::new();
    let mut depth = 0i32;
    let mut parent: Option<String> = None;
    for (idx, raw) in text.lines().enumerate() {
        let trimmed = raw.trim_start();
        if (depth == 1 || depth == 2) && trimmed.starts_with('"') {
            if let Some(end_q) = trimmed[1..].find('"') {
                let key = &trimmed[1..1 + end_q];
                let after = trimmed[2 + end_q..].trim_start();
                if let Some(rest) = after.strip_prefix(':') {
                    let detail = if depth == 2 {
                        parent.clone().unwrap_or_default()
                    } else {
                        String::new()
                    };
                    let col = raw.find(key).map_or(1, |b| col_utf16(raw, b));
                    let val = rest.trim_start();
                    if depth == 1 && val.starts_with('{') {
                        parent = Some(key.to_owned());
                    }
                    syms.push(DocumentSymbol {
                        name: key.to_owned(),
                        detail,
                        kind: SymbolKind::Property,
                        line: idx + 1,
                        col,
                        end_line: idx + 1,
                    });
                }
            }
        }
        depth += brace_delta(raw);
        if depth <= 1 && !trimmed.contains('{') {
            // Keep parent only while inside depth 2.
            if depth < 2 {
                parent = None;
            }
        }
    }
    syms
}

fn extract_css_symbols(text: &str) -> Vec<DocumentSymbol> {
    let mut syms = Vec::new();
    let mut depth = 0i32;
    for (idx, raw) in text.lines().enumerate() {
        let trimmed = raw.trim();
        if depth <= 1
            && !trimmed.is_empty()
            && !trimmed.starts_with("/*")
            && !trimmed.starts_with('*')
        {
            if let Some(sel) = trimmed.split('{').next().filter(|_| trimmed.contains('{')) {
                let name = sel.trim();
                if !name.is_empty() {
                    let col = raw.find(name).map_or(1, |b| col_utf16(raw, b));
                    syms.push(DocumentSymbol {
                        name: name.to_owned(),
                        detail: if name.starts_with('@') {
                            "at-rule".into()
                        } else {
                            String::new()
                        },
                        kind: SymbolKind::Property,
                        line: idx + 1,
                        col,
                        end_line: idx + 1,
                    });
                }
            }
        }
        depth = (depth + brace_delta(raw)).max(0);
    }
    syms
}

fn parse_rust_impl_target(rest: &str) -> Option<String> {
    let mut s = rest.trim_start();
    if let Some(after_gen) = s.strip_prefix('<') {
        let mut depth = 1usize;
        let mut end = 0;
        for (i, c) in after_gen.char_indices() {
            if c == '<' {
                depth += 1;
            } else if c == '>' {
                depth -= 1;
                if depth == 0 {
                    end = i + 1;
                    break;
                }
            }
        }
        s = after_gen[end..].trim_start();
    }
    let header = s.split('{').next().unwrap_or(s).trim();
    if let Some((_, target)) = header.split_once(" for ") {
        let t = target
            .trim()
            .split(['<', ' '])
            .next()
            .unwrap_or(target.trim());
        (!t.is_empty()).then(|| format!("impl {t}"))
    } else {
        let t = header.split(['<', ' ']).next().unwrap_or(header);
        (!t.is_empty()).then(|| format!("impl {t}"))
    }
}

fn extract_rust_symbols(text: &str) -> Vec<DocumentSymbol> {
    let mut syms: Vec<DocumentSymbol> = Vec::new();
    let mut scopes: Vec<(usize, String, i32)> = Vec::new();
    let mut depth = 0i32;
    let lines: Vec<&str> = text.lines().collect();
    for (idx, raw) in lines.iter().enumerate() {
        let s = strip_rust_vis(raw);
        let parsed: Option<(String, SymbolKind, bool)> = if let Some(rest) = s.strip_prefix("fn ") {
            take_ident(rest).map(|n| {
                let kind = if scopes
                    .iter()
                    .any(|(_, label, _)| label.starts_with("impl ") || label.starts_with("trait "))
                {
                    SymbolKind::Method
                } else {
                    SymbolKind::Function
                };
                (n.to_owned(), kind, true)
            })
        } else if let Some(rest) = s.strip_prefix("struct ") {
            take_ident(rest).map(|n| (n.to_owned(), SymbolKind::Struct, true))
        } else if let Some(rest) = s.strip_prefix("enum ") {
            take_ident(rest).map(|n| (n.to_owned(), SymbolKind::Enum, true))
        } else if let Some(rest) = s.strip_prefix("trait ") {
            take_ident(rest).map(|n| (n.to_owned(), SymbolKind::Trait, true))
        } else if let Some(rest) = s.strip_prefix("impl") {
            if rest.starts_with(char::is_whitespace) || rest.starts_with('<') {
                parse_rust_impl_target(rest).map(|n| (n, SymbolKind::Module, true))
            } else {
                None
            }
        } else if let Some(rest) = s.strip_prefix("mod ") {
            take_ident(rest).map(|n| (n.to_owned(), SymbolKind::Module, s.contains('{')))
        } else if let Some(rest) = s.strip_prefix("type ") {
            take_ident(rest).map(|n| (n.to_owned(), SymbolKind::Type, false))
        } else if let Some(rest) = s.strip_prefix("const ") {
            take_ident(rest).map(|n| (n.to_owned(), SymbolKind::Const, false))
        } else if let Some(rest) = s.strip_prefix("static ") {
            let rest = rest.strip_prefix("mut ").unwrap_or(rest);
            take_ident(rest).map(|n| (n.to_owned(), SymbolKind::Const, false))
        } else {
            None
        };
        let delta = brace_delta(raw);
        if let Some((name, kind, opens)) = parsed {
            let detail = scopes.last().map(|(_, n, _)| n.clone()).unwrap_or_default();
            let needle = name.strip_prefix("impl ").unwrap_or(&name);
            let col = raw.find(needle).map_or(1, |b| col_utf16(raw, b));
            let sym_idx = syms.len();
            syms.push(DocumentSymbol {
                name: name.clone(),
                detail,
                kind,
                line: idx + 1,
                col,
                end_line: idx + 1,
            });
            if opens && delta > 0 {
                scopes.push((sym_idx, name, depth));
            }
        }
        depth = (depth + delta).max(0);
        close_brace_scopes(&mut scopes, &mut syms, depth, idx + 1);
    }
    for (sym_idx, _, _) in scopes {
        syms[sym_idx].end_line = lines.len();
    }
    syms
}

fn extract_ts_symbols(text: &str) -> Vec<DocumentSymbol> {
    let mut syms: Vec<DocumentSymbol> = Vec::new();
    let mut scopes: Vec<(usize, String, i32)> = Vec::new();
    let mut depth = 0i32;
    let lines: Vec<&str> = text.lines().collect();
    for (idx, raw) in lines.iter().enumerate() {
        let s = strip_ts_mods(raw);
        let parsed: Option<(String, SymbolKind, bool)> = if let Some(rest) =
            s.strip_prefix("function ")
        {
            let rest = rest.strip_prefix('*').map_or(rest, str::trim_start);
            take_ident(rest).map(|n| (n.to_owned(), SymbolKind::Function, true))
        } else if let Some(rest) = s.strip_prefix("class ") {
            take_ident(rest).map(|n| (n.to_owned(), SymbolKind::Class, true))
        } else if let Some(rest) = s.strip_prefix("interface ") {
            take_ident(rest).map(|n| (n.to_owned(), SymbolKind::Interface, true))
        } else if let Some(rest) = s.strip_prefix("type ") {
            take_ident(rest).map(|n| (n.to_owned(), SymbolKind::Type, false))
        } else if let Some(rest) = s.strip_prefix("enum ") {
            take_ident(rest).map(|n| (n.to_owned(), SymbolKind::Enum, true))
        } else if let Some(rest) = s
            .strip_prefix("const ")
            .or_else(|| s.strip_prefix("let "))
            .or_else(|| s.strip_prefix("var "))
        {
            take_ident(rest).and_then(|n| {
                let is_fn = rest.contains("=>") || rest.contains("= function");
                let is_const = s.starts_with("const ");
                if depth == 0 || is_fn {
                    let kind = if is_fn {
                        SymbolKind::Function
                    } else if is_const {
                        SymbolKind::Const
                    } else {
                        SymbolKind::Variable
                    };
                    Some((n.to_owned(), kind, rest.contains('{')))
                } else {
                    None
                }
            })
        } else if !scopes.is_empty() && raw.contains('(') && raw.trim_end().ends_with('{') {
            take_ident(s)
                .filter(|n| {
                    !matches!(
                        *n,
                        "if" | "for" | "while" | "switch" | "catch" | "return" | "function" | "new"
                    )
                })
                .map(|n| (n.to_owned(), SymbolKind::Method, true))
        } else {
            None
        };
        let delta = brace_delta(raw);
        if let Some((name, kind, opens)) = parsed {
            let detail = scopes.last().map(|(_, n, _)| n.clone()).unwrap_or_default();
            let col = raw.find(&name).map_or(1, |b| col_utf16(raw, b));
            let sym_idx = syms.len();
            syms.push(DocumentSymbol {
                name: name.clone(),
                detail,
                kind,
                line: idx + 1,
                col,
                end_line: idx + 1,
            });
            if opens && delta > 0 {
                scopes.push((sym_idx, name, depth));
            }
        }
        depth = (depth + delta).max(0);
        close_brace_scopes(&mut scopes, &mut syms, depth, idx + 1);
    }
    for (sym_idx, _, _) in scopes {
        syms[sym_idx].end_line = lines.len();
    }
    syms
}

fn extract_go_symbols(text: &str) -> Vec<DocumentSymbol> {
    let mut syms = Vec::new();
    for (idx, raw) in text.lines().enumerate() {
        let s = raw.trim_start();
        if let Some(rest) = s.strip_prefix("func ") {
            let (kind, detail, after) = if let Some(recv) = rest.strip_prefix('(') {
                if let Some(close) = recv.find(')') {
                    let receiver = recv[..close].trim().to_owned();
                    (SymbolKind::Method, receiver, recv[close + 1..].trim_start())
                } else {
                    (SymbolKind::Function, String::new(), rest)
                }
            } else {
                (SymbolKind::Function, String::new(), rest)
            };
            if let Some(name) = take_ident(after) {
                let col = raw.find(name).map_or(1, |b| col_utf16(raw, b));
                syms.push(DocumentSymbol {
                    name: name.to_owned(),
                    detail,
                    kind,
                    line: idx + 1,
                    col,
                    end_line: idx + 1,
                });
            }
        } else if let Some(rest) = s.strip_prefix("type ") {
            if let Some(name) = take_ident(rest) {
                let kind = if rest.contains("interface") {
                    SymbolKind::Interface
                } else if rest.contains("struct") {
                    SymbolKind::Struct
                } else {
                    SymbolKind::Type
                };
                let col = raw.find(name).map_or(1, |b| col_utf16(raw, b));
                syms.push(DocumentSymbol {
                    name: name.to_owned(),
                    detail: String::new(),
                    kind,
                    line: idx + 1,
                    col,
                    end_line: idx + 1,
                });
            }
        }
    }
    syms
}

fn extract_c_like_symbols(text: &str) -> Vec<DocumentSymbol> {
    let mut syms = Vec::new();
    for (idx, raw) in text.lines().enumerate() {
        let s = raw.trim_start();
        for (prefix, kind) in [
            ("class ", SymbolKind::Class),
            ("struct ", SymbolKind::Struct),
            ("interface ", SymbolKind::Interface),
            ("enum ", SymbolKind::Enum),
            ("func ", SymbolKind::Function),
            ("function ", SymbolKind::Function),
            ("def ", SymbolKind::Function),
            ("fn ", SymbolKind::Function),
        ] {
            if let Some(rest) = s.strip_prefix(prefix) {
                if let Some(name) = take_ident(rest) {
                    let col = raw.find(name).map_or(1, |b| col_utf16(raw, b));
                    syms.push(DocumentSymbol {
                        name: name.to_owned(),
                        detail: String::new(),
                        kind,
                        line: idx + 1,
                        col,
                        end_line: idx + 1,
                    });
                    break;
                }
            }
        }
    }
    syms
}

pub fn extract_imports(path: &str, text: &str) -> Vec<String> {
    let ext = extension(path);
    let mut out = Vec::new();
    for raw in text.lines() {
        let s = raw.trim();
        match ext.as_str() {
            "rs" => {
                if let Some(rest) = s
                    .strip_prefix("mod ")
                    .or_else(|| s.strip_prefix("pub mod "))
                {
                    if let Some(name) = take_ident(rest) {
                        out.push(name.to_owned());
                    }
                } else if let Some(rest) = s
                    .strip_prefix("use ")
                    .or_else(|| s.strip_prefix("pub use "))
                    .or_else(|| s.strip_prefix("pub(super) use "))
                    .or_else(|| s.strip_prefix("pub(crate) use "))
                {
                    if let Some(seg) = rest
                        .strip_prefix("super::")
                        .or_else(|| rest.strip_prefix("crate::"))
                    {
                        if let Some(name) =
                            seg.split([':', ';', ' ', '{']).find(|it| !it.is_empty())
                        {
                            out.push(name.to_owned());
                        }
                    }
                }
            }
            "py" | "pyw" => {
                if let Some(rest) = s.strip_prefix("from .") {
                    if let Some(mod_name) = rest.split_whitespace().next() {
                        out.push(mod_name.trim_start_matches('.').to_owned());
                    }
                }
            }
            "c" | "cc" | "cpp" | "h" | "hpp" => {
                if let Some(rest) = s.strip_prefix("#include \"") {
                    if let Some((file, _)) = rest.split_once('"') {
                        out.push(file.to_owned());
                    }
                }
            }
            _ => {
                if let Some((_, rest)) = s.split_once(" from ") {
                    let q = rest.trim().trim_start_matches(['\'', '"']);
                    if let Some((target, _)) = q.split_once(['\'', '"']) {
                        if target.starts_with('.') {
                            out.push(target.to_owned());
                        }
                    }
                }
                if let Some((_, rest)) = s.split_once("require(") {
                    let q = rest.trim().trim_start_matches(['\'', '"']);
                    if let Some((target, _)) = q.split_once(['\'', '"']) {
                        if target.starts_with('.') {
                            out.push(target.to_owned());
                        }
                    }
                }
            }
        }
    }
    out
}

pub fn is_definition_line(ext: &str, line: &str, ident: &str) -> bool {
    let s = match ext {
        "rs" => strip_rust_vis(line),
        "ts" | "tsx" | "js" | "jsx" | "mts" | "cts" | "mjs" | "cjs" => strip_ts_mods(line),
        _ => line.trim_start(),
    };
    let kw_match = [
        "fn ",
        "struct ",
        "enum ",
        "trait ",
        "type ",
        "const ",
        "static ",
        "mod ",
        "function ",
        "function* ",
        "class ",
        "interface ",
        "def ",
        "async def ",
        "func ",
        "let ",
        "var ",
    ]
    .iter()
    .any(|kw| {
        s.strip_prefix(kw)
            .and_then(|rest| rest.strip_prefix("mut ").or(Some(rest)))
            .and_then(take_ident)
            == Some(ident)
    });
    if kw_match {
        return true;
    }
    if ext == "go" && s.starts_with("func (") {
        if let Some(close) = s.find(')') {
            if take_ident(&s[close + 1..]) == Some(ident) {
                return true;
            }
        }
    }
    // Class/object method definition in TS/JS/etc.
    if matches!(ext, "ts" | "tsx" | "js" | "jsx")
        && take_ident(s) == Some(ident)
        && s.contains('(')
        && (s.trim_end().ends_with('{') || s.contains("):"))
    {
        return true;
    }
    false
}

fn word_positions(line: &str, ident: &str) -> Vec<usize> {
    let mut out = Vec::new();
    if ident.is_empty() {
        return out;
    }
    for (at, _) in line.match_indices(ident) {
        let before = line[..at].chars().next_back();
        let after = line[at + ident.len()..].chars().next();
        if !before.is_some_and(is_ident_char) && !after.is_some_and(is_ident_char) {
            out.push(at);
        }
    }
    out
}

pub fn find_definitions_in_text(path: &str, text: &str, ident: &str) -> Vec<Location> {
    let ext = extension(path);
    let mut out = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        if !is_definition_line(&ext, line, ident) {
            continue;
        }
        let col = word_positions(line, ident)
            .first()
            .map_or(1, |&b| col_utf16(line, b));
        out.push(Location {
            path: path.to_owned(),
            line: idx + 1,
            col,
            preview: line.trim().to_owned(),
            score: 100,
        });
    }
    out
}

pub fn rank_workspace_matches(
    origin_path: &str,
    imports: &[String],
    ident: &str,
    mut matches: Vec<Location>,
    defs_only: bool,
) -> Vec<Location> {
    for loc in &mut matches {
        let ext = extension(&loc.path);
        let is_def = is_definition_line(&ext, &loc.preview, ident);
        let same_file = loc.path == origin_path;
        let stem = loc
            .path
            .rsplit('/')
            .next()
            .unwrap_or(&loc.path)
            .split('.')
            .next()
            .unwrap_or_default();
        let imported = imports.iter().any(|imp| {
            let clean = imp.trim_start_matches("./").trim_start_matches("../");
            loc.path.ends_with(clean) || clean == stem || clean.split('/').next_back() == Some(stem)
        });
        let mut s = 0u32;
        if is_def {
            s += 100;
        }
        if same_file {
            s += 40;
        }
        if imported {
            s += 25;
        }
        loc.score = s;
    }
    if defs_only && matches.iter().any(|l| l.score >= 100) {
        matches.retain(|l| l.score >= 100);
    }
    matches.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| a.path.cmp(&b.path))
            .then_with(|| a.line.cmp(&b.line))
    });
    matches
}

pub fn hover_for_symbol(path: &str, text: &str, ident: &str) -> Option<HoverInfo> {
    let ext = extension(path);
    let lines: Vec<&str> = text.lines().collect();
    let idx = lines
        .iter()
        .position(|line| is_definition_line(&ext, line, ident))?;
    let sig = lines[idx].trim().trim_end_matches('{').trim().to_owned();
    let mut doc_lines: Vec<String> = Vec::new();
    let mut cur = idx;
    let mut in_block = false;
    while cur > 0 {
        cur -= 1;
        let t = lines[cur].trim();
        if in_block {
            let cleaned = t
                .trim_start_matches("/*")
                .trim_start_matches('*')
                .trim_end_matches("*/")
                .trim();
            if !cleaned.is_empty() {
                doc_lines.push(cleaned.to_owned());
            }
            if t.starts_with("/*") {
                break;
            }
            continue;
        }
        if let Some(d) = t
            .strip_prefix("///")
            .or_else(|| t.strip_prefix("//!"))
            .or_else(|| t.strip_prefix('#'))
            .or_else(|| t.strip_prefix("--"))
        {
            doc_lines.push(d.trim().to_owned());
        } else if t.ends_with("*/") {
            in_block = true;
            let cleaned = t
                .trim_end_matches("*/")
                .trim_start_matches("/**")
                .trim_start_matches("/*")
                .trim();
            if !cleaned.is_empty() {
                doc_lines.push(cleaned.to_owned());
            }
            if t.starts_with("/*") {
                break;
            }
        } else if t.starts_with("#[") || t.starts_with('@') {
            continue;
        } else {
            break;
        }
    }
    doc_lines.reverse();
    let file_name = path.rsplit('/').next().unwrap_or(path);
    Some(HoverInfo {
        title: ident.to_owned(),
        signature: sig,
        doc: doc_lines.join("\n"),
        location: Some(format!("{file_name}:{}", idx + 1)),
    })
}

fn is_markup(ext: &str) -> bool {
    matches!(
        ext,
        "html" | "htm" | "xml" | "svg" | "jsx" | "tsx" | "vue" | "svelte"
    )
}

fn is_void_tag(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

#[derive(Debug)]
struct TagToken {
    name: String,
    range: Range<usize>, // UTF-16 range of the tag name only
    closing: bool,
    self_closing: bool,
}

fn scan_tags(text: &str) -> Vec<TagToken> {
    let bytes = text.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0;
    let mut u16_pos = 0;
    let advance_u16 = |from: usize, to: usize, pos: &mut usize| {
        *pos += text[from..to].encode_utf16().count();
    };
    while i < bytes.len() {
        let ch = text[i..].chars().next().unwrap();
        if ch != '<' {
            u16_pos += ch.len_utf16();
            i += ch.len_utf8();
            continue;
        }
        let lt_end = i + 1;
        let lt_u16_end = u16_pos + 1;
        // Skip comments <!-- ... -->
        if text[i..].starts_with("<!--") {
            if let Some(end) = text[i + 4..].find("-->") {
                let next = i + 4 + end + 3;
                advance_u16(i, next, &mut u16_pos);
                i = next;
                continue;
            }
            break;
        }
        // Skip <!DOCTYPE ...> or <?...?>
        if bytes.get(lt_end).is_some_and(|b| *b == b'!' || *b == b'?') {
            advance_u16(i, lt_end, &mut u16_pos);
            i = lt_end;
            continue;
        }
        let (closing, name_start) = if bytes.get(lt_end) == Some(&b'/') {
            (true, lt_end + 1)
        } else {
            (false, lt_end)
        };
        let mut name_end = name_start;
        while name_end < bytes.len() {
            let c = text[name_end..].chars().next().unwrap();
            if c.is_alphanumeric() || matches!(c, '_' | '-' | ':' | '.') {
                name_end += c.len_utf8();
            } else {
                break;
            }
        }
        if name_end == name_start
            || !text[name_start..]
                .chars()
                .next()
                .is_some_and(|c| c.is_alphabetic() || c == '_')
        {
            u16_pos = lt_u16_end;
            i = lt_end;
            continue;
        }
        // Find matching '>' outside quotes.
        let mut j = name_end;
        let mut quote: Option<char> = None;
        let mut found_gt = None;
        while j < bytes.len() {
            let c = text[j..].chars().next().unwrap();
            if let Some(q) = quote {
                if c == q {
                    quote = None;
                }
            } else if c == '"' || c == '\'' {
                quote = Some(c);
            } else if c == '>' {
                found_gt = Some(j);
                break;
            }
            j += c.len_utf8();
        }
        let Some(gt) = found_gt else {
            u16_pos = lt_u16_end;
            i = lt_end;
            continue;
        };
        let before_gt = text[name_end..gt].trim_end();
        let self_closing = !closing && before_gt.ends_with('/');
        let name = text[name_start..name_end].to_owned();
        let start_u16 = lt_u16_end + usize::from(closing);
        let name_u16_len = name.encode_utf16().count();
        tokens.push(TagToken {
            name,
            range: start_u16..start_u16 + name_u16_len,
            closing,
            self_closing,
        });
        advance_u16(i, gt + 1, &mut u16_pos);
        i = gt + 1;
    }
    tokens
}

pub fn matching_tag_ranges(
    path: &str,
    text: &str,
    caret_utf16: usize,
) -> Option<(Range<usize>, Range<usize>)> {
    if !is_markup(&extension(path)) {
        return None;
    }
    let tokens = scan_tags(text);
    let mut stack: Vec<usize> = Vec::new();
    let mut pairs: Vec<(Range<usize>, Range<usize>)> = Vec::new();
    for (idx, tok) in tokens.iter().enumerate() {
        if tok.self_closing || is_void_tag(&tok.name) {
            continue;
        }
        if !tok.closing {
            stack.push(idx);
        } else if let Some(pos) = stack.iter().rposition(|&i| tokens[i].name == tok.name) {
            let open_idx = stack.remove(pos);
            pairs.push((tokens[open_idx].range.clone(), tok.range.clone()));
        }
    }
    for (open, close) in pairs {
        if (open.start..=open.end).contains(&caret_utf16)
            || (close.start..=close.end).contains(&caret_utf16)
        {
            return Some((open, close));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_rust_ts_python_markdown_and_json_symbols() {
        let rs = "pub mod app {\n    pub struct S {}\n    impl S {\n        pub fn run(&self) {}\n    }\n}\n";
        let syms = extract_document_symbols("src/lib.rs", rs);
        let names: Vec<_> = syms
            .iter()
            .map(|s| (s.name.as_str(), s.kind, s.detail.as_str()))
            .collect();
        assert_eq!(
            names,
            vec![
                ("app", SymbolKind::Module, ""),
                ("S", SymbolKind::Struct, "app"),
                ("impl S", SymbolKind::Module, "app"),
                ("run", SymbolKind::Method, "impl S"),
            ]
        );

        let ts = "export class Box {\n  draw() {\n  }\n}\nexport const go = () => {}\n";
        let ts_syms = extract_document_symbols("a.ts", ts);
        assert!(ts_syms
            .iter()
            .any(|s| s.name == "Box" && s.kind == SymbolKind::Class));
        assert!(ts_syms
            .iter()
            .any(|s| s.name == "draw" && s.kind == SymbolKind::Method));
        assert!(ts_syms
            .iter()
            .any(|s| s.name == "go" && s.kind == SymbolKind::Function));

        let py = "class A:\n    def f(self):\n        pass\ndef top():\n    pass\n";
        let py_syms = extract_document_symbols("a.py", py);
        assert_eq!(py_syms[0].name, "A");
        assert_eq!(
            (py_syms[1].name.as_str(), py_syms[1].detail.as_str()),
            ("f", "A")
        );
        assert_eq!(py_syms[2].name, "top");

        let md = "# Top\n```md\n# Skip\n```\n## Sub\n";
        let md_syms = extract_document_symbols("README.md", md);
        assert_eq!(md_syms.len(), 2);
        assert_eq!(
            (md_syms[1].name.as_str(), md_syms[1].detail.as_str()),
            ("Sub", "Top")
        );

        let js = "{\n  \"name\": \"demo\",\n  \"scripts\": {\n    \"dev\": \"vite\"\n  }\n}\n";
        let js_syms = extract_document_symbols("package.json", js);
        assert!(js_syms
            .iter()
            .any(|s| s.name == "dev" && s.detail == "scripts"));
    }

    #[test]
    fn ranks_definitions_and_extracts_hover_docs() {
        let code =
            "/// Adds two numbers.\n/// Fast path.\npub fn add(a: i32, b: i32) -> i32 { a + b }\n";
        let info = hover_for_symbol("math.rs", code, "add").unwrap();
        assert_eq!(info.title, "add");
        assert_eq!(info.doc, "Adds two numbers.\nFast path.");
        assert!(info.signature.starts_with("pub fn add"));

        let ranked = rank_workspace_matches(
            "src/main.rs",
            &["./math".into()],
            "add",
            vec![
                Location {
                    path: "src/other.rs".into(),
                    line: 3,
                    col: 1,
                    preview: "add(1, 2)".into(),
                    score: 0,
                },
                Location {
                    path: "src/math.rs".into(),
                    line: 1,
                    col: 8,
                    preview: "pub fn add() {}".into(),
                    score: 0,
                },
            ],
            true,
        );
        assert_eq!(ranked.len(), 1);
        assert_eq!(ranked[0].path, "src/math.rs");
    }

    #[test]
    fn pairs_nested_html_and_jsx_tags_with_utf16() {
        let html = "<div><span>你好</span><img src=\"x\"></div>";
        // Caret on outer "div" (UTF-16 index 2)
        let (open, close) = matching_tag_ranges("app.tsx", html, 2).unwrap();
        let units: Vec<u16> = html.encode_utf16().collect();
        assert_eq!(String::from_utf16_lossy(&units[open]), "div");
        assert_eq!(String::from_utf16_lossy(&units[close]), "div");
        assert_eq!(matching_tag_ranges("app.tsx", html, 22), None); // void img tag
        assert_eq!(matching_tag_ranges("app.rs", html, 2), None);
    }
}
