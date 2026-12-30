//! Parsing `gugugaga.yaml`, hashing hook scripts for approval, and detecting other tools' setup files.

use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::path::Path;

const MAX_YAML_BYTES: usize = 128 * 1024;
const MAX_ENTRIES: usize = 100;

const TOP_LEVEL_KEYS: &[&str] = &[
    "scripts",
    "setupAgentStartupPolicy",
    "issueCommand",
    "defaultTabs",
    "commands",
    "secrets",
    "environmentRecipes",
    "worktree",
];

// ---- SHA-256 (FIPS 180-4) ----

#[rustfmt::skip]
const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

pub fn sha256_hex(data: &[u8]) -> String {
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut padded = Vec::with_capacity((data.len() + 9 + 63) & !63);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&((data.len() as u64) * 8).to_be_bytes());
    for chunk in padded.as_chunks::<64>().0 {
        let mut w = [0_u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (slot, delta) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(delta);
        }
    }
    h.iter().map(|word| format!("{word:08x}")).collect()
}

/// Matches the interface's SHA-256 digest of a trimmed setup script so approval hashes agree.
pub fn hash_trust_content(content: &str) -> String {
    sha256_hex(content.trim().as_bytes())
}

// ---- YAML subset parser for gugugaga.yaml ----

pub fn has_unrecognized_keys(content: &str) -> bool {
    for raw in content.replace("\r\n", "\n").lines() {
        if raw.starts_with([' ', '\t', '#']) || raw.trim().is_empty() {
            continue;
        }
        if let Some((key, rest)) = raw.split_once(':') {
            let ok_name = !key.is_empty()
                && key.bytes().next().is_some_and(|b| b.is_ascii_alphabetic())
                && key
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'));
            let valid_sep = rest.is_empty() || rest.starts_with([' ', '\t']);
            if ok_name && valid_sep && !TOP_LEVEL_KEYS.contains(&key) {
                return true;
            }
        }
    }
    false
}

pub fn parse_gugugaga_yaml(content: &str) -> Option<Value> {
    if content.len() > MAX_YAML_BYTES {
        return None;
    }
    let normalized = content.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = normalized.lines().collect();
    let mut at = 0;
    let root = parse_block_map(&lines, &mut at, 0)?;
    normalize_gugugaga_hooks(&root)
}

fn indent_of(line: &str) -> usize {
    line.bytes().take_while(|b| *b == b' ').count()
}

fn is_blank_or_comment(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed.is_empty() || trimmed.starts_with('#') || trimmed == "---" || trimmed == "..."
}

fn skip_ignored(lines: &[&str], at: &mut usize) {
    while *at < lines.len() && is_blank_or_comment(lines[*at]) {
        *at += 1;
    }
}

fn split_key_value(text: &str) -> Option<(&str, &str)> {
    let bytes = text.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\'' if !in_double => in_single = !in_single,
            b'"' if !in_single => in_double = !in_double,
            b'\\' if in_double => i += 1,
            b':' if !in_single && !in_double => {
                let next = bytes.get(i + 1).copied();
                if next.is_none() || matches!(next, Some(b' ' | b'\t')) {
                    let key = unquote_scalar(text[..i].trim());
                    let rest = text[i + 1..].trim();
                    return (!key.is_empty()).then_some((text[..i].trim(), rest));
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn strip_inline_comment(text: &str) -> &str {
    let bytes = text.as_bytes();
    let (mut single, mut double) = (false, false);
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\'' if !double => single = !single,
            b'"' if !single => double = !double,
            b'\\' if double => i += 1,
            b'#' if !single && !double && (i == 0 || matches!(bytes[i - 1], b' ' | b'\t')) => {
                return text[..i].trim_end();
            }
            _ => {}
        }
        i += 1;
    }
    text.trim_end()
}

fn unquote_scalar(raw: &str) -> String {
    let raw = strip_inline_comment(raw).trim();
    if raw.len() >= 2 && raw.starts_with('"') && raw.ends_with('"') {
        let inner = &raw[1..raw.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(ch) = chars.next() {
            if ch != '\\' {
                out.push(ch);
                continue;
            }
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        }
        return out;
    }
    if raw.len() >= 2 && raw.starts_with('\'') && raw.ends_with('\'') {
        return raw[1..raw.len() - 1].replace("''", "'");
    }
    raw.to_owned()
}

fn parse_scalar(raw: &str) -> Value {
    let clean = strip_inline_comment(raw).trim();
    if clean.starts_with('"') || clean.starts_with('\'') {
        return Value::String(unquote_scalar(clean));
    }
    if clean.starts_with('[') && clean.ends_with(']') {
        return parse_flow_seq(&clean[1..clean.len() - 1]);
    }
    if clean.starts_with('{') && clean.ends_with('}') {
        return parse_flow_map(&clean[1..clean.len() - 1]);
    }
    match clean {
        "" | "null" | "~" => Value::Null,
        "true" | "True" | "TRUE" => Value::Bool(true),
        "false" | "False" | "FALSE" => Value::Bool(false),
        _ => clean
            .parse::<i64>()
            .map(Value::from)
            .unwrap_or_else(|_| Value::String(clean.to_owned())),
    }
}

fn split_flow_items(inner: &str) -> Vec<&str> {
    let mut items = Vec::new();
    let bytes = inner.as_bytes();
    let (mut single, mut double, mut depth, mut start) = (false, false, 0_usize, 0_usize);
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\'' if !double => single = !single,
            b'"' if !single => double = !double,
            b'\\' if double => i += 1,
            b'[' | b'{' if !single && !double => depth += 1,
            b']' | b'}' if !single && !double => depth = depth.saturating_sub(1),
            b',' if !single && !double && depth == 0 => {
                items.push(inner[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    let tail = inner[start..].trim();
    if !tail.is_empty() {
        items.push(tail);
    }
    items
}

fn parse_flow_seq(inner: &str) -> Value {
    Value::Array(
        split_flow_items(inner)
            .into_iter()
            .map(parse_scalar)
            .collect(),
    )
}

fn parse_flow_map(inner: &str) -> Value {
    let mut map = Map::new();
    for item in split_flow_items(inner) {
        if let Some((k, v)) = split_key_value(item) {
            map.insert(unquote_scalar(k), parse_scalar(v));
        }
    }
    Value::Object(map)
}

fn parse_block_scalar(
    lines: &[&str],
    at: &mut usize,
    parent_indent: usize,
    header: &str,
) -> String {
    let folded = header.starts_with('>');
    let chomp = if header.contains('-') {
        '-'
    } else if header.contains('+') {
        '+'
    } else {
        ' '
    };
    let mut block: Vec<&str> = Vec::new();
    let mut content_indent: Option<usize> = None;
    while *at < lines.len() {
        let line = lines[*at];
        if line.trim().is_empty() {
            block.push("");
            *at += 1;
            continue;
        }
        let ind = indent_of(line);
        if ind <= parent_indent {
            break;
        }
        let base = *content_indent.get_or_insert(ind);
        let slice = if line.len() >= base {
            &line[base..]
        } else {
            line.trim_start()
        };
        block.push(slice);
        *at += 1;
    }
    let trailing = block.iter().rev().take_while(|l| l.is_empty()).count();
    let body = &block[..block.len().saturating_sub(trailing)];
    let mut out = if folded {
        let mut folded_out = String::new();
        for (i, line) in body.iter().enumerate() {
            if i > 0 {
                if line.is_empty() || body[i - 1].is_empty() {
                    folded_out.push('\n');
                } else {
                    folded_out.push(' ');
                }
            }
            folded_out.push_str(line);
        }
        folded_out
    } else {
        body.join("\n")
    };
    match chomp {
        '-' => {}
        '+' => {
            if !out.is_empty() {
                out.push('\n');
            }
            for _ in 0..trailing {
                out.push('\n');
            }
        }
        _ => {
            if !out.is_empty() {
                out.push('\n');
            }
        }
    }
    out
}

fn parse_block_map(
    lines: &[&str],
    at: &mut usize,
    min_indent: usize,
) -> Option<Map<String, Value>> {
    let mut map = Map::new();
    let mut expected_indent: Option<usize> = None;
    loop {
        skip_ignored(lines, at);
        if *at >= lines.len() {
            break;
        }
        let line = lines[*at];
        let ind = indent_of(line);
        if ind < min_indent {
            break;
        }
        let target = *expected_indent.get_or_insert(ind);
        if ind != target {
            break;
        }
        let rest = &line[ind..];
        if rest.starts_with("- ") || rest == "-" {
            break;
        }
        let (raw_key, raw_val) = split_key_value(rest)?;
        let key = unquote_scalar(raw_key);
        *at += 1;
        let value = parse_value(lines, at, target, raw_val);
        map.insert(key, value);
    }
    Some(map)
}

fn parse_block_seq(lines: &[&str], at: &mut usize, min_indent: usize) -> Vec<Value> {
    let mut out = Vec::new();
    let mut expected_indent: Option<usize> = None;
    loop {
        skip_ignored(lines, at);
        if *at >= lines.len() {
            break;
        }
        let line = lines[*at];
        let ind = indent_of(line);
        if ind < min_indent {
            break;
        }
        let target = *expected_indent.get_or_insert(ind);
        if ind != target {
            break;
        }
        let rest = &line[ind..];
        let after_dash = if let Some(after) = rest.strip_prefix("- ") {
            after
        } else if rest == "-" {
            ""
        } else {
            break;
        };
        *at += 1;
        if after_dash.trim().is_empty() {
            skip_ignored(lines, at);
            if *at < lines.len() && indent_of(lines[*at]) > target {
                let child_ind = indent_of(lines[*at]);
                let child_rest = &lines[*at][child_ind..];
                if child_rest.starts_with("- ") || child_rest == "-" {
                    out.push(Value::Array(parse_block_seq(lines, at, child_ind)));
                } else if let Some(child_map) = parse_block_map(lines, at, child_ind) {
                    out.push(Value::Object(child_map));
                }
            }
            continue;
        }
        if let Some((raw_key, raw_val)) = split_key_value(after_dash) {
            let mut item_map = Map::new();
            let item_indent = target + 2;
            let value = parse_value(lines, at, item_indent, raw_val);
            item_map.insert(unquote_scalar(raw_key), value);
            if let Some(extra) = parse_block_map(lines, at, item_indent) {
                item_map.extend(extra);
            }
            out.push(Value::Object(item_map));
        } else {
            out.push(parse_scalar(after_dash));
        }
    }
    out
}

fn parse_value(lines: &[&str], at: &mut usize, parent_indent: usize, raw_val: &str) -> Value {
    let clean = strip_inline_comment(raw_val).trim();
    if matches!(clean, "|" | "|-" | "|+" | ">" | ">-" | ">+") {
        return Value::String(parse_block_scalar(lines, at, parent_indent, clean));
    }
    if !clean.is_empty() {
        return parse_scalar(raw_val);
    }
    skip_ignored(lines, at);
    if *at >= lines.len() {
        return Value::Null;
    }
    let next_ind = indent_of(lines[*at]);
    let next_rest = &lines[*at][next_ind..];
    // YAML allows block sequences at the same indent as their parent mapping key.
    if next_ind >= parent_indent && (next_rest.starts_with("- ") || next_rest == "-") {
        return Value::Array(parse_block_seq(lines, at, next_ind));
    }
    if next_ind > parent_indent {
        return parse_block_map(lines, at, next_ind).map_or(Value::Null, Value::Object);
    }
    Value::Null
}

fn trimmed_str(value: Option<&Value>) -> Option<String> {
    value?
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn normalize_paths(value: Option<&Value>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for entry in value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(MAX_ENTRIES)
    {
        let Some(raw) = trimmed_str(Some(entry)) else {
            continue;
        };
        let norm = raw.replace('\\', "/");
        let norm = norm
            .strip_prefix("./")
            .unwrap_or(&norm)
            .trim_end_matches('/');
        let bad = norm.is_empty()
            || norm.starts_with('/')
            || norm
                .split('/')
                .any(|s| matches!(s, "" | "." | ".." | ".git"));
        if !bad && seen.insert(norm.to_owned()) {
            out.push(norm.to_owned());
        }
    }
    out
}

fn normalize_gugugaga_hooks(root: &Map<String, Value>) -> Option<Value> {
    let scripts_in = root.get("scripts").and_then(Value::as_object);
    let mut scripts = Map::new();
    for key in ["setup", "initialize", "refresh", "archive"] {
        if let Some(s) = trimmed_str(scripts_in.and_then(|m| m.get(key))) {
            scripts.insert(key.into(), json!(s));
        }
    }
    let startup_policy = trimmed_str(root.get("setupAgentStartupPolicy"))
        .filter(|v| matches!(v.as_str(), "start-immediately" | "wait-for-setup"));
    let issue_command = trimmed_str(root.get("issueCommand"));

    let default_tabs: Vec<Value> = root
        .get("defaultTabs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(MAX_ENTRIES)
        .filter_map(|entry| {
            let obj = entry.as_object()?;
            let mut tab = Map::new();
            if let Some(title) = trimmed_str(obj.get("title")) {
                tab.insert("title".into(), json!(title));
            }
            if let Some(color) = trimmed_str(obj.get("color")).filter(|c| is_hex_color(c)) {
                tab.insert("color".into(), json!(color));
            }
            if let Some(cmd) = trimmed_str(obj.get("command")) {
                tab.insert("command".into(), json!(cmd));
            }
            (!tab.is_empty()).then_some(Value::Object(tab))
        })
        .collect();

    let mut seen_cmds = HashSet::new();
    let commands: Vec<Value> = root
        .get("commands")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(MAX_ENTRIES)
        .filter_map(|entry| {
            let obj = entry.as_object()?;
            let name = trimmed_str(obj.get("name"))?;
            let cmd = trimmed_str(obj.get("command"))?;
            if !seen_cmds.insert(name.clone()) {
                return None;
            }
            let mut item = json!({ "name": name, "command": cmd });
            if let Some(desc) = trimmed_str(obj.get("description")) {
                item["description"] = json!(desc);
            }
            if let Some(icon) = trimmed_str(obj.get("icon")) {
                item["icon"] = json!(icon);
            }
            if let Some(port) = obj
                .get("port")
                .and_then(Value::as_u64)
                .filter(|p| (1..=65535).contains(p))
            {
                item["port"] = json!(port);
            }
            Some(item)
        })
        .collect();

    let mut seen_secrets = HashSet::new();
    let secrets: Vec<Value> = root
        .get("secrets")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(MAX_ENTRIES)
        .filter_map(|entry| {
            if let Some(s) = entry.as_str().map(str::trim).filter(|s| is_secret_name(s)) {
                return seen_secrets
                    .insert(s.to_owned())
                    .then(|| json!({ "name": s }));
            }
            let obj = entry.as_object()?;
            let name = trimmed_str(obj.get("name")).filter(|s| is_secret_name(s))?;
            if !seen_secrets.insert(name.clone()) {
                return None;
            }
            let mut item = json!({ "name": name });
            if let Some(desc) = trimmed_str(obj.get("description")) {
                item["description"] = json!(desc);
            }
            if let Some(req) = obj.get("required").and_then(Value::as_bool) {
                item["required"] = json!(req);
            }
            if let Some(stage) = trimmed_str(obj.get("stage"))
                .filter(|s| matches!(s.as_str(), "build" | "runtime" | "both"))
            {
                item["stage"] = json!(stage);
            }
            Some(item)
        })
        .collect();

    let wt = root.get("worktree").and_then(Value::as_object);
    let shared_dirs = normalize_paths(wt.and_then(|m| m.get("sharedDirectories")));
    let wt_include = normalize_paths(wt.and_then(|m| m.get("include")));

    if scripts.is_empty()
        && startup_policy.is_none()
        && issue_command.is_none()
        && default_tabs.is_empty()
        && commands.is_empty()
        && secrets.is_empty()
        && shared_dirs.is_empty()
        && wt_include.is_empty()
    {
        return None;
    }

    let mut out = Map::new();
    out.insert("scripts".into(), Value::Object(scripts));
    if let Some(p) = startup_policy {
        out.insert("setupAgentStartupPolicy".into(), json!(p));
    }
    if let Some(ic) = issue_command {
        out.insert("issueCommand".into(), json!(ic));
    }
    if !default_tabs.is_empty() {
        out.insert("defaultTabs".into(), Value::Array(default_tabs));
    }
    if !commands.is_empty() {
        out.insert("commands".into(), Value::Array(commands));
    }
    if !secrets.is_empty() {
        out.insert("secrets".into(), Value::Array(secrets));
    }
    if !shared_dirs.is_empty() || !wt_include.is_empty() {
        let mut wt_out = Map::new();
        if !shared_dirs.is_empty() {
            wt_out.insert("sharedDirectories".into(), json!(shared_dirs));
        }
        if !wt_include.is_empty() {
            wt_out.insert("include".into(), json!(wt_include));
        }
        out.insert("worktree".into(), Value::Object(wt_out));
    }
    Some(Value::Object(out))
}

fn is_hex_color(value: &str) -> bool {
    let Some(hex) = value.strip_prefix('#') else {
        return false;
    };
    (hex.len() == 3 || hex.len() == 6) && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_secret_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    (first.is_ascii_uppercase() || first == b'_')
        && name.len() <= 128
        && bytes.all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

// ---- Setup script import detection ----

fn read_small(root: &Path, rel: &str) -> Option<String> {
    let path = root.join(rel);
    let meta = std::fs::metadata(&path).ok()?;
    (meta.is_file() && meta.len() as usize <= MAX_YAML_BYTES)
        .then(|| std::fs::read_to_string(path).ok())?
}

fn join_commands(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.trim().to_owned(),
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// Finds setup/teardown scripts from other workspace tools or package lockfiles to offer importing.
pub fn inspect_setup_script_imports(root: &Path) -> Vec<Value> {
    let mut found = Vec::new();
    if let Some(text) = read_small(root, ".superset/config.json") {
        if let Ok(cfg) = serde_json::from_str::<Value>(&text) {
            let setup = join_commands(cfg.get("setup"));
            if !setup.is_empty() {
                let mut item = json!({
                    "provider": "superset",
                    "label": "Superset",
                    "files": [".superset/config.json"],
                    "setup": setup,
                    "unsupportedFields": [],
                });
                let archive = join_commands(cfg.get("teardown"));
                if !archive.is_empty() {
                    item["archive"] = json!(archive);
                }
                found.push(item);
            }
        }
    }
    if let Some(text) = read_small(root, "conductor.json") {
        if let Ok(cfg) = serde_json::from_str::<Value>(&text) {
            let setup = join_commands(cfg["scripts"].get("setup").or_else(|| cfg.get("setup")));
            if !setup.is_empty() {
                let mut item = json!({
                    "provider": "conductor",
                    "label": "Conductor",
                    "files": ["conductor.json"],
                    "setup": setup,
                    "unsupportedFields": [],
                });
                let archive =
                    join_commands(cfg["scripts"].get("archive").or_else(|| cfg.get("archive")));
                if !archive.is_empty() {
                    item["archive"] = json!(archive);
                }
                found.push(item);
            }
        }
    }
    if let Some(text) = read_small(root, ".cursor/worktrees.json") {
        if let Ok(cfg) = serde_json::from_str::<Value>(&text) {
            let setup = join_commands(
                cfg.get("setup-worktree-unix")
                    .or_else(|| cfg.get("setup-worktree")),
            );
            if !setup.is_empty() {
                found.push(json!({
                    "provider": "cursor",
                    "label": "Cursor",
                    "files": [".cursor/worktrees.json"],
                    "setup": setup,
                    "unsupportedFields": [],
                }));
            }
        }
    }
    if let Some(text) = read_small(root, ".capy/setup.sh") {
        if !text.trim().is_empty() {
            found.push(json!({
                "provider": "capy",
                "label": "Capy",
                "files": [".capy/setup.sh"],
                "setup": text.trim(),
                "unsupportedFields": [],
            }));
        }
    }
    if root.join("package.json").is_file() {
        let lock = [
            ("pnpm-lock.yaml", "pnpm install"),
            ("bun.lock", "bun install"),
            ("bun.lockb", "bun install"),
            ("yarn.lock", "yarn install"),
            ("package-lock.json", "npm ci"),
        ]
        .into_iter()
        .find(|(file, _)| root.join(file).is_file());
        if let Some((lockfile, cmd)) = lock {
            found.push(json!({
                "provider": "package-manager",
                "label": "Package Manager",
                "files": ["package.json", lockfile],
                "setup": cmd,
                "unsupportedFields": [],
            }));
        }
    }
    found
}
