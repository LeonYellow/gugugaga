//! Pure-Rust editor autocomplete (keywords, in-file symbols, CSS/HTML, JSON schema) and JSON validation.

use std::collections::{BTreeSet, HashSet};
use std::ops::Range;
use std::sync::OnceLock;

use gugugaga_kit::editor::{Problem, Severity};
use serde_json::Value;

use super::symbols::{extract_document_symbols, is_ident_char, SymbolKind};

const MAX_ITEMS: usize = 40;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompletionItem {
    pub label: String,
    pub detail: String,
    pub insert: String,
    pub kind: SymbolKind,
}

fn extension(path: &str) -> String {
    path.rsplit_once('.')
        .map_or("", |it| it.1)
        .to_ascii_lowercase()
}

fn file_name(path: &str) -> String {
    path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase()
}

fn keywords(ext: &str) -> &'static [&'static str] {
    match ext {
        "rs" => &[
            "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum",
            "extern", "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod",
            "move", "mut", "pub", "ref", "return", "self", "Self", "static", "struct", "super",
            "trait", "true", "type", "unsafe", "use", "where", "while", "Option", "Result", "Some",
            "None", "Ok", "Err", "String", "Vec", "println!", "format!",
        ],
        "ts" | "tsx" | "js" | "jsx" | "mts" | "cts" | "mjs" | "cjs" => &[
            "async",
            "await",
            "break",
            "case",
            "catch",
            "class",
            "const",
            "continue",
            "default",
            "delete",
            "else",
            "enum",
            "export",
            "extends",
            "false",
            "finally",
            "for",
            "from",
            "function",
            "if",
            "implements",
            "import",
            "in",
            "instanceof",
            "interface",
            "let",
            "new",
            "null",
            "of",
            "private",
            "protected",
            "public",
            "readonly",
            "return",
            "static",
            "super",
            "switch",
            "this",
            "throw",
            "true",
            "try",
            "type",
            "typeof",
            "undefined",
            "var",
            "void",
            "while",
            "yield",
            "Promise",
            "Array",
            "Record",
            "console",
        ],
        "py" | "pyw" => &[
            "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del",
            "elif", "else", "except", "False", "finally", "for", "from", "global", "if", "import",
            "in", "is", "lambda", "None", "nonlocal", "not", "or", "pass", "raise", "return",
            "self", "True", "try", "while", "with", "yield", "dict", "list", "str", "int", "float",
            "bool", "print",
        ],
        "go" => &[
            "break",
            "case",
            "chan",
            "const",
            "continue",
            "default",
            "defer",
            "else",
            "func",
            "for",
            "go",
            "if",
            "import",
            "interface",
            "map",
            "package",
            "range",
            "return",
            "select",
            "struct",
            "switch",
            "type",
            "var",
            "error",
            "string",
            "int",
            "bool",
            "nil",
            "true",
            "false",
            "make",
            "append",
            "len",
        ],
        "c" | "cc" | "cpp" | "h" | "hpp" | "java" | "swift" | "cs" => &[
            "auto",
            "bool",
            "break",
            "case",
            "class",
            "const",
            "continue",
            "default",
            "do",
            "double",
            "else",
            "enum",
            "false",
            "float",
            "for",
            "func",
            "if",
            "import",
            "int",
            "interface",
            "let",
            "long",
            "namespace",
            "new",
            "null",
            "private",
            "public",
            "return",
            "static",
            "struct",
            "switch",
            "this",
            "true",
            "typedef",
            "var",
            "void",
            "while",
        ],
        "sql" => &[
            "SELECT", "FROM", "WHERE", "INSERT", "INTO", "VALUES", "UPDATE", "SET", "DELETE",
            "CREATE", "TABLE", "INDEX", "DROP", "ALTER", "JOIN", "LEFT", "INNER", "ON", "GROUP",
            "BY", "ORDER", "LIMIT", "OFFSET", "AND", "OR", "NOT", "NULL", "AS", "DISTINCT",
        ],
        "sh" | "bash" | "zsh" => &[
            "if", "then", "else", "elif", "fi", "for", "in", "do", "done", "while", "case", "esac",
            "function", "return", "export", "local", "echo", "printf", "exit", "set", "cd",
        ],
        _ => &[],
    }
}

const CSS_PROPS: &[&str] = &[
    "align-items",
    "background",
    "background-color",
    "border",
    "border-radius",
    "bottom",
    "box-shadow",
    "color",
    "cursor",
    "display",
    "flex",
    "flex-direction",
    "flex-wrap",
    "font-family",
    "font-size",
    "font-weight",
    "gap",
    "grid-template-columns",
    "height",
    "justify-content",
    "left",
    "line-height",
    "margin",
    "margin-top",
    "margin-bottom",
    "max-width",
    "min-height",
    "opacity",
    "overflow",
    "padding",
    "position",
    "right",
    "text-align",
    "top",
    "transition",
    "width",
    "z-index",
];

const CSS_VALUES: &[&str] = &[
    "auto",
    "block",
    "center",
    "column",
    "flex",
    "flex-end",
    "flex-start",
    "grid",
    "hidden",
    "inherit",
    "inline",
    "inline-flex",
    "none",
    "nowrap",
    "pointer",
    "relative",
    "absolute",
    "fixed",
    "row",
    "solid",
    "space-between",
    "transparent",
    "wrap",
];

const HTML_TAGS: &[&str] = &[
    "a", "article", "aside", "button", "canvas", "code", "details", "dialog", "div", "footer",
    "form", "h1", "h2", "h3", "header", "img", "input", "label", "li", "main", "nav", "ol",
    "option", "p", "pre", "section", "select", "span", "strong", "summary", "svg", "table",
    "tbody", "td", "textarea", "th", "thead", "tr", "ul", "video", "audio",
];

const HTML_ATTRS: &[&str] = &[
    "class",
    "className",
    "id",
    "style",
    "src",
    "href",
    "alt",
    "title",
    "type",
    "value",
    "name",
    "placeholder",
    "disabled",
    "checked",
    "aria-label",
    "role",
    "onClick",
    "onChange",
    "target",
    "rel",
    "width",
    "height",
];

const PACKAGE_JSON_KEYS: &[(&str, &str)] = &[
    ("name", "string"),
    ("version", "string"),
    ("private", "boolean"),
    ("description", "string"),
    ("main", "string"),
    ("module", "string"),
    ("types", "string"),
    ("type", "\"module\" | \"commonjs\""),
    ("scripts", "object"),
    ("dependencies", "object"),
    ("devDependencies", "object"),
    ("peerDependencies", "object"),
    ("engines", "object"),
    ("license", "string"),
    ("repository", "string | object"),
    ("exports", "string | object"),
];

const TSCONFIG_KEYS: &[(&str, &str)] = &[
    ("compilerOptions", "object"),
    ("include", "string[]"),
    ("exclude", "string[]"),
    ("extends", "string"),
    ("files", "string[]"),
    ("references", "object[]"),
];

const TSCONFIG_COMPILER_KEYS: &[(&str, &str)] = &[
    ("target", "string"),
    ("module", "string"),
    ("moduleResolution", "string"),
    ("lib", "string[]"),
    ("jsx", "string"),
    ("strict", "boolean"),
    ("noEmit", "boolean"),
    ("skipLibCheck", "boolean"),
    ("esModuleInterop", "boolean"),
    ("allowJs", "boolean"),
    ("outDir", "string"),
    ("rootDir", "string"),
    ("baseUrl", "string"),
    ("paths", "object"),
    ("types", "string[]"),
    ("resolveJsonModule", "boolean"),
    ("isolatedModules", "boolean"),
    ("declaration", "boolean"),
    ("sourceMap", "boolean"),
];

const PLUGIN_KEYS: &[(&str, &str)] = &[
    ("id", "string"),
    ("name", "string"),
    ("version", "string"),
    ("description", "string"),
    ("author", "string"),
    ("contributes", "object"),
    ("main", "string"),
    ("icon", "string"),
];

fn settings_defaults() -> &'static Value {
    static DEFAULTS: OnceLock<Value> = OnceLock::new();
    DEFAULTS.get_or_init(|| {
        serde_json::from_str(include_str!("../../backend/defaults/settings.json"))
            .unwrap_or(Value::Object(Default::default()))
    })
}

fn utf16_to_byte(text: &str, u16_pos: usize) -> usize {
    let mut cur = 0;
    for (byte, ch) in text.char_indices() {
        if cur >= u16_pos {
            return byte;
        }
        cur += ch.len_utf16();
    }
    text.len()
}

fn byte_to_utf16(text: &str, byte_pos: usize) -> usize {
    text[..byte_pos.min(text.len())].encode_utf16().count()
}

pub fn completions_for(
    path: &str,
    text: &str,
    caret_utf16: usize,
) -> (Range<usize>, Vec<CompletionItem>) {
    let ext = extension(path);
    let fname = file_name(path);
    let byte = utf16_to_byte(text, caret_utf16);
    let before = &text[..byte];
    let is_css = matches!(ext.as_str(), "css" | "scss" | "less");
    let is_markup = matches!(
        ext.as_str(),
        "html" | "htm" | "jsx" | "tsx" | "xml" | "svg" | "vue" | "svelte"
    );
    let is_json = matches!(ext.as_str(), "json" | "jsonc");

    let start_byte = before
        .char_indices()
        .rev()
        .take_while(|(_, c)| is_ident_char(*c) || (is_css && *c == '-') || (is_markup && *c == '-'))
        .last()
        .map_or(byte, |(i, _)| i);
    let prefix = &text[start_byte..byte];
    let prefix_lower = prefix.to_ascii_lowercase();
    let range = byte_to_utf16(text, start_byte)..caret_utf16;
    let mut seen: HashSet<String> = HashSet::new();
    let mut items: Vec<(u8, CompletionItem)> = Vec::new();
    let mut push = |rank: u8, label: &str, detail: &str, insert: &str, kind: SymbolKind| {
        if !prefix_lower.is_empty() && !label.to_ascii_lowercase().starts_with(&prefix_lower) {
            return;
        }
        if label == prefix && !prefix.is_empty() {
            return;
        }
        if seen.insert(label.to_owned()) {
            items.push((
                rank,
                CompletionItem {
                    label: label.to_owned(),
                    detail: detail.to_owned(),
                    insert: insert.to_owned(),
                    kind,
                },
            ));
        }
    };

    // JSON schema keys/values
    if is_json {
        let line_start = before.rfind('\n').map_or(0, |i| i + 1);
        let in_value = before[line_start..].contains(':');
        if in_value {
            for v in ["true", "false", "null"] {
                push(1, v, "json", v, SymbolKind::Const);
            }
            if fname == "package.json" && before[line_start..].contains("\"type\"") {
                push(0, "module", "package type", "module", SymbolKind::Const);
                push(0, "commonjs", "package type", "commonjs", SymbolKind::Const);
            }
        } else {
            let schema_keys: Vec<(String, String)> = match fname.as_str() {
                "package.json" => PACKAGE_JSON_KEYS
                    .iter()
                    .map(|(k, d)| ((*k).into(), (*d).into()))
                    .collect(),
                "tsconfig.json" => {
                    let in_compiler = before.contains("\"compilerOptions\"");
                    let src = if in_compiler {
                        TSCONFIG_COMPILER_KEYS
                    } else {
                        TSCONFIG_KEYS
                    };
                    src.iter()
                        .map(|(k, d)| ((*k).into(), (*d).into()))
                        .collect()
                }
                "settings.json" => settings_defaults()
                    .as_object()
                    .into_iter()
                    .flat_map(|m| m.iter())
                    .map(|(k, v)| (k.clone(), json_type(v).into()))
                    .collect(),
                "manifest.json" | "plugin.json" => PLUGIN_KEYS
                    .iter()
                    .map(|(k, d)| ((*k).into(), (*d).into()))
                    .collect(),
                _ => Vec::new(),
            };
            let quoted = before[..start_byte].ends_with('"');
            for (k, d) in schema_keys {
                let insert = if quoted {
                    k.clone()
                } else {
                    format!("\"{k}\"")
                };
                push(0, &k, &d, &insert, SymbolKind::Property);
            }
        }
    }

    // HTML / JSX tag and attribute completions
    if is_markup {
        let after_lt = before[..start_byte].ends_with('<') || before[..start_byte].ends_with("</");
        let last_lt = before.rfind('<');
        let last_gt = before.rfind('>');
        let in_tag = last_lt.is_some_and(|lt| last_gt.is_none_or(|gt| gt < lt));
        if after_lt {
            for tag in HTML_TAGS {
                push(0, tag, "tag", tag, SymbolKind::Tag);
            }
        } else if in_tag {
            for attr in HTML_ATTRS {
                push(1, attr, "attr", attr, SymbolKind::Property);
            }
        }
    }

    // CSS property & value completions
    if is_css {
        let line_start = before.rfind('\n').map_or(0, |i| i + 1);
        let in_val = before[line_start..].contains(':');
        if in_val {
            for v in CSS_VALUES {
                push(0, v, "css value", v, SymbolKind::Const);
            }
        } else {
            for p in CSS_PROPS {
                push(0, p, "css prop", p, SymbolKind::Property);
            }
        }
    }

    // Document symbols
    for sym in extract_document_symbols(path, text) {
        let label = sym.name.strip_prefix("impl ").unwrap_or(&sym.name);
        if !label.contains(' ') {
            push(1, label, sym.kind.label(), label, sym.kind);
        }
    }

    // Language keywords
    for kw in keywords(&ext) {
        push(2, kw, "keyword", kw, SymbolKind::Type);
    }

    // In-file identifiers (excluding lone match of current prefix)
    let mut words: BTreeSet<&str> = BTreeSet::new();
    let mut i = 0;
    let bytes = text.as_bytes();
    while i < bytes.len() {
        let ch = text[i..].chars().next().unwrap();
        if ch.is_alphabetic() || ch == '_' || ch == '$' {
            let ws = i;
            i += ch.len_utf8();
            while i < bytes.len() {
                let c = text[i..].chars().next().unwrap();
                if is_ident_char(c) {
                    i += c.len_utf8();
                } else {
                    break;
                }
            }
            if ws == start_byte && i == byte {
                continue;
            }
            let w = &text[ws..i];
            if w.len() >= 2 {
                words.insert(w);
            }
        } else {
            i += ch.len_utf8();
        }
    }
    for w in words {
        push(3, w, "word", w, SymbolKind::Variable);
    }

    items.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.label.cmp(&b.1.label)));
    items.truncate(MAX_ITEMS);
    (range, items.into_iter().map(|(_, it)| it).collect())
}

fn json_type(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// Strips `//` and `/* */` comments while replacing them with spaces/newlines so line/column indices match.
fn strip_json_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    let mut in_str = false;
    let mut prev = '\0';
    while i < chars.len() {
        let ch = chars[i];
        if in_str {
            out.push(ch);
            if ch == '"' && prev != '\\' {
                in_str = false;
            }
            prev = if prev == '\\' && ch == '\\' { '\0' } else { ch };
            i += 1;
            continue;
        }
        if ch == '"' {
            in_str = true;
            out.push(ch);
            prev = ch;
            i += 1;
            continue;
        }
        if ch == '/' && chars.get(i + 1) == Some(&'/') {
            out.push(' ');
            out.push(' ');
            i += 2;
            while i < chars.len() && chars[i] != '\n' {
                out.push(' ');
                i += 1;
            }
            continue;
        }
        if ch == '/' && chars.get(i + 1) == Some(&'*') {
            out.push(' ');
            out.push(' ');
            i += 2;
            while i < chars.len() {
                let c = chars[i];
                if c == '*' && chars.get(i + 1) == Some(&'/') {
                    out.push(' ');
                    out.push(' ');
                    i += 2;
                    break;
                }
                out.push(if c == '\n' { '\n' } else { ' ' });
                i += 1;
            }
            continue;
        }
        out.push(ch);
        prev = ch;
        i += 1;
    }
    out
}

fn line_col_range(text: &str, line_1: usize, col_1: usize, width: usize) -> Range<usize> {
    let mut line_start = 0usize;
    for (idx, part) in text.split('\n').enumerate() {
        let cur_line = idx + 1;
        if cur_line == line_1 {
            let line_u16 = part.encode_utf16().count();
            let start_off = col_1.saturating_sub(1).min(line_u16);
            let start = line_start + start_off;
            let end = (start + width).min(line_start + line_u16.max(start_off + 1));
            return start..end.max(start + 1);
        }
        line_start += part.encode_utf16().count() + 1;
    }
    let len = text.encode_utf16().count();
    let at = len.saturating_sub(1);
    at..len
}

fn key_range(text: &str, key: &str) -> Range<usize> {
    let needle = format!("\"{key}\"");
    if let Some(byte) = text.find(&needle) {
        let start = byte_to_utf16(text, byte);
        return start..start + needle.encode_utf16().count();
    }
    0..1.min(text.encode_utf16().count())
}

pub fn validate_json(path: &str, text: &str) -> Vec<Problem> {
    let ext = extension(path);
    if !matches!(ext.as_str(), "json" | "jsonc") {
        return Vec::new();
    }
    let fname = file_name(path);
    let allow_comments = ext == "jsonc" || fname == "tsconfig.json";
    let clean = if allow_comments {
        strip_json_comments(text)
    } else {
        text.to_owned()
    };
    if clean.trim().is_empty() {
        return Vec::new();
    }
    let parsed: Value = match serde_json::from_str(&clean) {
        Ok(v) => v,
        Err(err) => {
            return vec![Problem {
                place: line_col_range(text, err.line(), err.column(), 1),
                severity: Severity::Error,
                message: err.to_string(),
            }];
        }
    };
    let Some(obj) = parsed.as_object() else {
        return Vec::new();
    };
    let mut problems = Vec::new();
    let warn = |problems: &mut Vec<Problem>, key: &str, msg: String| {
        problems.push(Problem {
            place: key_range(text, key),
            severity: Severity::Warning,
            message: msg,
        });
    };
    match fname.as_str() {
        "package.json" => {
            for (k, v) in obj {
                let bad = match k.as_str() {
                    "name" | "version" | "description" | "main" | "license" => !v.is_string(),
                    "private" => !v.is_boolean(),
                    "scripts" | "dependencies" | "devDependencies" | "peerDependencies" => {
                        !v.is_object()
                    }
                    "type" => v.as_str().is_none_or(|s| s != "module" && s != "commonjs"),
                    _ => false,
                };
                if bad {
                    warn(
                        &mut problems,
                        k,
                        format!("Unexpected value type for package.json field \"{k}\""),
                    );
                }
            }
        }
        "tsconfig.json" => {
            for (k, v) in obj {
                if !TSCONFIG_KEYS.iter().any(|(known, _)| known == k) {
                    warn(&mut problems, k, format!("Unknown tsconfig key \"{k}\""));
                } else if k == "compilerOptions" {
                    if let Some(opts) = v.as_object() {
                        for (ok, ov) in opts {
                            if let Some((_, expected)) =
                                TSCONFIG_COMPILER_KEYS.iter().find(|(known, _)| known == ok)
                            {
                                let matches_type = match *expected {
                                    "boolean" => ov.is_boolean(),
                                    "string" => ov.is_string(),
                                    "string[]" => ov
                                        .as_array()
                                        .is_some_and(|a| a.iter().all(Value::is_string)),
                                    "object" => ov.is_object(),
                                    _ => true,
                                };
                                if !matches_type {
                                    warn(
                                        &mut problems,
                                        ok,
                                        format!("compilerOptions.{ok} expects {expected}"),
                                    );
                                }
                            } else {
                                warn(
                                    &mut problems,
                                    ok,
                                    format!("Unknown compilerOptions key \"{ok}\""),
                                );
                            }
                        }
                    } else {
                        warn(
                            &mut problems,
                            k,
                            "compilerOptions must be an object".to_owned(),
                        );
                    }
                }
            }
        }
        "settings.json" => {
            if let Some(defaults) = settings_defaults().as_object() {
                for (k, v) in obj {
                    match defaults.get(k) {
                        None => warn(&mut problems, k, format!("Unknown setting \"{k}\"")),
                        Some(def)
                            if !def.is_null() && !v.is_null() && json_type(def) != json_type(v) =>
                        {
                            warn(
                                &mut problems,
                                k,
                                format!(
                                    "Setting \"{k}\" expects {}, got {}",
                                    json_type(def),
                                    json_type(v)
                                ),
                            );
                        }
                        _ => {}
                    }
                }
            }
        }
        _ => {}
    }
    problems
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completes_keywords_css_html_and_package_json() {
        let rs = "fn hello_world() {}\nlet x = hel";
        let (range, items) = completions_for("a.rs", rs, rs.encode_utf16().count());
        assert_eq!(range, rs.len() - 3..rs.len());
        assert!(items.iter().any(|i| i.label == "hello_world"));

        let css = ".a { disp";
        let (_, css_items) = completions_for("a.css", css, css.len());
        assert!(css_items.iter().any(|i| i.label == "display"));

        let html = "<bu";
        let (_, html_items) = completions_for("a.html", html, html.len());
        assert!(html_items.iter().any(|i| i.label == "button"));

        let pkg = "{\n  \"dep";
        let (_, pkg_items) = completions_for("package.json", pkg, pkg.len());
        assert!(pkg_items.iter().any(|i| i.label == "dependencies"));
    }

    #[test]
    fn validates_json_syntax_and_schemas() {
        let bad = "{\n  \"a\": \n}";
        let probs = validate_json("foo.json", bad);
        assert_eq!(probs.len(), 1);
        assert_eq!(probs[0].severity, Severity::Error);

        let tsconfig = "{\n  // comment ok\n  \"compilerOptions\": { \"strict\": \"yes\", \"bogus\": true }\n}";
        let tprobs = validate_json("tsconfig.json", tsconfig);
        assert_eq!(tprobs.len(), 2);
        assert!(tprobs.iter().all(|p| p.severity == Severity::Warning));

        let pkg = "{ \"private\": \"nope\", \"type\": \"weird\" }";
        let pprobs = validate_json("package.json", pkg);
        assert_eq!(pprobs.len(), 2);
    }
}
