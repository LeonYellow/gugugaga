//! Jupyter `.ipynb` notebook viewer/editor and Python kernel client with lossless nbformat v4 round-trip.

use base64::{engine::general_purpose::STANDARD, Engine};
use gugugaga_kit::code;
use gugugaga_kit::element::*;
use gugugaga_kit::markdown;
use gugugaga_kit::prose::{pieces, DiagramState, Prose, ProseStyle};
use gugugaga_kit::thumb::Thumb;
use serde_json::{json, Map, Value};
use std::rc::Rc;

use super::markdown::DiagramEntry;
use super::{Content, Document};
use crate::desk::parts::{button, hears, item, menu, on, Dialog, Kind as BtnKind};
use crate::desk::Desk;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NbMode {
    #[default]
    Notebook,
    Source,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CellKind {
    Code,
    Markdown,
    Raw,
}

#[derive(Clone, Debug)]
pub struct NbCell {
    pub kind: CellKind,
    pub source: String,
    pub execution_count: Option<u64>,
    pub outputs: Vec<Value>,
    /// Preserves all unknown nbformat cell fields (`id`, `metadata`, etc.).
    pub extra: Map<String, Value>,
    pub editing: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KernelStatus {
    Stopped,
    Starting,
    Idle,
    Running,
    MissingIpykernel { externally_managed: bool },
    Error(String),
}

#[derive(Clone, Debug)]
pub struct PythonEnv {
    pub path: String,
    pub label: String,
    pub has_ipykernel: bool,
}

#[derive(Clone, Debug)]
pub struct NotebookState {
    pub mode: NbMode,
    pub cells: Vec<NbCell>,
    /// Preserves top-level fields (`nbformat`, `nbformat_minor`, `metadata`, etc.).
    pub extra: Map<String, Value>,
    pub selected: Option<usize>,
    pub parsed_round: u64,
    pub parse_error: Option<String>,
    pub kernel: KernelStatus,
    pub python: Option<String>,
    pub envs: Vec<PythonEnv>,
    pub envs_loaded: bool,
    pub running_cell: Option<usize>,
    pub run_queue: Vec<usize>,
    pub busy_install: bool,
}

pub fn is_notebook(path: &str) -> bool {
    path.rsplit('.')
        .next()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("ipynb"))
}

fn value_to_text(val: &Value) -> String {
    match val {
        Value::String(s) => s.clone(),
        Value::Array(lines) => lines
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    }
}

fn text_to_lines(text: &str) -> Value {
    if text.is_empty() {
        return json!([]);
    }
    Value::Array(
        text.split_inclusive('\n')
            .map(|l| Value::String(l.to_owned()))
            .collect(),
    )
}

/// Strips ANSI CSI color/style escape sequences from terminal/traceback output.
pub fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' && chars.peek() == Some(&'[') {
            let _ = chars.next();
            for next in chars.by_ref() {
                if ('@'..='~').contains(&next) {
                    break;
                }
            }
        } else {
            out.push(ch);
        }
    }
    out
}

pub fn parse_notebook(text: &str) -> Result<(Vec<NbCell>, Map<String, Value>), String> {
    let root: Value = serde_json::from_str(text).map_err(|e| format!("Invalid JSON: {e}"))?;
    let mut obj = root
        .as_object()
        .cloned()
        .ok_or_else(|| "Notebook root must be a JSON object".to_owned())?;
    let raw_cells = obj
        .remove("cells")
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default();
    let mut cells = Vec::with_capacity(raw_cells.len());
    for cell in raw_cells {
        let Some(mut map) = cell.as_object().cloned() else {
            continue;
        };
        let cell_type = map
            .remove("cell_type")
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_else(|| "code".into());
        let kind = match cell_type.as_str() {
            "markdown" => CellKind::Markdown,
            "raw" => CellKind::Raw,
            _ => CellKind::Code,
        };
        let source = map
            .remove("source")
            .as_ref()
            .map_or_else(String::new, value_to_text);
        let execution_count = map.remove("execution_count").and_then(|v| v.as_u64());
        let outputs = map
            .remove("outputs")
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default();
        cells.push(NbCell {
            kind,
            source,
            execution_count,
            outputs,
            extra: map,
            editing: false,
        });
    }
    Ok((cells, obj))
}

pub fn serialize_notebook(cells: &[NbCell], extra: &Map<String, Value>) -> String {
    let mut root = extra.clone();
    if !root.contains_key("nbformat") {
        root.insert("nbformat".into(), json!(4));
    }
    if !root.contains_key("nbformat_minor") {
        root.insert("nbformat_minor".into(), json!(5));
    }
    if !root.contains_key("metadata") {
        root.insert("metadata".into(), json!({}));
    }
    let arr: Vec<Value> = cells
        .iter()
        .map(|cell| {
            let mut map = cell.extra.clone();
            let kind_str = match cell.kind {
                CellKind::Code => "code",
                CellKind::Markdown => "markdown",
                CellKind::Raw => "raw",
            };
            map.insert("cell_type".into(), json!(kind_str));
            if !map.contains_key("metadata") {
                map.insert("metadata".into(), json!({}));
            }
            map.insert("source".into(), text_to_lines(&cell.source));
            if cell.kind == CellKind::Code {
                map.insert(
                    "execution_count".into(),
                    cell.execution_count.map_or(Value::Null, |n| json!(n)),
                );
                map.insert("outputs".into(), Value::Array(cell.outputs.clone()));
            }
            Value::Object(map)
        })
        .collect();
    root.insert("cells".into(), Value::Array(arr));
    serde_json::to_string_pretty(&Value::Object(root)).unwrap_or_else(|_| "{}".into()) + "\n"
}

impl NotebookState {
    pub fn from_text(text: &str, round: u64) -> Self {
        match parse_notebook(text) {
            Ok((cells, extra)) => Self {
                mode: NbMode::Notebook,
                cells,
                extra,
                selected: None,
                parsed_round: round,
                parse_error: None,
                kernel: KernelStatus::Stopped,
                python: None,
                envs: Vec::new(),
                envs_loaded: false,
                running_cell: None,
                run_queue: Vec::new(),
                busy_install: false,
            },
            Err(err) => Self {
                mode: NbMode::Notebook,
                cells: Vec::new(),
                extra: Map::new(),
                selected: None,
                parsed_round: round,
                parse_error: Some(err),
                kernel: KernelStatus::Stopped,
                python: None,
                envs: Vec::new(),
                envs_loaded: false,
                running_cell: None,
                run_queue: Vec::new(),
                busy_install: false,
            },
        }
    }

    fn kernel_language(&self) -> String {
        self.extra
            .get("metadata")
            .and_then(|m| m["kernelspec"]["language"].as_str())
            .or_else(|| {
                self.extra
                    .get("metadata")
                    .and_then(|m| m["language_info"]["name"].as_str())
            })
            .unwrap_or("python")
            .to_owned()
    }
}

fn append_stream_output(outputs: &mut Vec<Value>, name: &str, text: &str) {
    if let Some(last) = outputs.last_mut() {
        if last["output_type"] == "stream" && last["name"] == name {
            let mut merged = value_to_text(&last["text"]);
            merged.push_str(text);
            last["text"] = text_to_lines(&merged);
            return;
        }
    }
    outputs.push(json!({
        "output_type": "stream",
        "name": name,
        "text": text_to_lines(text),
    }));
}

fn output_thumb(mime: &str, val: &Value) -> Option<(Rc<Thumb>, Vec<u8>)> {
    if mime == "image/svg+xml" {
        let svg = value_to_text(val);
        let bytes = svg.into_bytes();
        let thumb = Thumb::read_svg(&bytes, 720.0)?;
        return Some((thumb, bytes));
    }
    let b64 = val
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| value_to_text(val));
    let clean: String = b64.chars().filter(|c| !c.is_whitespace()).collect();
    let bytes = STANDARD.decode(clean).ok()?;
    let thumb = Thumb::read(&bytes, 720.0)?;
    Some((thumb, bytes))
}

impl Desk {
    pub(super) fn ensure_notebook_state(&mut self, path: &str) {
        let Some((round, text, need_envs, home)) = self.document(path).and_then(|d| {
            if !is_notebook(&d.path) || !d.is_text() {
                return None;
            }
            let already = d
                .notebook
                .as_ref()
                .is_some_and(|n| n.parsed_round == d.round);
            if already {
                return None;
            }
            let need_envs = d.notebook.as_ref().is_none_or(|n| !n.envs_loaded);
            Some((d.round, d.text()?, need_envs, d.home.clone()))
        }) else {
            return;
        };
        if let Some(doc) = self.document_mut(path) {
            if let Some(prev) = doc.notebook.as_mut() {
                match parse_notebook(&text) {
                    Ok((cells, extra)) => {
                        prev.cells = cells;
                        prev.extra = extra;
                        prev.parse_error = None;
                    }
                    Err(e) => prev.parse_error = Some(e),
                }
                prev.parsed_round = round;
            } else {
                doc.notebook = Some(NotebookState::from_text(&text, round));
            }
        }
        if need_envs && home.host.is_none() {
            self.load_notebook_envs(path);
        }
        self.ensure_notebook_diagrams(path);
    }

    pub(super) fn ensure_notebook_diagrams(&mut self, path: &str) {
        let Some(cells) = self
            .document(path)
            .and_then(|d| d.notebook.as_ref())
            .map(|n| n.cells.clone())
        else {
            return;
        };
        let dark = self.theme.dark;
        let hex = |c: gugugaga_kit::theme::Rgba| {
            format!("#{:02x}{:02x}{:02x}", c.rgb.0, c.rgb.1, c.rgb.2)
        };
        let (bg, fg, muted, border, surface, accent) = (
            hex(self.theme.editor),
            hex(self.theme.foreground),
            hex(self.theme.muted_foreground),
            hex(self.theme.border),
            hex(self.theme.card),
            hex(self.theme.info),
        );
        let mut pending: Vec<(String, String)> = Vec::new();
        for cell in cells {
            if cell.kind != CellKind::Markdown {
                continue;
            }
            for block in markdown::parse(&cell.source) {
                match block {
                    markdown::Block::Code { language, text }
                        if language.eq_ignore_ascii_case("mermaid") =>
                    {
                        pending.push(("mermaid".into(), text));
                    }
                    markdown::Block::Math(tex) => {
                        pending.push(("katex".into(), tex));
                    }
                    _ => {}
                }
            }
        }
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
                "maxWidth": 720,
            });
            self.client
                .ask("markdown:renderDiagram", vec![req], move |desk, answer| {
                    let entry = match answer {
                        Ok(val) if val["ok"] == true => {
                            let bytes = val["png"]
                                .as_str()
                                .and_then(|s| STANDARD.decode(s).ok())
                                .unwrap_or_default();
                            match Thumb::read(&bytes, 720.0) {
                                Some(thumb) => DiagramEntry::Ready(thumb, bytes),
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

    pub(in crate::desk) fn load_notebook_envs(&mut self, path: &str) {
        let Some(root) = self.document(path).map(|d| d.home.folder.clone()) else {
            return;
        };
        let owned = path.to_owned();
        self.client.ask(
            "notebook:listPythonEnvironments",
            vec![json!({ "filePath": path, "rootPath": root, "runWorkspaceInterpreters": true })],
            move |desk, res| {
                let Ok(val) = res else { return };
                let envs: Vec<PythonEnv> = val["environments"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|it| {
                        Some(PythonEnv {
                            path: it["path"].as_str()?.to_owned(),
                            label: it["label"]
                                .as_str()
                                .unwrap_or_else(|| it["path"].as_str().unwrap_or_default())
                                .to_owned(),
                            has_ipykernel: it["hasIpykernel"] == true,
                        })
                    })
                    .collect();
                if let Some(nb) = desk.document_mut(&owned).and_then(|d| d.notebook.as_mut()) {
                    nb.envs_loaded = true;
                    if nb.python.is_none() {
                        nb.python = envs
                            .iter()
                            .find(|e| e.has_ipykernel)
                            .or_else(|| envs.first())
                            .map(|e| e.path.clone());
                    }
                    nb.envs = envs;
                }
            },
        );
    }

    fn sync_notebook_to_document(&mut self, path: &str) {
        let Some(text) = self.document(path).and_then(|d| {
            let nb = d.notebook.as_ref()?;
            Some(serialize_notebook(&nb.cells, &nb.extra))
        }) else {
            return;
        };
        if let Some(doc) = self.document_mut(path) {
            match &doc.content {
                Content::Editor(editor) => editor.renew(&text),
                Content::Text(_) => doc.content = Content::Text(text.clone()),
                _ => return,
            }
            doc.round += 1;
            doc.unsaved = crate::backend::signature(&text) != doc.clean;
            if let Some(nb) = doc.notebook.as_mut() {
                nb.parsed_round = doc.round;
            }
        }
    }

    pub(in crate::desk) fn set_notebook_mode(&mut self, path: &str, mode: NbMode) {
        if mode == NbMode::Notebook {
            self.ensure_notebook_state(path);
        }
        if let Some(doc) = self.document_mut(path) {
            if let Some(nb) = doc.notebook.as_mut() {
                nb.mode = mode;
            }
            doc.reads = mode == NbMode::Notebook;
        }
        if mode == NbMode::Source {
            self.ready(path);
        }
        self.want_keys();
    }

    pub(super) fn shutdown_notebook_kernel(&mut self, path: &str) {
        let had = self
            .document(path)
            .and_then(|d| d.notebook.as_ref())
            .is_some_and(|n| {
                matches!(
                    n.kernel,
                    KernelStatus::Starting | KernelStatus::Idle | KernelStatus::Running
                )
            });
        if had {
            self.client
                .tell("notebook:shutdownKernel", json!({ "filePath": path }));
        }
        if let Some(nb) = self.document_mut(path).and_then(|d| d.notebook.as_mut()) {
            nb.kernel = KernelStatus::Stopped;
            nb.running_cell = None;
            nb.run_queue.clear();
        }
    }

    pub(in crate::desk) fn start_notebook_kernel(&mut self, path: &str, then_run: Vec<usize>) {
        let python = self
            .document(path)
            .and_then(|d| d.notebook.as_ref())
            .and_then(|n| n.python.clone())
            .unwrap_or_else(|| "python3".into());
        if let Some(nb) = self.document_mut(path).and_then(|d| d.notebook.as_mut()) {
            nb.kernel = KernelStatus::Starting;
            nb.run_queue = then_run;
        }
        let owned = path.to_owned();
        self.client.ask(
            "notebook:startKernel",
            vec![json!({ "filePath": path, "python": python })],
            move |desk, res| {
                let mut next_cell = None;
                if let Some(nb) = desk.document_mut(&owned).and_then(|d| d.notebook.as_mut()) {
                    match res {
                        Ok(val) if val["status"] == "ready" => {
                            nb.kernel = KernelStatus::Idle;
                            if !nb.run_queue.is_empty() {
                                next_cell = Some(nb.run_queue.remove(0));
                            }
                        }
                        Ok(val) if val["status"] == "missing-ipykernel" => {
                            nb.kernel = KernelStatus::MissingIpykernel {
                                externally_managed: val["externallyManaged"] == true,
                            };
                            nb.run_queue.clear();
                        }
                        Ok(val) => {
                            nb.kernel = KernelStatus::Error(
                                val["detail"]
                                    .as_str()
                                    .unwrap_or("Kernel failed to start")
                                    .to_owned(),
                            );
                            nb.run_queue.clear();
                        }
                        Err(err) => {
                            nb.kernel = KernelStatus::Error(err);
                            nb.run_queue.clear();
                        }
                    }
                }
                if let Some(idx) = next_cell {
                    desk.execute_notebook_cell(&owned, idx);
                }
            },
        );
    }

    pub(in crate::desk) fn execute_notebook_cell(&mut self, path: &str, idx: usize) {
        let Some((status, code_opt)) = self.document(path).and_then(|d| {
            let nb = d.notebook.as_ref()?;
            let cell = nb.cells.get(idx)?;
            if cell.kind != CellKind::Code {
                return None;
            }
            Some((nb.kernel.clone(), Some(cell.source.clone())))
        }) else {
            return;
        };
        let Some(code_str) = code_opt else { return };
        match status {
            KernelStatus::Idle => {
                if let Some(nb) = self.document_mut(path).and_then(|d| d.notebook.as_mut()) {
                    nb.kernel = KernelStatus::Running;
                    nb.running_cell = Some(idx);
                    if let Some(cell) = nb.cells.get_mut(idx) {
                        cell.outputs.clear();
                    }
                }
                self.client.tell(
                    "notebook:execute",
                    json!({ "filePath": path, "code": code_str }),
                );
            }
            KernelStatus::Running => {
                if let Some(nb) = self.document_mut(path).and_then(|d| d.notebook.as_mut()) {
                    if !nb.run_queue.contains(&idx) {
                        nb.run_queue.push(idx);
                    }
                }
            }
            _ => self.start_notebook_kernel(path, vec![idx]),
        }
    }

    pub(in crate::desk) fn run_all_notebook_cells(&mut self, path: &str) {
        let indices: Vec<usize> = self
            .document(path)
            .and_then(|d| d.notebook.as_ref())
            .map(|nb| {
                nb.cells
                    .iter()
                    .enumerate()
                    .filter_map(|(i, c)| (c.kind == CellKind::Code).then_some(i))
                    .collect()
            })
            .unwrap_or_default();
        if indices.is_empty() {
            return;
        }
        let first = indices[0];
        let rest = indices[1..].to_vec();
        let is_idle = self
            .document(path)
            .and_then(|d| d.notebook.as_ref())
            .is_some_and(|n| n.kernel == KernelStatus::Idle);
        if is_idle {
            if let Some(nb) = self.document_mut(path).and_then(|d| d.notebook.as_mut()) {
                nb.run_queue = rest;
            }
            self.execute_notebook_cell(path, first);
        } else {
            self.start_notebook_kernel(path, indices);
        }
    }

    pub(in crate::desk) fn interrupt_notebook(&mut self, path: &str) {
        if let Some(nb) = self.document_mut(path).and_then(|d| d.notebook.as_mut()) {
            nb.run_queue.clear();
        }
        self.client
            .tell("notebook:interrupt", json!({ "filePath": path }));
    }

    pub(in crate::desk) fn restart_notebook(&mut self, path: &str) {
        self.shutdown_notebook_kernel(path);
        self.start_notebook_kernel(path, Vec::new());
    }

    pub(in crate::desk) fn install_notebook_ipykernel(&mut self, path: &str) {
        let Some(python) = self
            .document(path)
            .and_then(|d| d.notebook.as_ref())
            .and_then(|n| n.python.clone())
        else {
            return;
        };
        if let Some(nb) = self.document_mut(path).and_then(|d| d.notebook.as_mut()) {
            nb.busy_install = true;
        }
        let owned = path.to_owned();
        self.client.ask(
            "notebook:installIpykernel",
            vec![json!({ "python": python })],
            move |desk, res| {
                let mut retry = false;
                if let Some(nb) = desk.document_mut(&owned).and_then(|d| d.notebook.as_mut()) {
                    nb.busy_install = false;
                    match res {
                        Ok(val) if val["ok"] == true => {
                            retry = true;
                            desk.tell(
                                desk.say("已安装 ipykernel", "Installed ipykernel")
                                    .to_owned(),
                                None,
                            );
                        }
                        Ok(val) => {
                            desk.complain(
                                val["detail"]
                                    .as_str()
                                    .unwrap_or("pip install failed")
                                    .to_owned(),
                            );
                        }
                        Err(e) => desk.complain(e),
                    }
                }
                if retry {
                    desk.start_notebook_kernel(&owned, Vec::new());
                }
            },
        );
    }

    pub(in crate::desk) fn create_notebook_venv(&mut self, path: &str) {
        let Some((root, python)) = self.document(path).and_then(|d| {
            let nb = d.notebook.as_ref()?;
            Some((d.home.folder.clone(), nb.python.clone()?))
        }) else {
            return;
        };
        if let Some(nb) = self.document_mut(path).and_then(|d| d.notebook.as_mut()) {
            nb.busy_install = true;
        }
        let owned = path.to_owned();
        self.client.ask(
            "notebook:createVenv",
            vec![json!({ "filePath": path, "rootPath": root, "python": python })],
            move |desk, res| {
                let mut picked = None;
                if let Some(nb) = desk.document_mut(&owned).and_then(|d| d.notebook.as_mut()) {
                    nb.busy_install = false;
                    match res {
                        Ok(val) if val["ok"] == true => {
                            if let Some(py) = val["python"].as_str() {
                                nb.python = Some(py.to_owned());
                                picked = Some(py.to_owned());
                            }
                        }
                        Ok(val) => desk.complain(
                            val["detail"]
                                .as_str()
                                .unwrap_or("Failed to create .venv")
                                .to_owned(),
                        ),
                        Err(e) => desk.complain(e),
                    }
                }
                if picked.is_some() {
                    desk.load_notebook_envs(&owned);
                    desk.start_notebook_kernel(&owned, Vec::new());
                }
            },
        );
    }

    pub(in crate::desk) fn open_custom_python_dialog(&mut self, path: &str) {
        let owned = path.to_owned();
        let mut dialog = Dialog::new(
            self.say("指定 Python 解释器路径", "Custom Python Interpreter Path"),
            self.say("使用", "Use"),
            move |desk, value| {
                let trimmed = value.trim().to_owned();
                desk.close_dialog();
                if trimmed.is_empty() {
                    return;
                }
                let p = owned.clone();
                desk.client.ask(
                    "notebook:describePython",
                    vec![json!({ "path": trimmed })],
                    move |desk, res| {
                        let Ok(val) = res else { return };
                        if val.is_null() {
                            return desk.complain(desk.say(
                                "不是有效的 Python 解释器",
                                "Not a valid Python interpreter",
                            ));
                        }
                        if let Some(nb) = desk.document_mut(&p).and_then(|d| d.notebook.as_mut()) {
                            let env = PythonEnv {
                                path: val["path"].as_str().unwrap_or(&trimmed).to_owned(),
                                label: val["label"].as_str().unwrap_or(&trimmed).to_owned(),
                                has_ipykernel: val["hasIpykernel"] == true,
                            };
                            nb.python = Some(env.path.clone());
                            if !nb.envs.iter().any(|e| e.path == env.path) {
                                nb.envs.push(env);
                            }
                        }
                    },
                );
            },
        );
        dialog.field = Some(("/path/to/python3".into(), String::new()));
        dialog.required = true;
        self.open_dialog(dialog);
    }

    pub(in crate::desk) fn hear_notebook_frame(&mut self, news: &Value) {
        let Some(path) = news["filePath"].as_str().map(str::to_owned) else {
            return;
        };
        let frame = &news["frame"];
        let kind = frame["type"].as_str().unwrap_or_default();
        let mut sync = false;
        let mut next_cell = None;
        if let Some(nb) = self.document_mut(&path).and_then(|d| d.notebook.as_mut()) {
            let active = nb.running_cell;
            match kind {
                "stream" => {
                    if let Some(idx) = active.filter(|&i| i < nb.cells.len()) {
                        let name = frame["content"]["name"].as_str().unwrap_or("stdout");
                        let text = value_to_text(&frame["content"]["text"]);
                        append_stream_output(&mut nb.cells[idx].outputs, name, &text);
                        sync = true;
                    }
                }
                "execute_result" | "display_data" => {
                    if let Some(idx) = active.filter(|&i| i < nb.cells.len()) {
                        let mut out = frame["content"].clone();
                        out["output_type"] = json!(kind);
                        nb.cells[idx].outputs.push(out);
                        sync = true;
                    }
                }
                "update_display_data" => {
                    if let Some(idx) = active.filter(|&i| i < nb.cells.len()) {
                        let mut out = frame["content"].clone();
                        out["output_type"] = json!("display_data");
                        nb.cells[idx].outputs.push(out);
                        sync = true;
                    }
                }
                "clear_output" => {
                    if let Some(idx) = active.filter(|&i| i < nb.cells.len()) {
                        nb.cells[idx].outputs.clear();
                        sync = true;
                    }
                }
                "error" => {
                    if let Some(idx) = active.filter(|&i| i < nb.cells.len()) {
                        let mut out = frame["content"].clone();
                        out["output_type"] = json!("error");
                        nb.cells[idx].outputs.push(out);
                        sync = true;
                    }
                }
                "done" => {
                    if let Some(idx) = active.filter(|&i| i < nb.cells.len()) {
                        if let Some(count) = frame["execution_count"].as_u64() {
                            nb.cells[idx].execution_count = Some(count);
                        }
                    }
                    nb.running_cell = None;
                    nb.kernel = KernelStatus::Idle;
                    sync = true;
                    if !nb.run_queue.is_empty() {
                        next_cell = Some(nb.run_queue.remove(0));
                    }
                }
                "exit" => {
                    let detail = frame["detail"].as_str().unwrap_or_default().to_owned();
                    nb.running_cell = None;
                    nb.run_queue.clear();
                    nb.kernel = if detail.is_empty() {
                        KernelStatus::Stopped
                    } else {
                        KernelStatus::Error(detail)
                    };
                }
                _ => {}
            }
        }
        if sync {
            self.sync_notebook_to_document(&path);
        }
        if let Some(idx) = next_cell {
            self.execute_notebook_cell(&path, idx);
        }
    }

    pub(in crate::desk) fn nb_add_cell(&mut self, path: &str, kind: CellKind) {
        if let Some(nb) = self.document_mut(path).and_then(|d| d.notebook.as_mut()) {
            let at = nb
                .selected
                .map_or(nb.cells.len(), |i| (i + 1).min(nb.cells.len()));
            nb.cells.insert(
                at,
                NbCell {
                    kind,
                    source: String::new(),
                    execution_count: None,
                    outputs: Vec::new(),
                    extra: Map::new(),
                    editing: true,
                },
            );
            nb.selected = Some(at);
        }
        self.sync_notebook_to_document(path);
    }

    pub(in crate::desk) fn nb_delete_cell(&mut self, path: &str, idx: usize) {
        if let Some(nb) = self.document_mut(path).and_then(|d| d.notebook.as_mut()) {
            if idx < nb.cells.len() {
                nb.cells.remove(idx);
                nb.selected = None;
            }
        }
        self.sync_notebook_to_document(path);
    }

    pub(in crate::desk) fn nb_move_cell(&mut self, path: &str, idx: usize, delta: isize) {
        if let Some(nb) = self.document_mut(path).and_then(|d| d.notebook.as_mut()) {
            let next = idx as isize + delta;
            if next >= 0 && (next as usize) < nb.cells.len() {
                nb.cells.swap(idx, next as usize);
                nb.selected = Some(next as usize);
            }
        }
        self.sync_notebook_to_document(path);
    }

    pub(in crate::desk) fn nb_toggle_cell_kind(&mut self, path: &str, idx: usize) {
        if let Some(cell) = self
            .document_mut(path)
            .and_then(|d| d.notebook.as_mut())
            .and_then(|n| n.cells.get_mut(idx))
        {
            cell.kind = match cell.kind {
                CellKind::Code => CellKind::Markdown,
                CellKind::Markdown => CellKind::Raw,
                CellKind::Raw => CellKind::Code,
            };
        }
        self.sync_notebook_to_document(path);
    }

    pub(in crate::desk) fn nb_clear_outputs(&mut self, path: &str) {
        if let Some(nb) = self.document_mut(path).and_then(|d| d.notebook.as_mut()) {
            for cell in &mut nb.cells {
                cell.outputs.clear();
                cell.execution_count = None;
            }
        }
        self.sync_notebook_to_document(path);
    }

    pub(in crate::desk) fn nb_set_cell_editing(&mut self, path: &str, idx: usize, editing: bool) {
        if let Some(nb) = self.document_mut(path).and_then(|d| d.notebook.as_mut()) {
            nb.selected = Some(idx);
            if let Some(cell) = nb.cells.get_mut(idx) {
                cell.editing = editing;
            }
        }
    }

    pub(in crate::desk) fn nb_edit_cell_source(&mut self, path: &str, idx: usize, source: String) {
        if let Some(cell) = self
            .document_mut(path)
            .and_then(|d| d.notebook.as_mut())
            .and_then(|n| n.cells.get_mut(idx))
        {
            cell.source = source;
        }
        self.sync_notebook_to_document(path);
    }

    pub(super) fn notebook_view(&self, doc: &Document, across: f64) -> Element {
        let Some(nb) = doc.notebook.as_ref() else {
            return space();
        };
        let theme = &self.theme;
        let path = doc.path.clone();
        if let Some(err) = &nb.parse_error {
            return column([
                words(
                    self.say("无法解析此 Notebook", "Unable to parse notebook"),
                    14.0,
                    theme.foreground,
                )
                .medium(),
                words(err, 12.0, theme.muted_foreground).lines(4),
            ])
            .gap(8.0)
            .align(Align::Center)
            .justify(Align::Center)
            .background(theme.editor);
        }

        // Kernel status badge
        let (status_label, status_color) = match &nb.kernel {
            KernelStatus::Stopped => (self.say("未启动", "Stopped"), theme.muted_foreground),
            KernelStatus::Starting => (self.say("启动中…", "Starting…"), theme.warning),
            KernelStatus::Idle => (self.say("空闲", "Idle"), theme.git_added),
            KernelStatus::Running => (self.say("运行中…", "Running…"), theme.info),
            KernelStatus::MissingIpykernel { .. } => (
                self.say("缺少 ipykernel", "Missing ipykernel"),
                theme.warning,
            ),
            KernelStatus::Error(_) => (self.say("内核错误", "Kernel Error"), theme.destructive),
        };

        let active_py_label = nb
            .python
            .as_deref()
            .and_then(|p| {
                nb.envs
                    .iter()
                    .find(|e| e.path == p)
                    .map(|e| e.label.as_str())
                    .or(Some(p))
            })
            .unwrap_or(self.say("选择 Python…", "Select Python…"))
            .to_owned();
        let envs_menu = nb.envs.clone();
        let p_py = path.clone();
        let custom_label = self.say("指定路径…", "Custom Path…");
        let py_btn = row([
            icon(
                "chevron.left.forwardslash.chevron.right",
                11.0,
                theme.muted_foreground,
            ),
            words(active_py_label, 11.5, theme.foreground).shrink(),
            icon("chevron.down", 9.0, theme.muted_foreground),
        ])
        .name("nb-python-picker")
        .gap(5.0)
        .height(22.0)
        .pad_x(8.0)
        .max_width(240.0)
        .radius(5.0)
        .border(theme.border)
        .background(theme.card)
        .hover(theme.accent)
        .opens(menu(move |_| {
            let mut items = Vec::new();
            for env in &envs_menu {
                let p = p_py.clone();
                let py = env.path.clone();
                items.push(
                    item(&env.label, move |desk: &mut Self| {
                        if let Some(n) = desk.document_mut(&p).and_then(|d| d.notebook.as_mut()) {
                            n.python = Some(py.clone());
                        }
                    })
                    .into(),
                );
            }
            let p_custom = p_py.clone();
            items.push(
                item(custom_label, move |desk: &mut Self| {
                    desk.open_custom_python_dialog(&p_custom);
                })
                .into(),
            );
            items
        }));

        let p_run_all = path.clone();
        let p_int = path.clone();
        let p_restart = path.clone();
        let p_clear = path.clone();
        let p_add_code = path.clone();
        let p_add_md = path.clone();
        let toolbar = row([
            row([
                row([]).size(7.0, 7.0).radius(3.5).background(status_color),
                words(status_label, 11.5, theme.foreground).medium(),
            ])
            .name("nb-status")
            .gap(5.0),
            py_btn,
            upright_line(theme.border).height(14.0),
            button(
                theme,
                self.say("全部运行", "Run All"),
                BtnKind::Primary,
                on(move |desk: &mut Self| desk.run_all_notebook_cells(&p_run_all)),
            )
            .height(22.0),
            button(
                theme,
                self.say("中断", "Interrupt"),
                BtnKind::Secondary,
                on(move |desk: &mut Self| desk.interrupt_notebook(&p_int)),
            )
            .height(22.0),
            button(
                theme,
                self.say("重启", "Restart"),
                BtnKind::Secondary,
                on(move |desk: &mut Self| desk.restart_notebook(&p_restart)),
            )
            .height(22.0),
            button(
                theme,
                self.say("清除输出", "Clear"),
                BtnKind::Secondary,
                on(move |desk: &mut Self| desk.nb_clear_outputs(&p_clear)),
            )
            .height(22.0),
            space(),
            button(
                theme,
                self.say("+ 代码", "+ Code"),
                BtnKind::Secondary,
                on(move |desk: &mut Self| desk.nb_add_cell(&p_add_code, CellKind::Code)),
            )
            .height(22.0),
            button(
                theme,
                self.say("+ Markdown", "+ Markdown"),
                BtnKind::Secondary,
                on(move |desk: &mut Self| desk.nb_add_cell(&p_add_md, CellKind::Markdown)),
            )
            .height(22.0),
        ])
        .name("notebook-bar")
        .gap(6.0)
        .height(36.0)
        .pad_x(10.0)
        .background(theme.sidebar);

        let mut parts = vec![toolbar, line(theme.border)];

        if let KernelStatus::MissingIpykernel { externally_managed } = &nb.kernel {
            let p_inst = path.clone();
            let p_venv = path.clone();
            let mut banner_parts = vec![
                icon("exclamationmark.triangle", 13.0, theme.warning),
                words(
                    self.say(
                        "当前 Python 缺少 ipykernel / jupyter_client，无法运行代码单元格。",
                        "This Python environment is missing ipykernel / jupyter_client.",
                    ),
                    12.0,
                    theme.foreground,
                )
                .grow(),
            ];
            if !externally_managed {
                banner_parts.push(
                    button(
                        theme,
                        self.say("安装 ipykernel", "Install ipykernel"),
                        BtnKind::Primary,
                        on(move |desk: &mut Self| desk.install_notebook_ipykernel(&p_inst)),
                    )
                    .height(22.0),
                );
            }
            banner_parts.push(
                button(
                    theme,
                    self.say("创建 .venv", "Create .venv"),
                    BtnKind::Secondary,
                    on(move |desk: &mut Self| desk.create_notebook_venv(&p_venv)),
                )
                .height(22.0),
            );
            parts.push(
                row(banner_parts)
                    .name("nb-missing-banner")
                    .gap(8.0)
                    .pad(6.0, 12.0, 6.0, 12.0)
                    .background(theme.warning.alpha(0.12)),
            );
            parts.push(line(theme.border));
        } else if let KernelStatus::Error(err) = &nb.kernel {
            parts.push(
                row([
                    icon("xmark.circle", 13.0, theme.destructive),
                    words(err, 11.5, theme.destructive).lines(2).grow(),
                ])
                .name("nb-error-banner")
                .gap(8.0)
                .pad(6.0, 12.0, 6.0, 12.0)
                .background(theme.destructive.alpha(0.1)),
            );
            parts.push(line(theme.border));
        }

        let lang = nb.kernel_language();
        let max_w = (across - 48.0).clamp(320.0, 920.0);
        let dark = theme.dark;
        let mut cell_elems = Vec::with_capacity(nb.cells.len());
        for (idx, cell) in nb.cells.iter().enumerate() {
            let selected = nb.selected == Some(idx);
            let running = nb.running_cell == Some(idx);
            let p_sel = path.clone();
            let p_run = path.clone();
            let p_up = path.clone();
            let p_dn = path.clone();
            let p_sw = path.clone();
            let p_del = path.clone();
            let p_edit = path.clone();

            let label = match cell.kind {
                CellKind::Code => {
                    let count = if running {
                        "*".into()
                    } else {
                        cell.execution_count
                            .map_or_else(|| " ".into(), |n| format!("{n}"))
                    };
                    format!("In [{count}]:")
                }
                CellKind::Markdown => "MD".into(),
                CellKind::Raw => "RAW".into(),
            };
            let mut action_parts = Vec::new();
            if cell.kind == CellKind::Code {
                action_parts.push(
                    row([icon("play.fill", 10.0, theme.info)])
                        .name(format!("nb-run-{idx}"))
                        .hint(self.say("运行 (⇧↩)", "Run (⇧↩)"))
                        .size(22.0, 20.0)
                        .radius(4.0)
                        .justify(Align::Center)
                        .hover(theme.accent)
                        .on_click(on(move |desk: &mut Self| {
                            desk.execute_notebook_cell(&p_run, idx)
                        })),
                );
            }
            let editing_now = cell.editing;
            action_parts.push(
                row([words(
                    if editing_now {
                        self.say("完成", "Done")
                    } else {
                        self.say("编辑", "Edit")
                    },
                    11.0,
                    theme.muted_foreground,
                )])
                .name(format!("nb-edit-{idx}"))
                .height(20.0)
                .pad_x(6.0)
                .radius(4.0)
                .hover(theme.accent)
                .on_click(on(move |desk: &mut Self| {
                    desk.nb_set_cell_editing(&p_edit, idx, !editing_now);
                })),
            );
            action_parts.push(
                row([icon("arrow.up", 10.0, theme.muted_foreground)])
                    .size(20.0, 20.0)
                    .radius(4.0)
                    .justify(Align::Center)
                    .hover(theme.accent)
                    .on_click(on(move |desk: &mut Self| desk.nb_move_cell(&p_up, idx, -1))),
            );
            action_parts.push(
                row([icon("arrow.down", 10.0, theme.muted_foreground)])
                    .size(20.0, 20.0)
                    .radius(4.0)
                    .justify(Align::Center)
                    .hover(theme.accent)
                    .on_click(on(move |desk: &mut Self| desk.nb_move_cell(&p_dn, idx, 1))),
            );
            action_parts.push(
                row([icon(
                    "arrow.triangle.2.circlepath",
                    10.0,
                    theme.muted_foreground,
                )])
                .size(20.0, 20.0)
                .radius(4.0)
                .justify(Align::Center)
                .hover(theme.accent)
                .on_click(on(move |desk: &mut Self| {
                    desk.nb_toggle_cell_kind(&p_sw, idx)
                })),
            );
            action_parts.push(
                row([icon("trash", 10.0, theme.muted_foreground)])
                    .size(20.0, 20.0)
                    .radius(4.0)
                    .justify(Align::Center)
                    .hover(theme.accent)
                    .on_click(on(move |desk: &mut Self| desk.nb_delete_cell(&p_del, idx))),
            );

            let head = row([
                words(
                    label,
                    11.0,
                    if running {
                        theme.info
                    } else {
                        theme.muted_foreground
                    },
                )
                .mono()
                .medium()
                .width(72.0),
                space(),
                row(action_parts).gap(3.0),
            ])
            .height(26.0)
            .pad_x(8.0)
            .background(theme.muted.alpha(0.35));

            let body = if cell.editing {
                let p_src = path.clone();
                let p_run_key = path.clone();
                let ed_field = gugugaga_kit::element::Field {
                    value: cell.source.clone(),
                    placeholder: self.say("输入单元格内容…", "Cell content…").into(),
                    size: 12.5,
                    mono: cell.kind != CellKind::Markdown,
                    color: theme.foreground,
                    soft: theme.muted_foreground,
                    secret: false,
                    enabled: true,
                    multiline: true,
                    spellcheck: false,
                    focused: false,
                    changed: None,
                    edited: Some(hears(move |desk: &mut Self, (text, _): (String, usize)| {
                        desk.nb_edit_cell_source(&p_src, idx, text);
                    })),
                    key: Some(Rc::new(move |k| {
                        if matches!(k, Key::Enter { shift: true, .. }) {
                            let p = p_run_key.clone();
                            crate::desk::enter(move |desk| desk.execute_notebook_cell(&p, idx));
                            return true;
                        }
                        false
                    })),
                    pasted: None,
                    blurred: None,
                    caret: None,
                    chosen: None,
                    enter_mode: Some("shift-enter"),
                };
                column([field(ed_field)
                    .name(format!("nb-input-{idx}"))
                    .min_height(48.0)])
                .padding(10.0)
                .background(theme.editor)
            } else {
                match cell.kind {
                    CellKind::Markdown => {
                        let blocks = pieces(markdown::parse(&cell.source));
                        let follow = hears(|desk: &mut Self, url: String| desk.open_url(&url));
                        let copy_hint = self.say("复制代码", "Copy code");
                        let more = |c: usize| format!("{c} lines");
                        let find = |_: &str| None;
                        let diagram = |kind: &str, src: &str| match self.md.diagrams.get(&(
                            kind.to_owned(),
                            src.to_owned(),
                            dark,
                        )) {
                            Some(DiagramEntry::Ready(pic, _)) => {
                                DiagramState::Ready(Rc::clone(pic), on(|_| {}))
                            }
                            Some(DiagramEntry::Failed(e)) => DiagramState::Failed(e.clone()),
                            _ => DiagramState::Loading,
                        };
                        let prose = Prose {
                            theme,
                            size: 13.5,
                            follow,
                            copy: Rc::new(|s: String| gugugaga_kit::clipboard::write(&s)),
                            copy_hint,
                            more: &more,
                            picture: &find,
                            diagram: Some(&diagram),
                            toggle_task: None,
                            offer: None,
                            menu: None,
                        };
                        let style = ProseStyle {
                            max_width: max_w - 40.0,
                            ..Default::default()
                        };
                        let rendered: Vec<Element> = blocks
                            .iter()
                            .map(|b| prose.block_with(b, true, None, &style, None))
                            .collect();
                        column(rendered).gap(6.0).padding(12.0)
                    }
                    CellKind::Code => {
                        let sp = code::spans(&cell.source, &lang, &theme.ink);
                        column([spans(sp, 12.5, theme.foreground).mono().lines(0)])
                            .padding(10.0)
                            .background(theme.editor)
                    }
                    CellKind::Raw => column([words(&cell.source, 12.5, theme.muted_foreground)
                        .mono()
                        .lines(0)])
                    .padding(10.0)
                    .background(theme.editor),
                }
            };

            let mut card_parts = vec![head, line(theme.border.alpha(0.6)), body];
            if !cell.outputs.is_empty() {
                card_parts.push(line(theme.border.alpha(0.6)));
                card_parts.push(self.render_nb_outputs(idx, &cell.outputs, max_w - 28.0));
            }
            let card = column(card_parts)
                .key(format!("nb-cell-{idx}"))
                .name(format!("nb-cell-{idx}"))
                .radius(8.0)
                .clip()
                .border(if selected { theme.info } else { theme.border })
                .background(theme.card)
                .on_click(on(move |desk: &mut Self| {
                    if let Some(n) = desk.document_mut(&p_sel).and_then(|d| d.notebook.as_mut()) {
                        n.selected = Some(idx);
                    }
                }));
            cell_elems.push(card);
        }

        let inner = column(cell_elems)
            .gap(10.0)
            .width(max_w)
            .pad(14.0, 0.0, 24.0, 0.0);
        parts.push(
            scroll([row([inner]).justify(Align::Center)])
                .name("notebook-cells")
                .grow(),
        );
        column(parts).background(theme.editor)
    }

    fn render_nb_outputs(&self, cell_idx: usize, outputs: &[Value], max_w: f64) -> Element {
        let theme = &self.theme;
        let mut rows = Vec::with_capacity(outputs.len());
        for (oi, out) in outputs.iter().enumerate() {
            match out["output_type"].as_str().unwrap_or_default() {
                "stream" => {
                    let is_err = out["name"] == "stderr";
                    let text = strip_ansi(&value_to_text(&out["text"]));
                    rows.push(
                        column([words(
                            text,
                            12.0,
                            if is_err {
                                theme.warning
                            } else {
                                theme.foreground
                            },
                        )
                        .mono()
                        .lines(0)])
                        .pad(6.0, 10.0, 6.0, 10.0)
                        .background(if is_err {
                            theme.warning.alpha(0.08)
                        } else {
                            theme.muted.alpha(0.2)
                        }),
                    );
                }
                "error" => {
                    let ename = out["ename"].as_str().unwrap_or("Error");
                    let evalue = out["evalue"].as_str().unwrap_or_default();
                    let tb = out["traceback"]
                        .as_array()
                        .map(|arr| {
                            arr.iter()
                                .filter_map(Value::as_str)
                                .collect::<Vec<_>>()
                                .join("\n")
                        })
                        .unwrap_or_default();
                    let full = if tb.is_empty() {
                        format!("{ename}: {evalue}")
                    } else {
                        strip_ansi(&tb)
                    };
                    rows.push(
                        column([words(full, 12.0, theme.destructive).mono().lines(0)])
                            .pad(8.0, 10.0, 8.0, 10.0)
                            .background(theme.destructive.alpha(0.1)),
                    );
                }
                "execute_result" | "display_data" => {
                    let data = &out["data"];
                    let mut rendered = false;
                    for mime in ["image/png", "image/jpeg", "image/svg+xml"] {
                        if let Some(val) = data.get(mime) {
                            if let Some((pic, bytes)) = output_thumb(mime, val) {
                                let ext = match mime {
                                    "image/jpeg" => "jpg",
                                    "image/svg+xml" => "svg",
                                    _ => "png",
                                };
                                let shown = thumb(pic, max_w.min(680.0), 480.0)
                                    .name(format!("nb-out-img-{cell_idx}-{oi}"))
                                    .on_click(on(move |desk: &mut Self| {
                                        let p = std::env::temp_dir()
                                            .join(format!("gugugaga-nb-{cell_idx}-{oi}.{ext}"));
                                        if std::fs::write(&p, &bytes).is_ok() {
                                            let s = p.to_string_lossy().into_owned();
                                            desk.view_picture(&s, vec![s.clone()], None);
                                        }
                                    }));
                                rows.push(row([shown]).padding(8.0));
                                rendered = true;
                                break;
                            }
                        }
                    }
                    if !rendered {
                        if let Some(md_val) = data.get("text/markdown") {
                            let md_text = value_to_text(md_val);
                            let blocks = pieces(markdown::parse(&md_text));
                            let follow = hears(|desk: &mut Self, url: String| desk.open_url(&url));
                            let more = |c: usize| format!("{c} lines");
                            let find = |_: &str| None;
                            let prose = Prose {
                                theme,
                                size: 13.0,
                                follow,
                                copy: Rc::new(|s: String| gugugaga_kit::clipboard::write(&s)),
                                copy_hint: "Copy",
                                more: &more,
                                picture: &find,
                                diagram: None,
                                toggle_task: None,
                                offer: None,
                                menu: None,
                            };
                            let elems: Vec<Element> =
                                blocks.iter().map(|b| prose.block(b, true, None)).collect();
                            rows.push(column(elems).gap(4.0).padding(8.0));
                        } else if let Some(plain) = data.get("text/plain") {
                            let text = strip_ansi(&value_to_text(plain));
                            rows.push(
                                column([words(text, 12.0, theme.foreground).mono().lines(0)])
                                    .pad(6.0, 10.0, 6.0, 10.0)
                                    .background(theme.muted.alpha(0.2)),
                            );
                        }
                    }
                }
                _ => {}
            }
        }
        column(rows).gap(2.0).name(format!("nb-outputs-{cell_idx}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_nbformat_v4_preserving_extra_fields() {
        let raw = r##"{
  "cells": [
    {
      "cell_type": "code",
      "execution_count": 2,
      "id": "abc-123",
      "metadata": { "tags": ["demo"] },
      "outputs": [
        { "output_type": "stream", "name": "stdout", "text": ["hi\n"] }
      ],
      "source": ["print('hi')\n", "1 + 1"]
    },
    {
      "cell_type": "markdown",
      "id": "md-1",
      "metadata": {},
      "source": ["# Title"]
    }
  ],
  "metadata": { "kernelspec": { "language": "python", "name": "python3" } },
  "nbformat": 4,
  "nbformat_minor": 5
}"##;
        let (cells, extra) = parse_notebook(raw).unwrap();
        assert_eq!(cells.len(), 2);
        assert_eq!(cells[0].source, "print('hi')\n1 + 1");
        assert_eq!(cells[0].execution_count, Some(2));
        assert_eq!(cells[0].extra["id"], "abc-123");
        let back = serialize_notebook(&cells, &extra);
        let parsed: Value = serde_json::from_str(&back).unwrap();
        assert_eq!(parsed["metadata"]["kernelspec"]["name"], "python3");
        assert_eq!(parsed["cells"][0]["metadata"]["tags"][0], "demo");
        assert_eq!(parsed["cells"][0]["id"], "abc-123");
        assert_eq!(parsed["cells"][1]["cell_type"], "markdown");
        assert_eq!(strip_ansi("\u{1b}[31mError\u{1b}[0m"), "Error");
    }
}
