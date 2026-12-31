//! Interactive Native Multi-Dimensional Table (`多维表格`) View for `.mtable.json` files:
//! - Grid View & Kanban Board View with live disk persistence
//! - All 13 column types genuinely editable (Text, Number, Select, MultiSelect, Checkbox, Date,
//!   Person, Url, Email, Rating 1-5 stars, Progress 0-100%, Relation, Formula live evaluator)
//! - Add/Rename/Retype/Hide/Delete columns, Filter, Sort, Add/Delete rows, Lane switching
//! - Right-click cell/row -> Review-to-Agent Loop (Module 7.7).

use gugugaga_kit::element::*;
use gugugaga_kit::menu::Item;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;

use crate::backend::multitable::{
    cell_as_f64, cell_as_string, eval_formula, load_file, save_file, FieldType, MultiTableDoc,
    TableColumn, TableRow,
};
use crate::backend::now;
use crate::desk::parts::*;
use crate::desk::Desk;

pub fn is_multitable(path: &str) -> bool {
    path.to_ascii_lowercase().ends_with(".mtable.json")
}

#[derive(Default)]
pub struct MultiTableState {
    pub docs: HashMap<String, MultiTableDoc>,
    pub kanban_mode: HashMap<String, bool>,
    pub filter: HashMap<String, String>,
    pub sort: HashMap<String, (String, bool)>,
    /// Active inline cell editor: `(file_path, row_id, col_id, draft_text)`.
    pub editing: Option<(String, String, String, String)>,
}

impl Desk {
    /// Converts an open CSV/TSV file into a sibling `.mtable.json` Multi-Table database and opens it.
    pub(super) fn convert_csv_to_multitable(&mut self, csv_path: &str) {
        let req = json!({ "csvPath": csv_path });
        self.client
            .ask("multitable:convertCsv", vec![req], |desk, res| match res {
                Ok(v) => {
                    if let Some(fp) = v["filePath"].as_str() {
                        if let Ok(doc) = MultiTableDoc::from_json(&v["doc"]) {
                            desk.doc_stage.tables.docs.insert(fp.to_owned(), doc);
                        }
                        desk.open_document(fp, crate::desk::files::Opening::default());
                        let msg = desk
                            .say(
                                "已转换为持久化多维表格 (.mtable.json)",
                                "Converted to persistent Multi-Table (.mtable.json)",
                            )
                            .to_owned();
                        desk.tell(msg, None);
                    }
                }
                Err(e) => desk.complain(e),
            });
    }

    pub(super) fn ensure_multitable_loaded(&mut self, path: &str) {
        if !is_multitable(path) || self.doc_stage.tables.docs.contains_key(path) {
            return;
        }
        let doc = load_file(Path::new(path)).unwrap_or_default();
        self.doc_stage.tables.docs.insert(path.to_owned(), doc);
    }

    fn persist_multitable(&mut self, path: &str) {
        let Some(doc) = self.doc_stage.tables.docs.get(path).cloned() else {
            return;
        };
        let Ok(content) = serde_json::to_string_pretty(&doc.to_json()) else {
            return;
        };
        if let Some(home) = self
            .documents
            .iter()
            .find(|d| d.path == path)
            .map(|d| d.home.clone())
        {
            let req = home.about(json!({ "filePath": path, "content": content }));
            let p_done = path.to_owned();
            self.client
                .ask("fs:writeFile", vec![req], move |desk, res| {
                    if let Err(err) = res {
                        desk.complain(err);
                    } else {
                        desk.auto_snapshot_doc_version(&p_done);
                    }
                });
            return;
        }
        if let Err(err) = save_file(Path::new(path), &doc) {
            self.complain(err);
        }
    }

    pub(super) fn update_mtable_cell(
        &mut self,
        path: &str,
        row_id: &str,
        col_id: &str,
        val: Value,
    ) {
        self.ensure_multitable_loaded(path);
        if let Some(doc) = self.doc_stage.tables.docs.get_mut(path) {
            if let Some(r) = doc.rows.iter_mut().find(|r| r.id == row_id) {
                r.cells.insert(col_id.to_owned(), val);
            }
        }
        self.persist_multitable(path);
    }

    pub(super) fn commit_mtable_edit(&mut self) {
        let Some((path, row_id, col_id, draft)) = self.doc_stage.tables.editing.take() else {
            return;
        };
        let kind = self
            .doc_stage
            .tables
            .docs
            .get(&path)
            .and_then(|d| d.columns.iter().find(|c| c.id == col_id))
            .map(|c| c.kind)
            .unwrap_or(FieldType::Text);
        let val = match kind {
            FieldType::Number => draft
                .trim()
                .parse::<f64>()
                .map(|n| json!(n))
                .unwrap_or_else(|_| json!(draft)),
            FieldType::Progress => draft
                .trim()
                .trim_end_matches('%')
                .parse::<f64>()
                .map(|n| json!(n.clamp(0.0, 100.0)))
                .unwrap_or_else(|_| json!(0)),
            FieldType::Rating => draft
                .trim()
                .parse::<u8>()
                .map(|n| json!(n.min(5)))
                .unwrap_or_else(|_| json!(0)),
            FieldType::MultiSelect => {
                let tags: Vec<&str> = draft
                    .split([',', '，', ';'])
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect();
                json!(tags)
            }
            _ => json!(draft),
        };
        self.update_mtable_cell(&path, &row_id, &col_id, val);
    }

    pub(super) fn add_mtable_row(&mut self, path: &str) {
        self.ensure_multitable_loaded(path);
        if let Some(doc) = self.doc_stage.tables.docs.get_mut(path) {
            let mut cells = HashMap::new();
            for col in &doc.columns {
                let def = match col.kind {
                    FieldType::Checkbox => json!(false),
                    FieldType::Rating | FieldType::Progress | FieldType::Number => json!(0),
                    FieldType::MultiSelect => json!([]),
                    FieldType::Select => json!(col.options.first().cloned().unwrap_or_default()),
                    _ => json!(""),
                };
                cells.insert(col.id.clone(), def);
            }
            doc.rows.push(TableRow {
                id: format!("r{}", now()),
                cells,
            });
        }
        self.persist_multitable(path);
    }

    pub(super) fn add_mtable_column(&mut self, path: &str, kind: FieldType) {
        self.ensure_multitable_loaded(path);
        let label = kind.label(self.chinese).to_owned();
        let default_opts = if matches!(kind, FieldType::Select | FieldType::MultiSelect) {
            vec![
                self.say("待处理", "Todo").to_owned(),
                self.say("进行中", "Doing").to_owned(),
                self.say("已完成", "Done").to_owned(),
            ]
        } else {
            Vec::new()
        };
        if let Some(doc) = self.doc_stage.tables.docs.get_mut(path) {
            let n = doc.columns.len() + 1;
            let id = format!("c{n}_{}", now() % 10_000);
            let options = default_opts;
            let formula = if kind == FieldType::Formula {
                "COUNT()".into()
            } else {
                String::new()
            };
            if kind == FieldType::Select && doc.kanban_column.is_none() {
                doc.kanban_column = Some(id.clone());
            }
            doc.columns.push(TableColumn {
                id,
                name: format!("{label} {n}"),
                kind,
                options,
                formula,
                hidden: false,
            });
        }
        self.persist_multitable(path);
    }

    fn edit_mtable_column_dialog(&mut self, path: &str, col_id: &str, edit_formula: bool) {
        let Some(col) = self
            .doc_stage
            .tables
            .docs
            .get(path)
            .and_then(|d| d.columns.iter().find(|c| c.id == col_id))
            .cloned()
        else {
            return;
        };
        let (p, cid) = (path.to_owned(), col_id.to_owned());
        let (title, initial, ph) = if edit_formula {
            (
                self.say("编辑公式表达式", "Edit Formula Expression"),
                col.formula,
                self.say(
                    "支持 SUM(列) / AVG(列) / COUNT() / {列A} * {列B} / CONCAT(列A, 列B)",
                    "Supports SUM(col) / AVG(col) / COUNT() / {ColA} * {ColB}",
                ),
            )
        } else {
            (
                self.say("重命名列", "Rename Column"),
                col.name,
                self.say("输入新列名", "Column name"),
            )
        };
        let ok = self.say("保存", "Save");
        let mut dlg = Dialog::new(title, ok, move |desk, text| {
            desk.dialog = None;
            let trimmed = text.trim().to_owned();
            if let Some(doc) = desk.doc_stage.tables.docs.get_mut(&p) {
                if let Some(c) = doc.columns.iter_mut().find(|c| c.id == cid) {
                    if edit_formula {
                        c.formula = trimmed;
                    } else if !trimmed.is_empty() {
                        c.name = trimmed;
                    }
                }
            }
            desk.persist_multitable(&p);
        });
        dlg.field = Some((initial, ph.to_owned()));
        self.dialog = Some(dlg);
    }

    fn column_header_menu(&self, path: &str, col: &TableColumn) -> Vec<Item> {
        let (p1, c1) = (path.to_owned(), col.id.clone());
        let (p2, c2) = (path.to_owned(), col.id.clone());
        let (p3, c3) = (path.to_owned(), col.id.clone());
        let (p4, c4) = (path.to_owned(), col.id.clone());
        let (p5, c5) = (path.to_owned(), col.id.clone());
        let mut items: Vec<Item> = vec![
            item(self.say("升序排序", "Sort Ascending"), move |desk| {
                desk.doc_stage
                    .tables
                    .sort
                    .insert(p1.clone(), (c1.clone(), true));
            })
            .symbol("arrow.up")
            .into(),
            item(self.say("降序排序", "Sort Descending"), move |desk| {
                desk.doc_stage
                    .tables
                    .sort
                    .insert(p2.clone(), (c2.clone(), false));
            })
            .symbol("arrow.down")
            .into(),
            item(
                self.say("重命名列…", "Rename Column…"),
                move |desk| {
                    desk.edit_mtable_column_dialog(&p3, &c3, false);
                },
            )
            .symbol("pencil")
            .into(),
        ];
        if col.kind == FieldType::Formula {
            let (pf, cf) = (path.to_owned(), col.id.clone());
            items.push(
                item(
                    self.say("编辑公式表达式…", "Edit Formula…"),
                    move |desk| {
                        desk.edit_mtable_column_dialog(&pf, &cf, true);
                    },
                )
                .symbol("function")
                .into(),
            );
        }
        let type_items: Vec<Item> = FieldType::ALL
            .iter()
            .map(|&ft| {
                let (pt, ct) = (path.to_owned(), col.id.clone());
                item(ft.label(self.chinese), move |desk| {
                    if let Some(doc) = desk.doc_stage.tables.docs.get_mut(&pt) {
                        if let Some(c) = doc.columns.iter_mut().find(|c| c.id == ct) {
                            c.kind = ft;
                            if matches!(ft, FieldType::Select | FieldType::MultiSelect)
                                && c.options.is_empty()
                            {
                                c.options = vec!["Todo".into(), "Doing".into(), "Done".into()];
                            }
                        }
                    }
                    desk.persist_multitable(&pt);
                })
                .checked(col.kind == ft)
                .into()
            })
            .collect();
        items.push(Item::Group {
            title: self
                .say("切换列类型 (13 种)", "Change Column Type (13)")
                .into(),
            items: type_items,
        });
        items.push(Item::Line);
        items.push(
            item(self.say("隐藏此列", "Hide Column"), move |desk| {
                if let Some(doc) = desk.doc_stage.tables.docs.get_mut(&p4) {
                    if let Some(c) = doc.columns.iter_mut().find(|c| c.id == c4) {
                        c.hidden = true;
                    }
                }
                desk.persist_multitable(&p4);
            })
            .symbol("eye.slash")
            .into(),
        );
        items.push(
            item(self.say("删除此列", "Delete Column"), move |desk| {
                if let Some(doc) = desk.doc_stage.tables.docs.get_mut(&p5) {
                    doc.columns.retain(|c| c.id != c5);
                }
                desk.persist_multitable(&p5);
            })
            .symbol("trash")
            .into(),
        );
        items
    }

    /// Renders the full Multi-Table Stage (Grid View + Interactive Kanban Board View).
    pub(super) fn multitable_view(&self, path: &str) -> Element {
        let theme = &self.theme;
        let doc = self
            .doc_stage
            .tables
            .docs
            .get(path)
            .cloned()
            .unwrap_or_else(|| load_file(Path::new(path)).unwrap_or_default());
        let is_kanban = self
            .doc_stage
            .tables
            .kanban_mode
            .get(path)
            .copied()
            .unwrap_or(false);
        let filter_q = self
            .doc_stage
            .tables
            .filter
            .get(path)
            .cloned()
            .unwrap_or_default();
        let sort_state = self.doc_stage.tables.sort.get(path).cloned();

        // Top toolbar
        let p_grid = path.to_owned();
        let p_kb = path.to_owned();
        let p_row = path.to_owned();
        let p_col = path.to_owned();
        let p_flt = path.to_owned();
        let mut flt_field = typed(
            theme,
            &filter_q,
            self.say("筛选任意单元格…", "Filter rows…"),
        );
        flt_field.size = 11.5;
        flt_field.changed = Some(hears(move |desk: &mut Self, text| {
            desk.doc_stage.tables.filter.insert(p_flt.clone(), text);
        }));
        let add_col_menu = menu(move |desk| {
            FieldType::ALL
                .iter()
                .map(|&ft| {
                    let pc = p_col.clone();
                    item(ft.label(desk.chinese), move |desk| {
                        desk.add_mtable_column(&pc, ft);
                    })
                    .symbol(ft.icon())
                    .into()
                })
                .collect()
        });
        let hidden_cnt = doc.columns.iter().filter(|c| c.hidden).count();
        let p_unhide = path.to_owned();
        let mut bar = vec![
            icon("tablecells.fill", 13.5, theme.primary),
            words(&doc.title, 13.0, theme.foreground).semibold(),
            button(
                theme,
                self.say("表格视图", "Grid"),
                if !is_kanban {
                    Kind::Primary
                } else {
                    Kind::Quiet
                },
                on(move |desk| {
                    desk.doc_stage
                        .tables
                        .kanban_mode
                        .insert(p_grid.clone(), false);
                }),
            )
            .height(22.0),
            button(
                theme,
                self.say("看板视图", "Kanban"),
                if is_kanban {
                    Kind::Primary
                } else {
                    Kind::Quiet
                },
                on(move |desk| {
                    desk.doc_stage.tables.kanban_mode.insert(p_kb.clone(), true);
                }),
            )
            .height(22.0),
            boxed(theme, field(flt_field).name("mtable filter").height(22.0)).width(160.0),
            space(),
        ];
        if hidden_cnt > 0 {
            bar.push(
                button(
                    theme,
                    &format!("{} ({hidden_cnt})", self.say("显示隐藏列", "Show Hidden")),
                    Kind::Quiet,
                    on(move |desk| {
                        if let Some(d) = desk.doc_stage.tables.docs.get_mut(&p_unhide) {
                            for c in &mut d.columns {
                                c.hidden = false;
                            }
                        }
                        desk.persist_multitable(&p_unhide);
                    }),
                )
                .height(22.0),
            );
        }
        bar.push(
            row([
                icon("plus", 11.0, theme.foreground),
                words(
                    self.say("新增列 (13 类型)", "Add Column"),
                    11.5,
                    theme.foreground,
                )
                .medium(),
            ])
            .name("mtable add col")
            .gap(4.0)
            .height(22.0)
            .pad_x(8.0)
            .radius(6.0)
            .border(theme.border)
            .hover(theme.accent)
            .opens(add_col_menu),
        );
        bar.push(
            button(
                theme,
                self.say("+ 新增行", "+ Add Row"),
                Kind::Primary,
                on(move |desk| desk.add_mtable_row(&p_row)),
            )
            .name("mtable add row")
            .height(22.0),
        );
        let toolbar = row(bar)
            .gap(6.0)
            .height(34.0)
            .pad_x(10.0)
            .background(theme.card);

        // Filter & sort rows
        let q_low = filter_q.trim().to_lowercase();
        let mut visible_rows: Vec<(usize, &TableRow)> = doc
            .rows
            .iter()
            .enumerate()
            .filter(|(_, r)| {
                if q_low.is_empty() {
                    return true;
                }
                doc.columns.iter().any(|c| {
                    let s = if c.kind == FieldType::Formula {
                        eval_formula(&doc, r, &c.formula)
                    } else {
                        cell_as_string(r.cells.get(&c.id))
                    };
                    s.to_lowercase().contains(&q_low)
                })
            })
            .collect();
        if let Some((ref scol, asc)) = sort_state {
            visible_rows.sort_by(|(_, a), (_, b)| {
                let ord = match (
                    cell_as_f64(a.cells.get(scol)),
                    cell_as_f64(b.cells.get(scol)),
                ) {
                    (Some(na), Some(nb)) => {
                        na.partial_cmp(&nb).unwrap_or(std::cmp::Ordering::Equal)
                    }
                    _ => cell_as_string(a.cells.get(scol)).cmp(&cell_as_string(b.cells.get(scol))),
                };
                if asc {
                    ord
                } else {
                    ord.reverse()
                }
            });
        }

        let body = if is_kanban {
            self.multitable_kanban_body(path, &doc, &visible_rows)
        } else {
            self.multitable_grid_body(path, &doc, &visible_rows)
        };

        column([toolbar, line(theme.border), body.grow()])
            .name("multitable stage")
            .background(theme.background)
    }

    fn multitable_grid_body(
        &self,
        path: &str,
        doc: &MultiTableDoc,
        rows: &[(usize, &TableRow)],
    ) -> Element {
        let theme = &self.theme;
        let visible_cols: Vec<&TableColumn> = doc.columns.iter().filter(|c| !c.hidden).collect();
        let col_w = 152.0;

        // Header row
        let mut head_cells = vec![words("#", 11.0, theme.muted_foreground).mono().width(34.0)];
        for col in &visible_cols {
            let p_m = path.to_owned();
            let col_clone = (*col).clone();
            head_cells.push(
                row([
                    icon(col.kind.icon(), 11.0, theme.primary),
                    words(&col.name, 11.5, theme.foreground)
                        .semibold()
                        .shrink()
                        .grow(),
                    words(col.kind.label(self.chinese), 9.5, theme.muted_foreground),
                ])
                .gap(4.0)
                .width(col_w)
                .height(28.0)
                .pad_x(8.0)
                .hover(theme.accent.alpha(0.5))
                .opens(menu(move |desk| desk.column_header_menu(&p_m, &col_clone))),
            );
        }
        let header = row(head_cells)
            .height(28.0)
            .pad_x(8.0)
            .background(theme.sidebar);

        let mut grid_rows = vec![header, line(theme.border)];
        for (display_idx, (orig_idx, r)) in rows.iter().enumerate() {
            let mut cells =
                vec![
                    words((display_idx + 1).to_string(), 11.0, theme.muted_foreground)
                        .mono()
                        .width(34.0),
                ];
            for col in &visible_cols {
                cells.push(self.multitable_cell(path, doc, r, *orig_idx, col, col_w));
            }
            let (p_del, r_del) = (path.to_owned(), r.id.clone());
            cells.push(
                symbol(
                    theme,
                    "trash",
                    self.say("删除行", "Delete row"),
                    on(move |desk| {
                        if let Some(d) = desk.doc_stage.tables.docs.get_mut(&p_del) {
                            d.rows.retain(|x| x.id != r_del);
                        }
                        desk.persist_multitable(&p_del);
                    }),
                )
                .size(20.0, 20.0),
            );
            grid_rows.push(
                row(cells)
                    .height(32.0)
                    .pad_x(8.0)
                    .background_if(display_idx % 2 == 1, theme.card.alpha(0.5)),
            );
            grid_rows.push(line(theme.border.alpha(0.5)));
        }
        scroll([sideways([column(grid_rows)])]).grow()
    }

    fn multitable_cell(
        &self,
        path: &str,
        doc: &MultiTableDoc,
        r: &TableRow,
        row_idx: usize,
        col: &TableColumn,
        w: f64,
    ) -> Element {
        let theme = &self.theme;
        let val = r.cells.get(&col.id);
        let is_editing = self
            .doc_stage
            .tables
            .editing
            .as_ref()
            .is_some_and(|(ep, er, ec, _)| ep == path && er == &r.id && ec == &col.id);

        if is_editing {
            let draft = self
                .doc_stage
                .tables
                .editing
                .as_ref()
                .map(|x| x.3.clone())
                .unwrap_or_default();
            let mut f = typed(theme, &draft, "");
            f.size = 11.5;
            f.focused = true;
            f.changed = Some(hears(|desk: &mut Self, text| {
                if let Some(ed) = desk.doc_stage.tables.editing.as_mut() {
                    ed.3 = text;
                }
            }));
            f.blurred = Some(hears(|desk: &mut Self, ()| desk.commit_mtable_edit()));
            f.key = Some(std::rc::Rc::new(|key| match key {
                Key::Enter { .. } => {
                    crate::desk::enter(Self::commit_mtable_edit);
                    true
                }
                Key::Escape => {
                    crate::desk::enter(|desk| desk.doc_stage.tables.editing = None);
                    true
                }
                _ => false,
            }));
            return row([boxed(theme, field(f).height(24.0)).grow()])
                .width(w)
                .height(32.0)
                .pad_x(4.0);
        }

        let (p_rev, cname_rev, cval_rev) = (
            path.to_owned(),
            col.name.clone(),
            if col.kind == FieldType::Formula {
                eval_formula(doc, r, &col.formula)
            } else {
                cell_as_string(val)
            },
        );
        let cell_menu = menu(move |desk| {
            let (pr, cn, cv) = (p_rev.clone(), cname_rev.clone(), cval_rev.clone());
            vec![item(
                desk.say("批注此单元格（交给智能体）", "Review Cell (Send to Agent)"),
                move |desk| desk.add_table_cell_review(&pr, row_idx + 1, &cn, &cv),
            )
            .symbol("text.bubble")
            .into()]
        });

        let inner: Element = match col.kind {
            FieldType::Checkbox => {
                let checked = val.and_then(Value::as_bool).unwrap_or(false);
                let (p, rid, cid) = (path.to_owned(), r.id.clone(), col.id.clone());
                row([icon(
                    if checked {
                        "checkmark.square.fill"
                    } else {
                        "square"
                    },
                    14.0,
                    if checked {
                        theme.primary
                    } else {
                        theme.muted_foreground
                    },
                )])
                .justify(Align::Center)
                .grow()
                .on_click(on(move |desk| {
                    desk.update_mtable_cell(&p, &rid, &cid, json!(!checked));
                }))
            }
            FieldType::Rating => {
                let cur = val.and_then(Value::as_u64).unwrap_or(0).min(5);
                let stars: Vec<Element> = (1..=5u64)
                    .map(|n| {
                        let (p, rid, cid) = (path.to_owned(), r.id.clone(), col.id.clone());
                        let next = if cur == n { 0 } else { n };
                        row([icon(
                            if n <= cur { "star.fill" } else { "star" },
                            11.5,
                            if n <= cur {
                                theme.warning
                            } else {
                                theme.muted_foreground.alpha(0.45)
                            },
                        )])
                        .size(18.0, 22.0)
                        .justify(Align::Center)
                        .on_click(on(move |desk| {
                            desk.update_mtable_cell(&p, &rid, &cid, json!(next));
                        }))
                    })
                    .collect();
                row(stars).gap(1.0)
            }
            FieldType::Progress => {
                let pct = cell_as_f64(val).unwrap_or(0.0).clamp(0.0, 100.0);
                let (p1, r1, c1) = (path.to_owned(), r.id.clone(), col.id.clone());
                let (p2, r2, c2) = (path.to_owned(), r.id.clone(), col.id.clone());
                let fill_w = (pct / 100.0 * 74.0).clamp(0.0, 74.0);
                row([
                    symbol(
                        theme,
                        "minus",
                        "-10%",
                        on(move |desk| {
                            desk.update_mtable_cell(&p1, &r1, &c1, json!((pct - 10.0).max(0.0)));
                        }),
                    )
                    .size(16.0, 16.0),
                    row([
                        row([])
                            .size(fill_w, 6.0)
                            .radius(3.0)
                            .background(theme.primary),
                        space(),
                    ])
                    .width(74.0)
                    .height(6.0)
                    .radius(3.0)
                    .background(theme.muted),
                    symbol(
                        theme,
                        "plus",
                        "+10%",
                        on(move |desk| {
                            desk.update_mtable_cell(&p2, &r2, &c2, json!((pct + 10.0).min(100.0)));
                        }),
                    )
                    .size(16.0, 16.0),
                    words(format!("{pct:.0}%"), 10.0, theme.muted_foreground).mono(),
                ])
                .gap(4.0)
            }
            FieldType::Select => {
                let cur = cell_as_string(val);
                let cur_chk = cur.clone();
                let opts = col.options.clone();
                let (p, rid, cid) = (path.to_owned(), r.id.clone(), col.id.clone());
                let pick_menu = menu(move |_| {
                    opts.iter()
                        .map(|opt| {
                            let (po, ro, co, vo) =
                                (p.clone(), rid.clone(), cid.clone(), opt.clone());
                            item(opt, move |desk| {
                                desk.update_mtable_cell(&po, &ro, &co, json!(vo));
                            })
                            .checked(cur_chk == *opt)
                            .into()
                        })
                        .collect()
                });
                row(
                    [
                        words(if cur.is_empty() { "—" } else { &cur }, 11.0, theme.primary)
                            .medium(),
                    ],
                )
                .height(20.0)
                .pad_x(7.0)
                .radius(5.0)
                .background(theme.primary.alpha(0.14))
                .opens(pick_menu)
            }
            FieldType::Formula => {
                let out = eval_formula(doc, r, &col.formula);
                words(out, 11.5, theme.info).mono().medium().shrink()
            }
            FieldType::Url => {
                let url = cell_as_string(val);
                let u_open = url.clone();
                let (pe, re, ce, de) = (path.to_owned(), r.id.clone(), col.id.clone(), url.clone());
                row([
                    words(if url.is_empty() { "—" } else { &url }, 11.5, theme.info)
                        .shrink()
                        .grow()
                        .on_click(on(move |desk| {
                            if !u_open.is_empty() {
                                desk.open_url(&u_open);
                            }
                        })),
                    symbol(
                        theme,
                        "pencil",
                        self.say("编辑链接", "Edit URL"),
                        on(move |desk| {
                            desk.doc_stage.tables.editing =
                                Some((pe.clone(), re.clone(), ce.clone(), de.clone()));
                        }),
                    )
                    .size(16.0, 16.0),
                ])
                .gap(4.0)
                .grow()
            }
            _ => {
                let text = cell_as_string(val);
                let (pe, re, ce, de) =
                    (path.to_owned(), r.id.clone(), col.id.clone(), text.clone());
                row([words(
                    if text.is_empty() { " " } else { &text },
                    11.5,
                    theme.foreground,
                )
                .shrink()
                .grow()])
                .height(26.0)
                .grow()
                .on_click(on(move |desk| {
                    desk.doc_stage.tables.editing =
                        Some((pe.clone(), re.clone(), ce.clone(), de.clone()));
                }))
            }
        };

        row([inner])
            .width(w)
            .height(32.0)
            .pad_x(8.0)
            .on_menu(cell_menu)
    }

    fn multitable_kanban_body(
        &self,
        path: &str,
        doc: &MultiTableDoc,
        rows: &[(usize, &TableRow)],
    ) -> Element {
        let theme = &self.theme;
        let group_col = doc
            .kanban_column
            .as_deref()
            .and_then(|cid| doc.columns.iter().find(|c| c.id == cid))
            .or_else(|| doc.columns.iter().find(|c| c.kind == FieldType::Select))
            .or_else(|| doc.columns.first());
        let Some(gcol) = group_col else {
            return space();
        };
        let mut lanes: Vec<String> = gcol.options.clone();
        for (_, r) in rows {
            let v = cell_as_string(r.cells.get(&gcol.id));
            let key = if v.is_empty() {
                self.say("未分组", "Uncategorized").to_owned()
            } else {
                v
            };
            if !lanes.contains(&key) {
                lanes.push(key);
            }
        }
        if lanes.is_empty() {
            lanes.push(self.say("默认", "Default").to_owned());
        }
        let title_col = doc.columns.iter().find(|c| c.id != gcol.id).unwrap_or(gcol);

        let mut lane_els = Vec::new();
        for (li, lane) in lanes.iter().enumerate() {
            let cards: Vec<Element> = rows
                .iter()
                .filter(|(_, r)| {
                    let v = cell_as_string(r.cells.get(&gcol.id));
                    let k = if v.is_empty() {
                        self.say("未分组", "Uncategorized").to_owned()
                    } else {
                        v
                    };
                    &k == lane
                })
                .map(|(orig_idx, r)| {
                    let title = cell_as_string(r.cells.get(&title_col.id));
                    let title = if title.is_empty() {
                        format!("Row #{}", orig_idx + 1)
                    } else {
                        title
                    };
                    let mut move_btns = Vec::new();
                    if li > 0 {
                        let (p, rid, cid, prev_lane) = (
                            path.to_owned(),
                            r.id.clone(),
                            gcol.id.clone(),
                            lanes[li - 1].clone(),
                        );
                        move_btns.push(
                            symbol(
                                theme,
                                "arrow.left",
                                self.say("移至上一列", "Move to previous lane"),
                                on(move |desk| {
                                    desk.update_mtable_cell(&p, &rid, &cid, json!(prev_lane));
                                }),
                            )
                            .size(18.0, 18.0),
                        );
                    }
                    if li + 1 < lanes.len() {
                        let (p, rid, cid, next_lane) = (
                            path.to_owned(),
                            r.id.clone(),
                            gcol.id.clone(),
                            lanes[li + 1].clone(),
                        );
                        move_btns.push(
                            symbol(
                                theme,
                                "arrow.right",
                                self.say("移至下一列", "Move to next lane"),
                                on(move |desk| {
                                    desk.update_mtable_cell(&p, &rid, &cid, json!(next_lane));
                                }),
                            )
                            .size(18.0, 18.0),
                        );
                    }
                    let (p_rev, t_rev, col_rev) =
                        (path.to_owned(), title.clone(), title_col.name.clone());
                    let r_num = orig_idx + 1;
                    move_btns.push(
                        symbol(
                            theme,
                            "text.bubble",
                            self.say("批注此卡片", "Review card"),
                            on(move |desk| {
                                desk.add_table_cell_review(&p_rev, r_num, &col_rev, &t_rev);
                            }),
                        )
                        .size(18.0, 18.0),
                    );
                    column([
                        words(title, 12.5, theme.foreground).semibold().lines(2),
                        row(move_btns).gap(4.0),
                    ])
                    .gap(6.0)
                    .padding(9.0)
                    .radius(8.0)
                    .border(theme.border)
                    .background(theme.background)
                })
                .collect();
            lane_els.push(
                column([
                    row([
                        words(lane, 12.5, theme.foreground).semibold().grow(),
                        words(cards.len().to_string(), 11.0, theme.muted_foreground).mono(),
                    ])
                    .pad(6.0, 8.0, 4.0, 8.0),
                    scroll([column(cards).gap(6.0).padding(6.0)]).grow(),
                ])
                .width(248.0)
                .radius(10.0)
                .border(theme.border)
                .background(theme.card),
            );
        }
        sideways(lane_els).gap(10.0).padding(12.0).grow()
    }
}
