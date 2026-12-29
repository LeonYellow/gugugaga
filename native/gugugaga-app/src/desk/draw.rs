//! Drawing on what a page looks like right now, to show an agent what is meant. The page stands still
//! while that goes on: it is a picture then, and what is drawn is put onto that in the end.

use base64::{engine::general_purpose::STANDARD, Engine};
use gugugaga_kit::element::*;
use gugugaga_kit::pencil;
use gugugaga_kit::theme::Rgba;
use gugugaga_kit::thumb::Thumb;
use serde_json::{json, Value};
use std::cell::Cell;
use std::rc::Rc;

use crate::desk::keys::Chord;
use crate::desk::parts::*;
use crate::desk::Desk;

type At = (f64, f64);

/// Stands for a page where a picture is drawn on that is looked at by itself.
pub const PICTURE: &str = "picture";

/// These end up in a picture, whatever the app looks like.
const COLORS: [u32; 7] = [
    0xef4444, 0xf97316, 0xeab308, 0x22c55e, 0x3b82f6, 0x111827, 0xffffff,
];
const WIDTHS: [f64; 3] = [2.0, 4.0, 8.0];
const LETTERS: [f64; 5] = [14.0, 18.0, 24.0, 32.0, 48.0];
/// A marker is this much wider than a pen, and lets this much of the page through.
const MARKER: f64 = 4.0;
const FAINT: f32 = 0.35;
/// How near the eraser has to come.
const NEAR: f64 = 8.0;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Tool {
    Pen,
    Marker,
    Arrow,
    Frame,
    Oval,
    Text,
    Eraser,
}

/// In the order of the bar, with their symbols and names.
const TOOLS: [(Tool, &str, (&str, &str)); 7] = [
    (Tool::Pen, "pencil", ("画笔", "Pen")),
    (Tool::Marker, "highlighter", ("荧光笔", "Highlighter")),
    (Tool::Arrow, "arrow.up.right", ("箭头", "Arrow")),
    (Tool::Frame, "rectangle", ("矩形", "Rectangle")),
    (Tool::Oval, "circle", ("椭圆", "Ellipse")),
    (Tool::Text, "textformat", ("文字", "Text")),
    (Tool::Eraser, "eraser", ("橡皮擦", "Eraser")),
];

/// One thing that was drawn.
#[derive(Clone, Debug, PartialEq)]
struct Shape {
    tool: Tool,
    color: u32,
    /// Where a hand went, or the two corners.
    points: Vec<At>,
    /// Of the line, or how large the letters are.
    size: f64,
    text: String,
}

/// The two ends of an arrow's head, on both sides of its tip.
fn head(from: At, to: At, width: f64) -> Option<(At, At)> {
    const OPEN: f64 = 0.45;
    let (x, y) = (to.0 - from.0, to.1 - from.1);
    let long = x.hypot(y);
    if long < 1.0 {
        return None;
    }
    let side = (width * 3.5).max(10.0).min(long);
    let turn = y.atan2(x);
    let end = |by: f64| {
        let turn = turn + std::f64::consts::PI + by;
        (to.0 + side * turn.cos(), to.1 + side * turn.sin())
    };
    Some((end(OPEN), end(-OPEN)))
}

/// How far a point is from a line between two others.
fn away(point: At, from: At, to: At) -> f64 {
    let (x, y) = (to.0 - from.0, to.1 - from.1);
    let long = x * x + y * y;
    let share = if long == 0.0 {
        0.0
    } else {
        (((point.0 - from.0) * x + (point.1 - from.1) * y) / long).clamp(0.0, 1.0)
    };
    (point.0 - from.0 - share * x).hypot(point.1 - from.1 - share * y)
}

impl Shape {
    fn strokes(&self) -> Vec<Stroke> {
        let color = Rgba::hex(self.color);
        let (Some(first), Some(last)) = (self.points.first(), self.points.last()) else {
            return Vec::new();
        };
        let ink = |points: Vec<At>, color: Rgba, width: f64| {
            if points.len() == 1 {
                let (at, radius) = (points[0], width / 2.0);
                return Stroke::Dot { at, radius, color };
            }
            Stroke::Ink {
                points,
                color,
                width,
            }
        };
        match self.tool {
            Tool::Pen => vec![ink(self.points.clone(), color, self.size)],
            Tool::Marker => {
                let color = color.alpha(FAINT);
                vec![ink(self.points.clone(), color, self.size * MARKER)]
            }
            Tool::Arrow => {
                let line = |points| Stroke::Ink {
                    points,
                    color,
                    width: self.size,
                };
                let head = head(*first, *last, self.size);
                let head = head.map(|it| line(vec![it.0, *last, it.1]));
                let shaft = line(vec![*first, *last]);
                [Some(shaft), head].into_iter().flatten().collect()
            }
            Tool::Frame | Tool::Oval => vec![Stroke::Outline {
                from: *first,
                to: *last,
                color,
                width: self.size,
                oval: self.tool == Tool::Oval,
            }],
            Tool::Text => vec![Stroke::Letters {
                at: *first,
                text: self.text.clone(),
                size: self.size,
                color,
            }],
            Tool::Eraser => Vec::new(),
        }
    }

    /// Whether the eraser touches its ink. Frames are hollow.
    fn is_near(&self, at: At) -> bool {
        let (Some(first), Some(last)) = (self.points.first(), self.points.last()) else {
            return false;
        };
        let along = |points: &[At], width: f64| {
            let reach = width / 2.0 + NEAR;
            let mut lines = points.windows(2);
            points.len() == 1 && away(at, points[0], points[0]) <= reach
                || lines.any(|it| away(at, it[0], it[1]) <= reach)
        };
        match self.tool {
            Tool::Pen => along(&self.points, self.size),
            Tool::Marker => along(&self.points, self.size * MARKER),
            Tool::Arrow => along(&[*first, *last], self.size),
            Tool::Frame => {
                let corners = [*first, (last.0, first.1), *last, (first.0, last.1), *first];
                along(&corners, self.size)
            }
            Tool::Oval => {
                let middle = ((first.0 + last.0) / 2.0, (first.1 + last.1) / 2.0);
                let wide = (last.0 - first.0) / 2.0;
                let high = (last.1 - first.1) / 2.0;
                let turn = |it: i32| f64::from(it) * std::f64::consts::TAU / 48.0;
                let edge = |it| {
                    (
                        middle.0 + wide * turn(it).cos(),
                        middle.1 + high * turn(it).sin(),
                    )
                };
                along(&(0..=48).map(edge).collect::<Vec<At>>(), self.size)
            }
            Tool::Text => {
                let (wide, high) = pencil::extent(&self.text, self.size);
                let within =
                    |at: f64, from: f64, long: f64| at > from - NEAR && at < from + long + NEAR;
                within(at.0, first.0, wide) && within(at.1, first.1, high)
            }
            Tool::Eraser => false,
        }
    }
}

/// What was drawn, and what it was before each change.
#[derive(Default)]
struct Sheet {
    shapes: Vec<Shape>,
    past: Vec<Vec<Shape>>,
    future: Vec<Vec<Shape>>,
}

impl Sheet {
    fn change(&mut self, shapes: Vec<Shape>) {
        self.past.push(std::mem::replace(&mut self.shapes, shapes));
        self.future.clear();
    }

    fn undo(&mut self) {
        if let Some(before) = self.past.pop() {
            self.future
                .push(std::mem::replace(&mut self.shapes, before));
        }
    }

    fn redo(&mut self) {
        if let Some(after) = self.future.pop() {
            self.past.push(std::mem::replace(&mut self.shapes, after));
        }
    }
}

pub struct Drawing {
    page: String,
    /// The page as it was, and how large that is on the screen.
    png: Rc<Vec<u8>>,
    picture: Rc<Thumb>,
    size: At,
    sheet: Sheet,
    tool: Tool,
    color: u32,
    width: f64,
    letters: f64,
    /// What the hand draws right now.
    current: Option<Shape>,
    /// The eraser took something away since it was put down.
    erased: bool,
    /// Text that is being written, and where it goes.
    writing: Option<(At, String)>,
    /// The tools are above, for whoever draws where they usually are.
    above: bool,
}

impl Drawing {
    /// What the tool in hand draws at a place.
    fn begin(&self, at: At) -> Shape {
        Shape {
            tool: self.tool,
            color: self.color,
            points: vec![at],
            size: self.width,
            text: String::new(),
        }
    }

    fn add(&mut self, shape: Shape) {
        let mut shapes = self.sheet.shapes.clone();
        shapes.push(shape);
        self.sheet.change(shapes);
    }

    fn erase(&mut self, at: At) {
        let kept: Vec<Shape> = self
            .sheet
            .shapes
            .iter()
            .filter(|it| !it.is_near(at))
            .cloned()
            .collect();
        if kept.len() == self.sheet.shapes.len() {
            return;
        }
        // One sweep is one step back.
        if std::mem::replace(&mut self.erased, true) {
            self.sheet.shapes = kept;
        } else {
            self.sheet.change(kept);
        }
    }

    fn finish_writing(&mut self) {
        let Some((at, text)) = self.writing.take() else {
            return;
        };
        if !text.trim().is_empty() {
            self.add(Shape {
                tool: Tool::Text,
                size: self.letters,
                text,
                ..self.begin(at)
            });
        }
    }

    fn strokes(&self) -> Vec<Stroke> {
        let all = self.sheet.shapes.iter().chain(&self.current);
        all.flat_map(Shape::strokes).collect()
    }
}

impl Desk {
    /// Lets the user draw on a picture that is shown this large.
    pub(in crate::desk) fn begin_drawing(
        &mut self,
        page: &str,
        png: Vec<u8>,
        picture: Rc<Thumb>,
        size: At,
    ) {
        let before = self.drawing.as_ref();
        let as_before = |of: fn(&Drawing) -> f64, usual: f64| before.map_or(usual, of);
        let drawing = Drawing {
            page: page.to_owned(),
            png: Rc::new(png),
            picture,
            size,
            sheet: Sheet::default(),
            tool: Tool::Pen,
            color: COLORS[0],
            width: as_before(|it| it.width, WIDTHS[1]),
            letters: as_before(|it| it.letters, LETTERS[1]),
            current: None,
            erased: false,
            writing: None,
            above: before.is_some_and(|it| it.above),
        };
        self.discard_drawing();
        self.drawing = Some(drawing);
        self.window.makeFirstResponder(None);
    }

    pub(in crate::desk) fn drawing_of(&self, page_id: &str) -> Option<&Drawing> {
        self.drawing.as_ref().filter(|it| it.page == page_id)
    }

    fn draw_with(&mut self, change: impl FnOnce(&mut Drawing)) {
        if let Some(drawing) = &mut self.drawing {
            change(drawing);
        }
    }

    pub(super) fn stop_drawing(&mut self) {
        self.discard_drawing();
    }

    /// Puts away what was drawn. The user can have it back.
    pub(super) fn discard_drawing(&mut self) {
        let Some(mut drawing) = self.drawing.take() else {
            return;
        };
        drawing.current = None;
        drawing.finish_writing();
        if drawing.sheet.shapes.is_empty() {
            return;
        }
        let kept = Cell::new(Some(drawing));
        let back = on(move |desk: &mut Self| {
            if let Some(drawing) = kept.take() {
                desk.discard_drawing();
                desk.drawing = Some(drawing);
                desk.window.makeFirstResponder(None);
            }
        });
        let said = self.say("标注已丢弃", "The drawing was discarded");
        let undo = self.say("撤销", "Undo").to_owned();
        self.tell(said.into(), Some((undo, back)));
    }

    /// A key while something is drawn. False when it means something else.
    pub(in crate::desk) fn draw_by_key(&mut self, chord: &Chord) -> bool {
        let Some(drawing) = self
            .viewer
            .is_some()
            .then(|| self.drawing_of(PICTURE))
            .flatten()
        else {
            return false;
        };
        // The field of a text has its own.
        if drawing.writing.is_some() {
            return false;
        }
        let only_command = chord.command && !chord.option && !chord.control;
        match chord.key.as_str() {
            "Escape" if chord.is_plain() => crate::desk::enter(Self::stop_drawing),
            "Z" if only_command && chord.shift => {
                crate::desk::enter(|desk| desk.draw_with(|it| it.sheet.redo()));
            }
            "Z" if only_command => crate::desk::enter(|desk| desk.draw_with(|it| it.sheet.undo())),
            "C" if only_command && !chord.shift => crate::desk::enter(Self::copy_drawing),
            _ => return false,
        }
        true
    }

    // ---- with the hand ----

    fn drawn(&mut self, drag: Drag) {
        let Some(drawing) = &mut self.drawing else {
            return;
        };
        let place = self.tree.frame(&format!("drawing {}", drawing.page));
        let Some((x, y, wide, high)) = place else {
            return;
        };
        // It may be led beyond the page, where nothing is drawn.
        let at = (
            (drag.at.0 - x).clamp(0.0, wide),
            (drag.at.1 - y).clamp(0.0, high),
        );
        let from = (drag.at.0 - drag.x - x, drag.at.1 - drag.y - y);
        if drag.began {
            drawing.finish_writing();
            drawing.erased = false;
            drawing.current = Some(drawing.begin(from));
        }
        match (drawing.tool, &mut drawing.current) {
            (Tool::Eraser, _) => drawing.erase(at),
            (Tool::Pen | Tool::Marker, Some(shape)) => shape.points.push(at),
            (Tool::Arrow | Tool::Frame | Tool::Oval, Some(shape)) => {
                shape.points.truncate(1);
                shape.points.push(at);
            }
            _ => {}
        }
        if drag.ended {
            let shape = drawing.current.take();
            let is_ink = |it: &Shape| !matches!(it.tool, Tool::Eraser | Tool::Text);
            if let Some(shape) = shape.filter(is_ink) {
                drawing.add(shape);
            }
        }
    }

    fn pointed(&mut self, at: At) {
        self.draw_with(|drawing| {
            let was_writing = drawing.writing.is_some();
            drawing.finish_writing();
            match drawing.tool {
                Tool::Text if !was_writing => drawing.writing = Some((at, String::new())),
                Tool::Eraser => {
                    drawing.erased = false;
                    drawing.erase(at);
                }
                Tool::Pen | Tool::Marker => drawing.add(drawing.begin(at)),
                _ => {}
            }
        });
    }

    // ---- what becomes of it ----

    /// The picture with everything on it.
    fn drawn_picture(&mut self) -> Option<Vec<u8>> {
        let drawing = self.drawing.as_mut()?;
        drawing.finish_writing();
        let made = pencil::onto(&drawing.png, drawing.size, &drawing.strokes());
        if made.is_none() {
            let said = self.say("图片没有画成", "The picture could not be made");
            self.complain(said);
        }
        made
    }

    fn copy_drawing(&mut self) {
        let Some(png) = self.drawn_picture() else {
            return;
        };
        let url = format!("data:image/png;base64,{}", STANDARD.encode(png));
        self.client.tell("clipboard:writeImage", json!(url));
        self.drawing = None;
        let said = self.say("标注好的截图已复制", "The picture was copied");
        self.tell(said.into(), None);
    }

    fn give_drawing(&mut self) {
        if let Some(png) = self.drawn_picture() {
            let given = |desk: &mut Self| {
                desk.drawing = None;
                desk.close_viewer();
            };
            self.give_picture(&STANDARD.encode(png), given);
        }
    }

    /// Hands a picture to the agent, as a file.
    pub(super) fn give_picture(&mut self, png: &str, given: fn(&mut Self)) {
        let keep = self
            .viewer
            .as_ref()
            .and_then(|it| it.chat.as_ref())
            .is_some();
        let request = json!({ "png": { "$": "bytes", "v": png }, "keep": keep });
        let save = "clipboard:saveImageAsTempFile";
        self.client.ask(save, vec![request], move |desk, saved| {
            match saved.unwrap_or_default() {
                Value::String(path) => {
                    // A picture from a chat goes back there.
                    let chat = desk.viewer.as_ref().and_then(|it| it.chat.clone());
                    given(desk);
                    match chat {
                        Some(chat) => desk.attach(&chat, &[path]),
                        None => desk.hand_over(&[path]),
                    }
                }
                _ => {
                    let said = desk.say("图片没有保存下来", "The picture could not be saved");
                    desk.complain(said);
                }
            }
        });
    }

    // ---- what it looks like ----

    /// `framed` is for a page that is not as wide as its place.
    pub(in crate::desk) fn drawing_view(&self, drawing: &Drawing, framed: bool) -> Element {
        let (wide, high) = drawing.size;
        let below = thumb(Rc::clone(&drawing.picture), wide, high);
        let mut parts = vec![
            below.place(Some(0.0), None, None, Some(0.0)),
            sketch(drawing.strokes(), wide, high).place(Some(0.0), None, None, Some(0.0)),
            row([])
                .key(format!("drawing {}", drawing.page))
                .name("drawing")
                .size(wide, high)
                .place(Some(0.0), None, None, Some(0.0))
                .on_drag(hears(Self::drawn))
                .on_click(hears(|desk: &mut Self, click: Click| {
                    desk.pointed((click.x, click.y));
                })),
        ];
        if let Some((at, text)) = &drawing.writing {
            parts.push(self.written_text(drawing, *at, text));
        }
        parts.push(
            row([self.drawing_bar(drawing)])
                .justify(Align::Center)
                .place(
                    drawing.above.then_some(14.0),
                    Some(8.0),
                    (!drawing.above).then_some(14.0),
                    Some(8.0),
                )
                .lets_through(),
        );
        let sheet = row(parts).clip().background(self.theme.background);
        if !framed {
            return sheet;
        }
        row([sheet.size(wide, high)])
            .justify(Align::Center)
            .background(self.theme.muted)
    }

    fn written_text(&self, drawing: &Drawing, at: At, text: &str) -> Element {
        let hint = self.say("写在这里", "Write here");
        let mut line = typed(&self.theme, text, hint);
        (line.size, line.color, line.focused) = (drawing.letters, Rgba::hex(drawing.color), true);
        line.changed = Some(hears(|desk: &mut Self, text| {
            desk.draw_with(|it| {
                if let Some(writing) = &mut it.writing {
                    writing.1 = text;
                }
            });
        }));
        line.key = Some(Rc::new(|key| {
            match key {
                Key::Enter { .. } => {
                    crate::desk::enter(|desk| desk.draw_with(Drawing::finish_writing));
                }
                Key::Escape => crate::desk::enter(|desk| desk.draw_with(|it| it.writing = None)),
                _ => return false,
            }
            true
        }));
        let room = (drawing.size.0 - at.0).max(120.0);
        row([field(line).name("drawn text").grow()])
            .key(format!("text at {} {}", at.0, at.1))
            .width(room.min(460.0))
            .background(self.theme.background.alpha(0.25))
            .radius(4.0)
            // Where the letters will stand, below the field's own margin.
            .place(Some(at.1 - 1.0), None, None, Some(at.0 - 3.0))
    }

    fn drawing_bar(&self, drawing: &Drawing) -> Element {
        let theme = &self.theme;
        let quiet = theme.muted_foreground;
        let small = |sign: Element, hint: &str, active: bool, act: Handler<Click>| {
            row([sign])
                .name(hint)
                .hint(hint)
                .justify(Align::Center)
                .size(28.0, 28.0)
                .radius(7.0)
                .background_if(active, theme.accent)
                .hover(theme.accent.alpha(0.6))
                .on_click(act)
        };
        let gap = || upright_line(theme.border).height(20.0);
        let mut parts: Vec<Element> = Vec::new();
        for (tool, sign, name) in TOOLS {
            let active = drawing.tool == tool;
            let color = if active { theme.foreground } else { quiet };
            let choose = on(move |desk: &mut Self| {
                desk.draw_with(|it| {
                    it.finish_writing();
                    it.tool = tool;
                });
            });
            let sign = icon(sign, 14.0, color);
            parts.push(small(sign, self.say(name.0, name.1), active, choose));
        }
        parts.push(gap());
        for color in COLORS {
            let active = drawing.color == color;
            let choose = on(move |desk: &mut Self| desk.draw_with(|it| it.color = color));
            let spot = row([])
                .size(14.0, 14.0)
                .radius(7.0)
                .background(Rgba::hex(color))
                .border(theme.border);
            let name = format!("{} #{color:06x}", self.say("颜色", "Color"));
            parts.push(small(spot, &name, active, choose).size(22.0, 28.0));
        }
        parts.push(gap());
        if drawing.tool == Tool::Text {
            for size in LETTERS {
                let active = drawing.letters == size;
                let color = if active { theme.foreground } else { quiet };
                let choose = on(move |desk: &mut Self| desk.draw_with(|it| it.letters = size));
                let name = format!("{} {size}", self.say("字号", "Size"));
                let sign = words(format!("{size}"), 12.0, color).medium();
                parts.push(small(sign, &name, active, choose).size(26.0, 28.0));
            }
        } else {
            for width in WIDTHS {
                let active = drawing.width == width;
                let color = if active { theme.foreground } else { quiet };
                let choose = on(move |desk: &mut Self| desk.draw_with(|it| it.width = width));
                let dot = row([])
                    .size(width + 3.0, width + 3.0)
                    .radius((width + 3.0) / 2.0)
                    .background(color);
                let name = format!("{} {width}", self.say("粗细", "Thickness"));
                parts.push(small(dot, &name, active, choose).size(26.0, 28.0));
            }
        }
        parts.push(gap());
        let faint = |it: Element, usable: bool| it.opacity(if usable { 1.0 } else { 0.35 });
        let sheet = &drawing.sheet;
        let undo = on(|desk: &mut Self| desk.draw_with(|it| it.sheet.undo()));
        let redo = on(|desk: &mut Self| desk.draw_with(|it| it.sheet.redo()));
        let clear = on(|desk: &mut Self| {
            desk.draw_with(|it| {
                if !it.sheet.shapes.is_empty() {
                    it.sheet.change(Vec::new());
                }
            });
        });
        let sign = |name: &str| icon(name, 13.0, theme.foreground);
        for (name, hint, usable, act) in [
            (
                "arrow.uturn.backward",
                self.say("撤销 ⌘Z", "Undo ⌘Z"),
                !sheet.past.is_empty(),
                undo,
            ),
            (
                "arrow.uturn.forward",
                self.say("重做 ⇧⌘Z", "Redo ⇧⌘Z"),
                !sheet.future.is_empty(),
                redo,
            ),
            (
                "trash",
                self.say("全部清除", "Clear All"),
                !sheet.shapes.is_empty(),
                clear,
            ),
        ] {
            parts.push(faint(small(sign(name), hint, false, act), usable));
        }
        let (sign, hint) = if drawing.above {
            (
                "arrow.down.to.line",
                self.say("挪到下面", "Move to the Bottom"),
            )
        } else {
            ("arrow.up.to.line", self.say("挪到上面", "Move to the Top"))
        };
        let turn = on(|desk: &mut Self| desk.draw_with(|it| it.above ^= true));
        parts.push(small(icon(sign, 13.0, quiet), hint, false, turn));
        let tools = row(parts).gap(2.0).wrap().justify(Align::Center);

        let takes = self.takes_paths() || self.viewer.as_ref().is_some_and(|it| it.chat.is_some());
        let hint = if takes {
            self.say(
                "在截图上画，画好后复制，或直接交给 Agent",
                "Draw on the picture, then copy it or hand it to the agent",
            )
        } else {
            self.say(
                "在截图上画，画好后复制",
                "Draw on the picture, then copy it",
            )
        };
        let mut acts = vec![
            words(hint, 12.0, quiet).grow(),
            button(
                theme,
                self.say("取消", "Cancel"),
                Kind::Quiet,
                on(Self::stop_drawing),
            ),
        ];
        let copy = self.say("复制图片", "Copy Picture");
        if takes {
            let give = self.say("交给 Agent", "Give to the Agent");
            acts.push(button(theme, copy, Kind::Secondary, on(Self::copy_drawing)));
            acts.push(button(theme, give, Kind::Primary, on(Self::give_drawing)));
        } else {
            acts.push(button(theme, copy, Kind::Primary, on(Self::copy_drawing)));
        }
        let acts = row(acts).gap(6.0);
        column([tools, line(theme.border), acts.pad(0.0, 0.0, 0.0, 6.0)])
            .name("drawing tools")
            .shrink()
            .gap(6.0)
            .padding(7.0)
            .radius(12.0)
            .border(theme.border)
            .background(theme.popover)
            .shadow()
            .on_click(on(|_| {}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shape(tool: Tool, points: &[At]) -> Shape {
        Shape {
            tool,
            color: COLORS[0],
            points: points.to_vec(),
            size: 4.0,
            text: String::new(),
        }
    }

    #[test]
    fn erases_only_what_has_ink_there() {
        let frame = shape(Tool::Frame, &[(0.0, 0.0), (100.0, 60.0)]);
        assert!(frame.is_near((50.0, 2.0)) && frame.is_near((104.0, 30.0)));
        assert!(!frame.is_near((50.0, 30.0)));
        let oval = shape(Tool::Oval, &[(0.0, 0.0), (100.0, 60.0)]);
        assert!(oval.is_near((50.0, 3.0)) && !oval.is_near((2.0, 2.0)));
        let dot = shape(Tool::Pen, &[(10.0, 10.0)]);
        assert!(dot.is_near((15.0, 15.0)) && !dot.is_near((30.0, 10.0)));
        // A marker is wider than what it was drawn with.
        let marker = shape(Tool::Marker, &[(0.0, 0.0), (100.0, 0.0)]);
        assert!(marker.is_near((50.0, 15.0)) && !marker.is_near((50.0, 17.0)));
    }

    #[test]
    fn takes_back_whole_steps() {
        let mut sheet = Sheet::default();
        let (a, b) = (
            shape(Tool::Pen, &[(1.0, 1.0)]),
            shape(Tool::Pen, &[(2.0, 2.0)]),
        );
        sheet.change(vec![a.clone()]);
        sheet.change(vec![a.clone(), b.clone()]);
        sheet.change(Vec::new());
        sheet.undo();
        assert_eq!(sheet.shapes, [a.clone(), b]);
        sheet.undo();
        sheet.redo();
        sheet.undo();
        assert_eq!(sheet.shapes, [a]);
        // Something new leaves no way forward.
        sheet.change(Vec::new());
        sheet.redo();
        assert!(sheet.shapes.is_empty() && sheet.past.len() == 2);
    }

    #[test]
    fn points_an_arrow_the_way_it_was_drawn() {
        let (left, right) = head((0.0, 0.0), (100.0, 0.0), 4.0).unwrap();
        assert!(left.0 < 100.0 && right.0 < 100.0 && left.1 * right.1 < 0.0);
        assert!((left.0 - right.0).abs() < 1e-9);
        assert!(head((5.0, 5.0), (5.0, 5.2), 4.0).is_none());
    }
}
