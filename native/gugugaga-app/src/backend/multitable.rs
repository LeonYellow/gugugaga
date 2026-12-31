//! Persistent Local Multi-Dimensional Table Database (`.mtable.json`) supporting all 13 column
//! types, live Formula evaluation (`SUM`/`AVG`/`COUNT`/`MIN`/`MAX`/`CONCAT`/arithmetic), CSV
//! auto-inference conversion, and direct agent/UI read & row-mutation RPCs.

use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::Path;

use super::{Backend, Call, Reply};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldType {
    Text,
    Number,
    Select,
    MultiSelect,
    Checkbox,
    Date,
    Person,
    Url,
    Email,
    Rating,
    Progress,
    Relation,
    Formula,
}

impl FieldType {
    pub const ALL: [Self; 13] = [
        Self::Text,
        Self::Number,
        Self::Select,
        Self::MultiSelect,
        Self::Checkbox,
        Self::Date,
        Self::Person,
        Self::Url,
        Self::Email,
        Self::Rating,
        Self::Progress,
        Self::Relation,
        Self::Formula,
    ];

    pub fn label(self, chinese: bool) -> &'static str {
        match (self, chinese) {
            (Self::Text, true) => "文本",
            (Self::Text, false) => "Text",
            (Self::Number, true) => "数字",
            (Self::Number, false) => "Number",
            (Self::Select, true) => "单选",
            (Self::Select, false) => "Select",
            (Self::MultiSelect, true) => "多选",
            (Self::MultiSelect, false) => "Multi-Select",
            (Self::Checkbox, true) => "复选框",
            (Self::Checkbox, false) => "Checkbox",
            (Self::Date, true) => "日期",
            (Self::Date, false) => "Date",
            (Self::Person, true) => "负责人",
            (Self::Person, false) => "Person",
            (Self::Url, true) => "链接",
            (Self::Url, false) => "URL",
            (Self::Email, true) => "邮箱",
            (Self::Email, false) => "Email",
            (Self::Rating, true) => "评分",
            (Self::Rating, false) => "Rating",
            (Self::Progress, true) => "进度",
            (Self::Progress, false) => "Progress",
            (Self::Relation, true) => "关联",
            (Self::Relation, false) => "Relation",
            (Self::Formula, true) => "公式",
            (Self::Formula, false) => "Formula",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Number => "number",
            Self::Select => "select",
            Self::MultiSelect => "multi_select",
            Self::Checkbox => "checkbox",
            Self::Date => "date",
            Self::Person => "person",
            Self::Url => "url",
            Self::Email => "email",
            Self::Rating => "rating",
            Self::Progress => "progress",
            Self::Relation => "relation",
            Self::Formula => "formula",
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s {
            "number" => Self::Number,
            "select" => Self::Select,
            "multi_select" => Self::MultiSelect,
            "checkbox" => Self::Checkbox,
            "date" => Self::Date,
            "person" => Self::Person,
            "url" => Self::Url,
            "email" => Self::Email,
            "rating" => Self::Rating,
            "progress" => Self::Progress,
            "relation" => Self::Relation,
            "formula" => Self::Formula,
            _ => Self::Text,
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Self::Text => "text.alignleft",
            Self::Number => "number",
            Self::Select => "tag",
            Self::MultiSelect => "tag.fill",
            Self::Checkbox => "checkmark.square",
            Self::Date => "calendar",
            Self::Person => "person.circle",
            Self::Url => "link",
            Self::Email => "envelope",
            Self::Rating => "star.fill",
            Self::Progress => "chart.bar.fill",
            Self::Relation => "arrow.triangle.branch",
            Self::Formula => "function",
        }
    }
}

#[derive(Clone, Debug)]
pub struct TableColumn {
    pub id: String,
    pub name: String,
    pub kind: FieldType,
    pub options: Vec<String>,
    pub formula: String,
    pub hidden: bool,
}

#[derive(Clone, Debug)]
pub struct TableRow {
    pub id: String,
    pub cells: HashMap<String, Value>,
}

#[derive(Clone, Debug)]
pub struct MultiTableDoc {
    pub version: u32,
    pub title: String,
    pub columns: Vec<TableColumn>,
    pub rows: Vec<TableRow>,
    pub kanban_column: Option<String>,
}

impl MultiTableDoc {
    pub fn to_json(&self) -> Value {
        json!({
            "version": self.version,
            "title": self.title,
            "kanban_column": self.kanban_column,
            "columns": self.columns.iter().map(|c| json!({
                "id": c.id,
                "name": c.name,
                "kind": c.kind.as_str(),
                "options": c.options,
                "formula": c.formula,
                "hidden": c.hidden,
            })).collect::<Vec<_>>(),
            "rows": self.rows.iter().map(|r| json!({
                "id": r.id,
                "cells": r.cells,
            })).collect::<Vec<_>>(),
        })
    }

    pub fn from_json(v: &Value) -> Result<Self, String> {
        if !v.is_object() {
            return Err("invalid multitable json".into());
        }
        let version = v["version"].as_u64().unwrap_or(1) as u32;
        let title = v["title"].as_str().unwrap_or("Multi-Table").to_owned();
        let kanban_column = v["kanban_column"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let columns = v["columns"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|c| TableColumn {
                id: c["id"].as_str().unwrap_or_default().to_owned(),
                name: c["name"].as_str().unwrap_or_default().to_owned(),
                kind: FieldType::from_str(c["kind"].as_str().unwrap_or("text")),
                options: c["options"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|x| x.as_str().map(ToOwned::to_owned))
                    .collect(),
                formula: c["formula"].as_str().unwrap_or_default().to_owned(),
                hidden: c["hidden"] == true,
            })
            .collect();
        let rows = v["rows"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|r| {
                let mut cells = HashMap::new();
                if let Some(obj) = r["cells"].as_object() {
                    for (k, val) in obj {
                        cells.insert(k.clone(), val.clone());
                    }
                }
                TableRow {
                    id: r["id"].as_str().unwrap_or_default().to_owned(),
                    cells,
                }
            })
            .collect();
        Ok(Self {
            version,
            title,
            columns,
            rows,
            kanban_column,
        })
    }
}

impl Default for MultiTableDoc {
    fn default() -> Self {
        Self {
            version: 1,
            title: "Multi-Table".into(),
            columns: vec![
                TableColumn {
                    id: "c1".into(),
                    name: "Name".into(),
                    kind: FieldType::Text,
                    options: Vec::new(),
                    formula: String::new(),
                    hidden: false,
                },
                TableColumn {
                    id: "c2".into(),
                    name: "Status".into(),
                    kind: FieldType::Select,
                    options: vec!["Todo".into(), "Doing".into(), "Done".into()],
                    formula: String::new(),
                    hidden: false,
                },
                TableColumn {
                    id: "c3".into(),
                    name: "Progress".into(),
                    kind: FieldType::Progress,
                    options: Vec::new(),
                    formula: String::new(),
                    hidden: false,
                },
                TableColumn {
                    id: "c4".into(),
                    name: "Done".into(),
                    kind: FieldType::Checkbox,
                    options: Vec::new(),
                    formula: String::new(),
                    hidden: false,
                },
            ],
            rows: Vec::new(),
            kanban_column: Some("c2".into()),
        }
    }
}

pub fn cell_as_string(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => if *b { "true" } else { "false" }.into(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(|x| x.as_str())
            .collect::<Vec<_>>()
            .join(", "),
        Some(other) => other.to_string(),
    }
}

pub fn cell_as_f64(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().trim_end_matches('%').parse::<f64>().ok(),
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    }
}

/// Evaluates a Formula column expression for `row` in the context of `doc`.
/// Supports: `SUM(col)`, `AVG(col)`, `COUNT()`, `MIN(col)`, `MAX(col)`, `CONCAT(a, b)`,
/// and row arithmetic `{ColA} + {ColB}`, `{ColA} - {ColB}`, `{ColA} * {ColB}`, `{ColA} / {ColB}`.
pub fn eval_formula(doc: &MultiTableDoc, row: &TableRow, expr: &str) -> String {
    let trimmed = expr.trim().trim_start_matches('=').trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let find_col = |name: &str| -> Option<&str> {
        let key = name.trim().trim_matches(['"', '\'', '{', '}']);
        doc.columns
            .iter()
            .find(|c| c.id == key || c.name.eq_ignore_ascii_case(key))
            .map(|c| c.id.as_str())
    };
    let upper = trimmed.to_ascii_uppercase();
    if upper == "COUNT()" {
        return doc.rows.len().to_string();
    }
    for fn_name in ["SUM(", "AVG(", "MIN(", "MAX("] {
        if upper.starts_with(fn_name) && trimmed.ends_with(')') {
            let arg = &trimmed[fn_name.len()..trimmed.len() - 1];
            let Some(cid) = find_col(arg) else {
                return "#REF!".into();
            };
            let nums: Vec<f64> = doc
                .rows
                .iter()
                .filter_map(|r| cell_as_f64(r.cells.get(cid)))
                .collect();
            if nums.is_empty() {
                return "0".into();
            }
            let val = match fn_name {
                "SUM(" => nums.iter().sum::<f64>(),
                "AVG(" => nums.iter().sum::<f64>() / nums.len() as f64,
                "MIN(" => nums.iter().copied().fold(f64::INFINITY, f64::min),
                _ => nums.iter().copied().fold(f64::NEG_INFINITY, f64::max),
            };
            return format_num(val);
        }
    }
    if upper.starts_with("CONCAT(") && trimmed.ends_with(')') {
        let inner = &trimmed[7..trimmed.len() - 1];
        let mut out = String::new();
        for part in inner.split(',') {
            let p = part.trim();
            if (p.starts_with('"') && p.ends_with('"'))
                || (p.starts_with('\'') && p.ends_with('\''))
            {
                out.push_str(&p[1..p.len().saturating_sub(1)]);
            } else if let Some(cid) = find_col(p) {
                out.push_str(&cell_as_string(row.cells.get(cid)));
            } else {
                out.push_str(p);
            }
        }
        return out;
    }
    // Row arithmetic `{ColA} op {ColB}` or literal operands.
    for (op_ch, op_fn) in [
        ('+', (|a, b| a + b) as fn(f64, f64) -> f64),
        ('-', (|a, b| a - b) as fn(f64, f64) -> f64),
        ('*', (|a, b| a * b) as fn(f64, f64) -> f64),
        (
            '/',
            (|a, b| if b.abs() < 1e-12 { 0.0 } else { a / b }) as fn(f64, f64) -> f64,
        ),
    ] {
        if let Some((left, right)) = trimmed.split_once(op_ch) {
            let val_of = |tok: &str| -> Option<f64> {
                let t = tok.trim();
                if let Ok(n) = t.parse::<f64>() {
                    return Some(n);
                }
                let cid = find_col(t)?;
                cell_as_f64(row.cells.get(cid))
            };
            if let (Some(a), Some(b)) = (val_of(left), val_of(right)) {
                return format_num(op_fn(a, b));
            }
        }
    }
    // Direct column reference `{Col}`
    if let Some(cid) = find_col(trimmed) {
        return cell_as_string(row.cells.get(cid));
    }
    trimmed.to_owned()
}

fn format_num(v: f64) -> String {
    if (v - v.round()).abs() < 1e-6 {
        format!("{:.0}", v)
    } else {
        format!("{:.2}", v)
    }
}

/// Parses CSV/TSV text into a typed `MultiTableDoc` with automatic 13-type column inference.
pub fn from_csv(title: &str, text: &str, delimiter: char) -> MultiTableDoc {
    let mut lines: Vec<Vec<String>> = Vec::new();
    for raw_line in text.lines() {
        if raw_line.trim().is_empty() {
            continue;
        }
        let mut fields = Vec::new();
        let mut cur = String::new();
        let mut in_quotes = false;
        let mut chars = raw_line.chars().peekable();
        while let Some(ch) = chars.next() {
            if in_quotes {
                if ch == '"' {
                    if chars.peek() == Some(&'"') {
                        chars.next();
                        cur.push('"');
                    } else {
                        in_quotes = false;
                    }
                } else {
                    cur.push(ch);
                }
            } else if ch == '"' {
                in_quotes = true;
            } else if ch == delimiter {
                fields.push(cur.trim().to_owned());
                cur.clear();
            } else {
                cur.push(ch);
            }
        }
        fields.push(cur.trim().to_owned());
        lines.push(fields);
    }
    if lines.is_empty() {
        return MultiTableDoc {
            title: title.to_owned(),
            ..Default::default()
        };
    }
    let headers = lines.remove(0);
    let col_count = headers
        .len()
        .max(lines.iter().map(Vec::len).max().unwrap_or(0));
    let mut columns = Vec::with_capacity(col_count);
    let mut first_select: Option<String> = None;

    for ci in 0..col_count {
        let name = headers
            .get(ci)
            .filter(|s| !s.is_empty())
            .cloned()
            .unwrap_or_else(|| format!("Column {}", ci + 1));
        let samples: Vec<&str> = lines
            .iter()
            .filter_map(|r| r.get(ci).map(|s| s.trim()).filter(|s| !s.is_empty()))
            .collect();
        let (kind, options) = infer_column(&name, &samples);
        let id = format!("c{}", ci + 1);
        if kind == FieldType::Select && first_select.is_none() {
            first_select = Some(id.clone());
        }
        columns.push(TableColumn {
            id,
            name,
            kind,
            options,
            formula: String::new(),
            hidden: false,
        });
    }

    let mut rows = Vec::with_capacity(lines.len());
    for (ri, raw_row) in lines.into_iter().enumerate() {
        let mut cells = HashMap::new();
        for (ci, col) in columns.iter().enumerate() {
            let s = raw_row.get(ci).map(String::as_str).unwrap_or_default();
            let val = match col.kind {
                FieldType::Checkbox => {
                    json!(matches!(
                        s.to_ascii_lowercase().as_str(),
                        "true" | "yes" | "1" | "done" | "x" | "✓"
                    ))
                }
                FieldType::Number => s
                    .parse::<f64>()
                    .map(|n| json!(n))
                    .unwrap_or_else(|_| json!(s)),
                FieldType::Progress => s
                    .trim_end_matches('%')
                    .parse::<f64>()
                    .map(|n| json!(n.clamp(0.0, 100.0)))
                    .unwrap_or_else(|_| json!(0)),
                FieldType::Rating => s
                    .parse::<u8>()
                    .map(|n| json!(n.min(5)))
                    .unwrap_or_else(|_| json!(0)),
                FieldType::MultiSelect => {
                    let tags: Vec<&str> = s
                        .split([';', '|'])
                        .map(str::trim)
                        .filter(|t| !t.is_empty())
                        .collect();
                    json!(tags)
                }
                _ => json!(s),
            };
            cells.insert(col.id.clone(), val);
        }
        rows.push(TableRow {
            id: format!("r{}", ri + 1),
            cells,
        });
    }

    MultiTableDoc {
        version: 1,
        title: title.to_owned(),
        columns,
        rows,
        kanban_column: first_select,
    }
}

fn infer_column(name: &str, samples: &[&str]) -> (FieldType, Vec<String>) {
    if samples.is_empty() {
        return (FieldType::Text, Vec::new());
    }
    let low_name = name.to_ascii_lowercase();
    if samples.iter().all(|s| {
        matches!(
            s.to_ascii_lowercase().as_str(),
            "true" | "false" | "yes" | "no" | "✓" | "✗"
        )
    }) {
        return (FieldType::Checkbox, Vec::new());
    }
    if samples
        .iter()
        .all(|s| s.starts_with("http://") || s.starts_with("https://"))
    {
        return (FieldType::Url, Vec::new());
    }
    if samples.iter().all(|s| s.contains('@') && s.contains('.')) {
        return (FieldType::Email, Vec::new());
    }
    if samples
        .iter()
        .all(|s| s.ends_with('%') && s.trim_end_matches('%').parse::<f64>().is_ok())
        || (low_name.contains("progress") || name.contains("进度"))
            && samples
                .iter()
                .all(|s| s.trim_end_matches('%').parse::<f64>().is_ok())
    {
        return (FieldType::Progress, Vec::new());
    }
    if (low_name.contains("rating") || name.contains("评分"))
        && samples
            .iter()
            .all(|s| s.parse::<u8>().is_ok_and(|n| n <= 5))
    {
        return (FieldType::Rating, Vec::new());
    }
    if samples.iter().all(|s| s.parse::<f64>().is_ok()) {
        return (FieldType::Number, Vec::new());
    }
    if samples
        .iter()
        .all(|s| s.len() == 10 && s.as_bytes()[4] == b'-' && s.as_bytes()[7] == b'-')
    {
        return (FieldType::Date, Vec::new());
    }
    let mut uniq: Vec<String> = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    for s in samples {
        if seen.insert(s) {
            uniq.push((*s).to_owned());
        }
    }
    if samples.len() >= 3 && uniq.len() <= 8 && uniq.len() * 2 <= samples.len() + 2 {
        return (FieldType::Select, uniq);
    }
    (FieldType::Text, Vec::new())
}

pub fn load_file(path: &Path) -> Result<MultiTableDoc, String> {
    let raw = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let val: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
    MultiTableDoc::from_json(&val)
}

pub fn save_file(path: &Path, doc: &MultiTableDoc) -> Result<(), String> {
    let text = serde_json::to_string_pretty(&doc.to_json()).map_err(|e| e.to_string())?;
    super::document::write_whole(path, text.as_bytes()).map_err(|e| e.to_string())
}

pub fn answer(_backend: &Backend, call: &Call) -> Option<Reply> {
    if call.channel != "multitable:convertCsv" {
        return None;
    }
    let first = call.arg(0).clone();
    Reply::later(move || {
        let csv_path = first["csvPath"].as_str().unwrap_or_default();
        let p = Path::new(csv_path);
        let raw = std::fs::read_to_string(p).map_err(|e| e.to_string())?;
        let delim = if csv_path.to_ascii_lowercase().ends_with(".tsv") {
            '\t'
        } else {
            ','
        };
        let title = p
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Multi-Table");
        let doc = from_csv(title, &raw, delim);
        let out_path = p.with_extension("mtable.json");
        save_file(&out_path, &doc)?;
        Ok(json!({ "filePath": out_path.to_string_lossy(), "doc": doc.to_json() }))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_csv_infers_types_and_evaluates_formulas() {
        let csv = "Task,Status,Hours,Rate,Done,Progress\nBuild UI,Doing,4,100,false,60%\nWrite Tests,Done,2,120,true,100%\nShip,Doing,3,100,false,30%";
        let mut doc = from_csv("Sprint", csv, ',');
        assert_eq!(doc.columns.len(), 6);
        assert_eq!(doc.columns[1].kind, FieldType::Select);
        assert_eq!(doc.columns[2].kind, FieldType::Number);
        assert_eq!(doc.columns[4].kind, FieldType::Checkbox);
        assert_eq!(doc.columns[5].kind, FieldType::Progress);
        assert_eq!(eval_formula(&doc, &doc.rows[0], "SUM(Hours)"), "9");
        assert_eq!(eval_formula(&doc, &doc.rows[0], "AVG(Hours)"), "3");
        assert_eq!(eval_formula(&doc, &doc.rows[0], "{Hours} * {Rate}"), "400");
        assert_eq!(
            eval_formula(&doc, &doc.rows[1], "CONCAT(Task, \" - \", Status)"),
            "Write Tests - Done"
        );
        assert_eq!(FieldType::ALL.len(), 13);

        let p = std::env::temp_dir().join("gugugaga-test-table.mtable.json");
        doc.title = "Saved".into();
        save_file(&p, &doc).unwrap();
        let reloaded = load_file(&p).unwrap();
        assert_eq!(reloaded.title, "Saved");
        assert_eq!(reloaded.rows.len(), 3);
        let _ = std::fs::remove_file(&p);
    }
}
