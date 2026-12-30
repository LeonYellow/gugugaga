//! LSP JSON-RPC 2.0 `Content-Length` framing, `file://` URI helpers, server discovery table,
//! and response normalizers.

use serde_json::{json, Value};
use std::io::{BufRead, Write};
use std::path::Path;

const MAX_MESSAGE_BYTES: usize = 32 << 20;

/// Describes a language server binary candidate for a set of file extensions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ServerSpec {
    pub id: &'static str,
    pub language_id: &'static str,
    pub candidates: &'static [(&'static str, &'static [&'static str])],
}

const SPECS: &[ServerSpec] = &[
    ServerSpec {
        id: "rust",
        language_id: "rust",
        candidates: &[("rust-analyzer", &[])],
    },
    ServerSpec {
        id: "typescript",
        language_id: "typescript",
        candidates: &[
            ("typescript-language-server", &["--stdio"]),
            ("vtsls", &["--stdio"]),
        ],
    },
    ServerSpec {
        id: "python",
        language_id: "python",
        candidates: &[
            ("basedpyright-langserver", &["--stdio"]),
            ("pyright-langserver", &["--stdio"]),
            ("pylsp", &[]),
        ],
    },
    ServerSpec {
        id: "go",
        language_id: "go",
        candidates: &[("gopls", &[])],
    },
    ServerSpec {
        id: "clangd",
        language_id: "cpp",
        candidates: &[("clangd", &[])],
    },
    ServerSpec {
        id: "swift",
        language_id: "swift",
        candidates: &[("sourcekit-lsp", &[])],
    },
];

/// Resolves the matching LSP server spec and exact LSP `languageId` for a file path.
pub fn spec_for_path(path: &str) -> Option<(ServerSpec, &'static str)> {
    let ext = Path::new(path)
        .extension()
        .and_then(|s| s.to_str())?
        .to_ascii_lowercase();
    let (id, lang_id) = match ext.as_str() {
        "rs" => ("rust", "rust"),
        "ts" | "mts" | "cts" => ("typescript", "typescript"),
        "tsx" => ("typescript", "typescriptreact"),
        "js" | "mjs" | "cjs" => ("typescript", "javascript"),
        "jsx" => ("typescript", "javascriptreact"),
        "py" | "pyw" => ("python", "python"),
        "go" => ("go", "go"),
        "c" | "h" => ("clangd", "c"),
        "cpp" | "cc" | "cxx" | "hpp" | "hxx" => ("clangd", "cpp"),
        "m" => ("clangd", "objective-c"),
        "mm" => ("clangd", "objective-cpp"),
        "swift" => ("swift", "swift"),
        _ => return None,
    };
    let spec = *SPECS.iter().find(|s| s.id == id)?;
    Some((spec, lang_id))
}

/// Encodes an absolute POSIX or Windows path as an RFC 8089 `file://` URI.
pub fn path_to_uri(path: &str) -> String {
    let normalized = if path.contains('\\') {
        path.replace('\\', "/")
    } else {
        path.to_owned()
    };
    let is_win_drive = normalized.len() >= 2
        && normalized.as_bytes()[0].is_ascii_alphabetic()
        && normalized.as_bytes()[1] == b':';
    let mut out = String::from(if is_win_drive { "file:///" } else { "file://" });
    for (idx, byte) in normalized.as_bytes().iter().enumerate() {
        match *byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                out.push(char::from(*byte));
            }
            b':' if is_win_drive && idx == 1 => {
                out.push(':');
            }
            other => {
                out.push_str(&format!("%{other:02X}"));
            }
        }
    }
    out
}

/// Decodes a `file://` URI back into a POSIX or Windows path.
pub fn uri_to_path(uri: &str) -> Option<String> {
    let raw = uri.strip_prefix("file://")?;
    let raw = raw.strip_prefix("localhost").unwrap_or(raw);
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    let decoded = String::from_utf8(out).ok()?;
    let b = decoded.as_bytes();
    if b.len() >= 4 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b':' && b[3] == b'/' {
        return Some(decoded[1..].to_owned());
    }
    Some(decoded)
}

/// Writes one LSP JSON-RPC message with `Content-Length` framing.
pub fn write_message(writer: &mut impl Write, message: &Value) -> std::io::Result<()> {
    let body = message.to_string();
    write!(writer, "Content-Length: {}\r\n\r\n{}", body.len(), body)?;
    writer.flush()
}

/// Reads one LSP JSON-RPC message from a buffered stream. Returns `Ok(None)` on clean EOF.
pub fn read_message(reader: &mut impl BufRead) -> std::io::Result<Option<Value>> {
    let mut content_length: Option<usize> = None;
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            return Ok(None);
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            if content_length.is_some() {
                break;
            }
            continue;
        }
        if let Some((name, val)) = trimmed.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                content_length = val.trim().parse::<usize>().ok();
            }
        }
    }
    let Some(len) = content_length else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "missing Content-Length header",
        ));
    };
    if len > MAX_MESSAGE_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "LSP message exceeds size limit",
        ));
    }
    let mut body = vec![0_u8; len];
    reader.read_exact(&mut body)?;
    let value = serde_json::from_slice::<Value>(&body)
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
    Ok(Some(value))
}

/// Normalizes LSP `Location | Location[] | LocationLink[]` into `{ path, line (1-based), col (1-based) }`.
pub fn normalize_locations(result: &Value) -> Vec<Value> {
    let mut raw = Vec::new();
    match result {
        Value::Array(items) => raw.extend(items.iter()),
        Value::Object(_) => raw.push(result),
        _ => return Vec::new(),
    }
    let mut out = Vec::new();
    for item in raw {
        let (uri, range) = if let Some(target_uri) = item["targetUri"].as_str() {
            let r = if item["targetSelectionRange"].is_object() {
                &item["targetSelectionRange"]
            } else {
                &item["targetRange"]
            };
            (target_uri, r)
        } else if let Some(uri) = item["uri"].as_str() {
            (uri, &item["range"])
        } else {
            continue;
        };
        let Some(path) = uri_to_path(uri) else {
            continue;
        };
        let line = range["start"]["line"].as_u64().unwrap_or(0) + 1;
        let col = range["start"]["character"].as_u64().unwrap_or(0) + 1;
        out.push(json!({
            "path": path,
            "line": line,
            "col": col,
        }));
    }
    out
}

/// Normalizes LSP `Hover` (`contents: MarkupContent | MarkedString | MarkedString[]`) to plain text.
pub fn normalize_hover(result: &Value) -> Option<String> {
    let contents = result.get("contents")?;
    let text = match contents {
        Value::String(s) => s.clone(),
        Value::Object(obj) => obj
            .get("value")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        Value::Array(items) => items
            .iter()
            .filter_map(|it| match it {
                Value::String(s) => Some(s.as_str()),
                Value::Object(obj) => obj.get("value").and_then(Value::as_str),
                _ => None,
            })
            .filter(|s| !s.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n\n"),
        _ => return None,
    };
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// Normalizes LSP `CompletionItem[] | CompletionList` into compact completion entries.
pub fn normalize_completions(result: &Value) -> Vec<Value> {
    let items = match result {
        Value::Array(arr) => arr.as_slice(),
        Value::Object(obj) => obj
            .get("items")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]),
        _ => return Vec::new(),
    };
    let mut out = Vec::new();
    for item in items.iter().take(60) {
        let Some(label) = item["label"].as_str().filter(|s| !s.is_empty()) else {
            continue;
        };
        let insert = item["textEdit"]["newText"]
            .as_str()
            .or_else(|| item["insertText"].as_str())
            .unwrap_or(label);
        let detail = item["detail"].as_str().unwrap_or_default();
        let kind = lsp_completion_kind(item["kind"].as_u64().unwrap_or(0));
        out.push(json!({
            "label": label,
            "insert": strip_snippet_placeholders(insert),
            "detail": detail,
            "kind": kind,
        }));
    }
    out
}

fn lsp_completion_kind(kind: u64) -> &'static str {
    match kind {
        2..=4 => "function",
        5 | 6 | 10 => "field",
        7 | 8 | 22 => "struct",
        9 => "module",
        13 => "enum",
        14 => "keyword",
        21 => "const",
        _ => "variable",
    }
}

/// Strips simple LSP snippet markers like `$0`, `$1`, `${1:arg}` so inserted text is clean.
fn strip_snippet_placeholders(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'$' {
            if i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit() {
                i += 2;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                continue;
            }
            if i + 1 < bytes.len() && bytes[i + 1] == b'{' {
                if let Some(close) = raw[i + 2..].find('}') {
                    let inner = &raw[i + 2..i + 2 + close];
                    if let Some((_, default_val)) = inner.split_once(':') {
                        out.push_str(default_val);
                    }
                    i += 2 + close + 1;
                    continue;
                }
            }
        }
        let ch = raw[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Normalizes `textDocument/publishDiagnostics` params into `{ path, diagnostics: [...] }`.
pub fn normalize_diagnostics(params: &Value) -> Option<Value> {
    let uri = params["uri"].as_str()?;
    let path = uri_to_path(uri)?;
    let diags: Vec<Value> = params["diagnostics"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|d| {
            let severity_num = d["severity"].as_u64().unwrap_or(1);
            // Map LSP Error (1) -> error; Warning (2) -> warning; ignore Info/Hint noise in squiggles.
            let severity = match severity_num {
                1 => "error",
                2 => "warning",
                _ => return None,
            };
            let message = d["message"].as_str()?.trim();
            if message.is_empty() {
                return None;
            }
            let range = &d["range"];
            Some(json!({
                "startLine": range["start"]["line"].as_u64().unwrap_or(0),
                "startChar": range["start"]["character"].as_u64().unwrap_or(0),
                "endLine": range["end"]["line"].as_u64().unwrap_or(0),
                "endChar": range["end"]["character"].as_u64().unwrap_or(0),
                "severity": severity,
                "message": message,
                "source": d["source"].as_str().unwrap_or_default(),
            }))
        })
        .take(200)
        .collect();
    Some(json!({
        "path": path,
        "diagnostics": diags,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufReader;

    #[test]
    fn frames_and_reads_back_to_back_utf8_jsonrpc_messages() {
        let mut wire = Vec::new();
        let m1 = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "note": "咕咕嘎嘎" } });
        let m2 = json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} });
        write_message(&mut wire, &m1).unwrap();
        write_message(&mut wire, &m2).unwrap();

        let mut reader = BufReader::new(wire.as_slice());
        assert_eq!(read_message(&mut reader).unwrap(), Some(m1));
        assert_eq!(read_message(&mut reader).unwrap(), Some(m2));
        assert_eq!(read_message(&mut reader).unwrap(), None);
    }

    #[test]
    fn round_trips_file_uris_with_spaces_and_unicode() {
        let path = "/Users/dev/My Project/咕咕嘎嘎/main.rs";
        let uri = path_to_uri(path);
        assert!(uri.starts_with("file:///Users/dev/My%20Project/"));
        assert_eq!(uri_to_path(&uri).as_deref(), Some(path));
    }

    #[test]
    fn normalizes_locations_hover_completions_and_diagnostics() {
        let locs = normalize_locations(&json!([
            {
                "targetUri": "file:///tmp/a.rs",
                "targetSelectionRange": { "start": { "line": 9, "character": 4 }, "end": { "line": 9, "character": 10 } }
            },
            {
                "uri": "file:///tmp/b.rs",
                "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 3 } }
            }
        ]));
        assert_eq!(locs.len(), 2);
        assert_eq!(
            locs[0],
            json!({ "path": "/tmp/a.rs", "line": 10, "col": 5 })
        );
        assert_eq!(locs[1], json!({ "path": "/tmp/b.rs", "line": 1, "col": 1 }));

        assert_eq!(
            normalize_hover(
                &json!({ "contents": { "kind": "markdown", "value": "```rust\nfn main()\n```" } })
            )
            .as_deref(),
            Some("```rust\nfn main()\n```")
        );

        let comps = normalize_completions(&json!({
            "isIncomplete": false,
            "items": [
                { "label": "println!", "kind": 3, "insertText": "println!(${1:fmt})$0", "detail": "macro" }
            ]
        }));
        assert_eq!(comps[0]["insert"], "println!(fmt)");
        assert_eq!(comps[0]["kind"], "function");

        let diag = normalize_diagnostics(&json!({
            "uri": "file:///tmp/a.rs",
            "diagnostics": [
                {
                    "range": { "start": { "line": 2, "character": 1 }, "end": { "line": 2, "character": 8 } },
                    "severity": 1,
                    "message": "mismatched types",
                    "source": "rustc"
                },
                {
                    "range": { "start": { "line": 4, "character": 0 }, "end": { "line": 4, "character": 3 } },
                    "severity": 4,
                    "message": "hint ignored"
                }
            ]
        }))
        .unwrap();
        assert_eq!(diag["path"], "/tmp/a.rs");
        assert_eq!(diag["diagnostics"].as_array().unwrap().len(), 1);
        assert_eq!(diag["diagnostics"][0]["severity"], "error");
    }

    #[test]
    fn maps_extensions_to_server_specs() {
        let (rs, lang) = spec_for_path("/repo/src/lib.rs").unwrap();
        assert_eq!((rs.id, lang), ("rust", "rust"));
        let (tsx, lang) = spec_for_path("/repo/App.tsx").unwrap();
        assert_eq!((tsx.id, lang), ("typescript", "typescriptreact"));
        assert!(spec_for_path("/repo/README.md").is_none());
    }
}
