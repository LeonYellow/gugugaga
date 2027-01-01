//! What a page consists of, described anew whenever something changes. [`crate::tree`] compares the
//! descriptions and touches only the views that differ.

use std::ops::Range;
use std::rc::Rc;
use taffy::prelude::*;
use taffy::{Overflow, Point};

use crate::list::List;
use crate::menu;
use crate::native::Native;
use crate::theme::Rgba;
use crate::thumb::Thumb;

/// Called on the main thread. The owner makes sure that it may change things then.
pub type Handler<E> = Rc<dyn Fn(E)>;

/// How and where something was clicked.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Click {
    pub count: usize,
    pub command: bool,
    pub shift: bool,
    pub option: bool,
    pub control: bool,
    /// From the top left corner of what was clicked.
    pub x: f64,
    pub y: f64,
}

/// A press that moves. `x` and `y` are how far it is from where it began.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Drag {
    pub x: f64,
    pub y: f64,
    /// Where the pointer is in the window, from its top left corner.
    pub at: (f64, f64),
    /// The first of its moves, and the last.
    pub began: bool,
    pub ended: bool,
}

/// Keys a text field leaves to its owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Enter {
        command: bool,
        shift: bool,
        option: bool,
    },
    Escape,
    Up,
    Down,
    /// ⌘↑ and ⌘↓: to the beginning and the end.
    First,
    Last,
    Tab,
    BackTab,
    /// Backspace in a field that is empty already.
    BackspaceAtStart,
    /// Backspace or Delete while Shift is held, which takes the chosen line of a list away.
    ShiftDelete,
}

/// What a container looks like. Nothing here takes memory for pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    pub background: Option<Rgba>,
    pub hover: Option<Rgba>,
    pub pressed: Option<Rgba>,
    pub border: Option<Rgba>,
    pub radius: f64,
    pub opacity: f64,
    pub shadow: bool,
    /// Brief entrance for transient surfaces, never repeated for streamed updates.
    pub fade_in: bool,
    pub clips: bool,
}

impl Default for Look {
    fn default() -> Self {
        Self {
            background: None,
            hover: None,
            pressed: None,
            border: None,
            radius: 0.0,
            opacity: 1.0,
            shadow: false,
            fade_in: false,
            clips: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Cursor {
    Arrow,
    Hand,
    Text,
    ResizeColumns,
    ResizeRows,
}

/// What a container does when the pointer meets it.
#[derive(Clone, Default)]
pub struct Acts {
    pub click: Option<Handler<Click>>,
    pub menu: Option<Rc<dyn Fn() -> Vec<menu::Item>>>,
    /// Any click opens the menu, right below, and not only one with the other button.
    pub opens: bool,
    pub drag: Option<Handler<Drag>>,
    pub hover: Option<Handler<bool>>,
    /// A click with the button in the middle.
    pub middle: Option<Handler<Click>>,
    /// Moves the window when it is dragged, like a title bar.
    pub moves_window: bool,
    /// Files dropped from another program.
    pub drop: Option<Handler<Vec<String>>>,
    /// How far somebody scrolls sideways over it. The other way goes to whatever it lies in.
    pub wheel: Option<Handler<f64>>,
    /// How far somebody scrolls over it both ways, which nothing below hears of then.
    pub scrolls: Option<Handler<(f64, f64)>>,
    /// What nothing under the pointer scrolls for moves the largest thing in it that scrolls.
    pub shares_wheel: bool,
    /// How much larger two fingers make it, as a share of what it is.
    pub pinch: Option<Handler<f64>>,
    pub cursor: Option<Cursor>,
    /// Where nothing is in it, the pointer reaches what lies below.
    pub through: bool,
}

impl Acts {
    pub fn any(&self) -> bool {
        self.click.is_some()
            || self.menu.is_some()
            || self.drag.is_some()
            || self.hover.is_some()
            || self.drop.is_some()
            || self.wheel.is_some()
            || self.middle.is_some()
            || self.scrolls.is_some()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Thickness {
    #[default]
    Regular,
    Medium,
    Semibold,
    Bold,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Align {
    #[default]
    Start,
    Center,
    End,
}

/// A stretch of text that looks the same.
#[derive(Clone, Debug, PartialEq)]
pub struct Span {
    pub text: String,
    pub color: Option<Rgba>,
    pub background: Option<Rgba>,
    pub thickness: Option<Thickness>,
    pub mono: bool,
    pub italic: bool,
    pub strike: bool,
    pub underline: bool,
    /// Where a click leads, in text that can be selected.
    pub link: Option<String>,
}

pub fn span(text: impl Into<String>) -> Span {
    Span {
        text: text.into(),
        color: None,
        background: None,
        thickness: None,
        mono: false,
        italic: false,
        strike: false,
        underline: false,
        link: None,
    }
}

impl Span {
    pub fn color(mut self, color: Rgba) -> Self {
        self.color = Some(color);
        self
    }
    pub fn background(mut self, color: Rgba) -> Self {
        self.background = Some(color);
        self
    }
    pub fn thickness(mut self, thickness: Thickness) -> Self {
        self.thickness = Some(thickness);
        self
    }
    pub fn mono(mut self) -> Self {
        self.mono = true;
        self
    }
    pub fn strike(mut self) -> Self {
        self.strike = true;
        self
    }
}

/// Text that is only read. It cannot be selected; that takes a [`crate::rich`] view.
#[derive(Clone, Debug, PartialEq)]
pub struct Words {
    pub spans: Vec<Span>,
    pub size: f64,
    pub thickness: Thickness,
    pub mono: bool,
    pub color: Rgba,
    /// The most lines it may take; more end in dots. Zero is any number.
    pub lines: usize,
    pub align: Align,
}

impl Words {
    pub fn plain(&self) -> String {
        self.spans.iter().map(|it| it.text.as_str()).collect()
    }
}

/// Text to read, select and copy, paragraph by paragraph.
#[derive(Clone)]
pub struct Rich {
    pub paragraphs: Rc<Vec<Paragraph>>,
    pub color: Rgba,
    pub links: Rgba,
    /// Long lines go on in the next one. Otherwise the text can be moved sideways.
    pub wraps: bool,
    pub follow: Option<Handler<String>>,
    /// Hears which paragraphs somebody picked beside the text: the first of them, and the last.
    pub picked: Option<Handler<(usize, usize)>>,
    pub offer: Option<Offer>,
    /// What its menu begins with, before what the system knows to do with text.
    pub menu: Option<Rc<dyn Fn(Pointed) -> Vec<menu::Item>>>,
}

/// What the pointer was on when a menu was opened over text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pointed {
    pub selected: Option<Selected>,
    pub link: Option<String>,
}

/// Text that somebody selected, and the first and the last paragraph it is from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selected {
    pub text: String,
    pub first: usize,
    pub last: usize,
}

/// Something that can be done with selected text. The menu of the system gets it as well.
#[derive(Clone)]
pub struct Offer {
    pub title: String,
    pub symbol: String,
    /// As it is written, such as `⇧⌘L`.
    pub shortcut: String,
    pub act: Handler<Selected>,
}

/// What stands beside a paragraph and lies behind it, like the numbers of a line of code.
#[derive(Clone, Debug, PartialEq)]
pub struct Margin {
    /// Behind all of it, and behind what is beside it.
    pub back: Option<Rgba>,
    pub beside: Option<Rgba>,
    /// Each ends so far from the left edge.
    pub notes: Vec<(f64, String)>,
    pub color: Rgba,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Paragraph {
    pub spans: Vec<Span>,
    pub size: f64,
    pub line_height: f64,
    pub thickness: Thickness,
    /// A bullet or a number before its first line.
    pub marker: Option<String>,
    /// How far it is set in, and the room above it.
    pub inset: f64,
    pub above: f64,
    pub align: Align,
    pub margin: Option<Rc<Margin>>,
    /// Code in the font of an editor, or in the system's own when it has no name.
    pub code: Option<Rc<str>>,
}

impl Paragraph {
    pub fn new(spans: Vec<Span>, size: f64, line_height: f64) -> Self {
        Self {
            spans,
            size,
            line_height,
            thickness: Thickness::Regular,
            marker: None,
            inset: 0.0,
            above: 0.0,
            align: Align::Start,
            margin: None,
            code: None,
        }
    }
}

/// How much of something is used up, as a part of a circle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ring {
    /// From 0 to 1.
    pub share: f64,
    pub color: Rgba,
    pub rest: Rgba,
}

/// A line or a dot, by points from the top left corner of what they are drawn in.
#[derive(Clone, Debug, PartialEq)]
pub enum Stroke {
    Line {
        points: Vec<(f64, f64)>,
        color: Rgba,
        width: f64,
        /// How far its corners are rounded.
        round: f64,
    },
    Dot {
        at: (f64, f64),
        radius: f64,
        color: Rgba,
    },
    /// Drawn by hand, through all of its points and round at both ends.
    Ink {
        points: Vec<(f64, f64)>,
        color: Rgba,
        width: f64,
    },
    /// A box between two corners, or the ellipse in it.
    Outline {
        from: (f64, f64),
        to: (f64, f64),
        color: Rgba,
        width: f64,
        oval: bool,
    },
    /// Text that begins there.
    Letters {
        at: (f64, f64),
        text: String,
        size: f64,
        color: Rgba,
    },
}

/// A symbol of the system's own set, or a picture given as a file's content.
#[derive(Clone, Debug, PartialEq)]
pub struct Icon {
    pub name: String,
    pub art: Option<Rc<Vec<u8>>>,
    pub size: f64,
    pub thickness: Thickness,
    pub color: Option<Rgba>,
}

#[derive(Clone)]
pub struct Field {
    pub value: String,
    pub placeholder: String,
    pub size: f64,
    pub mono: bool,
    pub color: Rgba,
    pub soft: Rgba,
    /// Shows dots instead of what is typed.
    pub secret: bool,
    pub enabled: bool,
    /// More than one line, which takes a scroll view and grows with its text.
    pub multiline: bool,
    /// Enables macOS continuous spell checking, autocorrect, and text replacement.
    pub spellcheck: bool,
    /// Takes the keyboard when it appears.
    pub focused: bool,
    pub changed: Option<Handler<String>>,
    /// True keeps the key from doing what it does in a text field.
    pub key: Option<Rc<dyn Fn(Key) -> bool>>,
    /// Pictures and files that were pasted; true when they were taken.
    pub pasted: Option<Rc<dyn Fn(Pasted) -> bool>>,
    pub blurred: Option<Handler<()>>,
    /// Hears the text and where the caret is, in UTF-16 units, whenever either changes. Only for more
    /// than one line, and instead of `changed`.
    pub edited: Option<Handler<(String, usize)>>,
    /// Puts the caret there whenever the number changes.
    pub caret: Option<(u64, usize)>,
    /// What is chosen in a single line when it takes the keyboard, instead of all of it, and when the
    /// caret is put somewhere.
    pub chosen: Option<Range<usize>>,
    /// Multiline Enter behavior hint for platforms with async key dispatch (Windows WebView2):
    /// `None` / `Some("enter")` submits on plain Enter, `Some("mod-enter")` on Ctrl/Cmd+Enter,
    /// `Some("shift-enter")` on Shift+Enter. Non-matching Enter combos insert a newline natively.
    pub enter_mode: Option<&'static str>,
}

/// What the clipboard held.
#[derive(Clone, Debug, PartialEq)]
pub enum Pasted {
    Files(Vec<String>),
    /// As PNG.
    Picture(Vec<u8>),
    /// Plain text (returned to default paste when the handler returns `false`).
    Text(String),
}

#[derive(Clone)]
pub struct Switch {
    pub on: bool,
    pub enabled: bool,
    pub changed: Option<Handler<bool>>,
}

#[derive(Clone)]
pub enum Content {
    Group(Vec<Element>),
    Words(Words),
    Rich(Rich),
    Icon(Icon),
    Picture(Rc<Thumb>),
    Ring(Ring),
    /// Drawn over each other, in this order.
    Sketch(Rc<Vec<Stroke>>),
    Field(Field),
    Switch(Switch),
    Scroll {
        parts: Vec<Element>,
        /// The part of this key is brought into sight when it becomes another one.
        reveal: Option<String>,
    },
    List(List),
    Native(Rc<dyn Native>),
    Spinner,
}

#[derive(Clone)]
pub struct Element {
    /// Tells siblings of the same kind apart when they move.
    pub(crate) key: Option<String>,
    /// What tests and assistive programs know it by.
    pub(crate) name: Option<String>,
    pub(crate) hint: Option<String>,
    pub(crate) style: Style,
    pub(crate) look: Look,
    pub(crate) acts: Acts,
    pub(crate) content: Content,
}

fn element(content: Content) -> Element {
    Element {
        key: None,
        name: None,
        hint: None,
        style: Style {
            flex_shrink: 0.0,
            // What lies over a part is placed within it, and not within the whole window.
            position: Position::Relative,
            ..Style::default()
        },
        look: Look::default(),
        acts: Acts::default(),
        content,
    }
}

fn group(direction: FlexDirection, children: Vec<Element>) -> Element {
    let mut group = element(Content::Group(children));
    group.style.flex_direction = direction;
    group
}

/// Children side by side, centred on their height.
pub fn row(children: impl IntoIterator<Item = Element>) -> Element {
    let mut row = group(FlexDirection::Row, children.into_iter().collect());
    row.style.align_items = AlignItems::CENTER;
    row
}

/// Children one below the other, as wide as the column.
pub fn column(children: impl IntoIterator<Item = Element>) -> Element {
    group(FlexDirection::Column, children.into_iter().collect())
}

/// Children on top of each other, each as large as the whole.
pub fn stack(children: impl IntoIterator<Item = Element>) -> Element {
    group(
        FlexDirection::Column,
        children
            .into_iter()
            .enumerate()
            .map(|(at, it)| if at == 0 { it.grow() } else { it.cover() })
            .collect(),
    )
}

pub fn words(text: impl Into<String>, size: f64, color: Rgba) -> Element {
    spans(vec![span(text)], size, color)
}

pub fn spans(spans: Vec<Span>, size: f64, color: Rgba) -> Element {
    let mut words = element(Content::Words(Words {
        spans,
        size,
        thickness: Thickness::default(),
        mono: false,
        color,
        lines: 1,
        align: Align::default(),
    }));
    // A long line gives way to its neighbours and ends in dots.
    words.style.flex_shrink = 1.0;
    words.style.min_size.width = length(0.0);
    words
}

/// Text that can be selected. It is as wide as its room and as high as it needs.
pub fn rich(text: Rich) -> Element {
    let mut rich = element(Content::Rich(text));
    rich.style.flex_shrink = 1.0;
    rich.style.min_size.width = length(0.0);
    rich
}

/// A picture from a file, no larger than this and as wide as it is high in proportion.
pub fn thumb(picture: Rc<Thumb>, width: f64, height: f64) -> Element {
    let fit = (width / picture.width)
        .min(height / picture.height)
        .min(1.0);
    let (width, height) = (picture.width * fit, picture.height * fit);
    element(Content::Picture(picture)).size(width, height)
}

pub fn ring(ring: Ring, size: f64) -> Element {
    element(Content::Ring(ring)).size(size, size)
}

/// Lines and dots in so much room.
pub fn sketch(strokes: Vec<Stroke>, width: f64, height: f64) -> Element {
    element(Content::Sketch(Rc::new(strokes))).size(width, height)
}

/// A symbol from SF Symbols.
pub fn icon(name: impl Into<String>, size: f64, color: Rgba) -> Element {
    element(Content::Icon(Icon {
        name: name.into(),
        art: None,
        size,
        thickness: Thickness::default(),
        color: Some(color),
    }))
}

/// A picture from a file's content, in its own colours unless one is given.
pub fn picture(name: impl Into<String>, art: Rc<Vec<u8>>, size: f64) -> Element {
    element(Content::Icon(Icon {
        name: name.into(),
        art: Some(art),
        size,
        thickness: Thickness::default(),
        color: None,
    }))
}

pub fn spinner(size: f64) -> Element {
    element(Content::Spinner).width(size).height(size)
}

pub fn native(view: Rc<dyn Native>) -> Element {
    let mut native = element(Content::Native(view));
    native.style.flex_grow = 1.0;
    native.style.flex_shrink = 1.0;
    native.style.flex_basis = length(0.0);
    native.style.min_size = Size::zero();
    native
}

pub fn field(field: Field) -> Element {
    let mut element = element(Content::Field(field));
    element.style.flex_grow = 1.0;
    element.style.flex_shrink = 1.0;
    element.style.min_size.width = length(0.0);
    element
}

pub fn switch(switch: Switch) -> Element {
    element(Content::Switch(switch))
}

/// A column that scrolls when it is higher than its room.
pub fn scroll(children: impl IntoIterator<Item = Element>) -> Element {
    let mut scroll = element(Content::Scroll {
        parts: children.into_iter().collect(),
        reveal: None,
    });
    scroll.style.flex_direction = FlexDirection::Column;
    scroll.style.overflow = Point {
        x: Overflow::Hidden,
        y: Overflow::Scroll,
    };
    scroll.style.flex_grow = 1.0;
    scroll.style.flex_shrink = 1.0;
    scroll.style.flex_basis = length(0.0);
    scroll.style.min_size = Size::zero();
    scroll
}

/// A row that scrolls sideways when it is wider than its room.
pub fn sideways(children: impl IntoIterator<Item = Element>) -> Element {
    let mut row = scroll(children);
    row.style.flex_direction = FlexDirection::Row;
    row.style.align_items = AlignItems::STRETCH;
    row.style.overflow = Point {
        x: Overflow::Scroll,
        y: Overflow::Hidden,
    };
    row
}

pub fn list(list: List) -> Element {
    let mut element = element(Content::List(list));
    element.style.flex_grow = 1.0;
    element.style.flex_shrink = 1.0;
    element.style.flex_basis = length(0.0);
    element.style.min_size = Size::zero();
    element
}

/// Takes the room its neighbours leave.
pub fn space() -> Element {
    row([]).grow()
}

/// A hairline across a column.
pub fn line(color: Rgba) -> Element {
    row([]).height(1.0).background(color)
}

/// A hairline down a row.
pub fn upright_line(color: Rgba) -> Element {
    let mut line = row([]).width(1.0).background(color);
    line.style.align_self = Some(AlignSelf::STRETCH);
    line
}

impl Element {
    pub fn key(mut self, key: impl Into<String>) -> Self {
        self.key = Some(key.into());
        self
    }
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }
    /// Shown when the pointer rests on it.
    pub fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    // ---- room ----

    pub fn width(mut self, width: f64) -> Self {
        self.style.size.width = length(width as f32);
        self
    }
    pub fn height(mut self, height: f64) -> Self {
        self.style.size.height = length(height as f32);
        self
    }
    pub fn size(self, width: f64, height: f64) -> Self {
        self.width(width).height(height)
    }
    pub fn full_width(mut self) -> Self {
        self.style.size.width = percent(1.0);
        self
    }
    pub fn min_width(mut self, width: f64) -> Self {
        self.style.min_size.width = length(width as f32);
        self
    }
    pub fn max_width(mut self, width: f64) -> Self {
        self.style.max_size.width = length(width as f32);
        self
    }
    pub fn min_height(mut self, height: f64) -> Self {
        self.style.min_size.height = length(height as f32);
        self
    }
    pub fn max_height(mut self, height: f64) -> Self {
        self.style.max_size.height = length(height as f32);
        self
    }
    /// Takes the room that is left, and gives way when there is none.
    pub fn grow(mut self) -> Self {
        self.style.flex_grow = 1.0;
        self.style.flex_shrink = 1.0;
        self.style.flex_basis = length(0.0);
        self.style.min_size = Size::zero();
        self
    }
    /// Something that scrolls sideways, but only when there is no room for all that is in it.
    pub fn as_wide_as_needed(mut self) -> Self {
        self.style.flex_grow = 0.0;
        self.style.flex_basis = auto();
        self
    }
    /// Something that scrolls as high as what is in it, but no higher than this.
    pub fn up_to(mut self, height: f64) -> Self {
        self.style.flex_grow = 0.0;
        self.style.flex_basis = auto();
        self.max_height(height)
    }
    /// A share of the room compared to its growing neighbours.
    pub fn share(mut self, share: f64) -> Self {
        self = self.grow();
        self.style.flex_grow = share as f32;
        self
    }
    pub fn shrink(mut self) -> Self {
        self.style.flex_shrink = 1.0;
        self.style.min_size.width = length(0.0);
        self
    }
    pub fn gap(mut self, gap: f64) -> Self {
        self.style.gap = Size {
            width: length(gap as f32),
            height: length(gap as f32),
        };
        self
    }
    pub fn padding(self, all: f64) -> Self {
        self.pad(all, all, all, all)
    }
    pub fn pad_x(mut self, x: f64) -> Self {
        self.style.padding.left = length(x as f32);
        self.style.padding.right = length(x as f32);
        self
    }
    pub fn pad_y(mut self, y: f64) -> Self {
        self.style.padding.top = length(y as f32);
        self.style.padding.bottom = length(y as f32);
        self
    }
    pub fn pad(mut self, top: f64, right: f64, bottom: f64, left: f64) -> Self {
        self.style.padding = Rect {
            top: length(top as f32),
            right: length(right as f32),
            bottom: length(bottom as f32),
            left: length(left as f32),
        };
        self
    }
    /// Goes on in another line when a row is full.
    pub fn wrap(mut self) -> Self {
        self.style.flex_wrap = FlexWrap::Wrap;
        self
    }
    pub fn align(mut self, align: Align) -> Self {
        self.style.align_items = match align {
            Align::Start => AlignItems::FLEX_START,
            Align::Center => AlignItems::CENTER,
            Align::End => AlignItems::FLEX_END,
        };
        self
    }
    pub fn stretch(mut self) -> Self {
        self.style.align_items = AlignItems::STRETCH;
        self
    }
    /// Where its children go along the row or column.
    pub fn justify(mut self, align: Align) -> Self {
        self.style.justify_content = match align {
            Align::Start => JustifyContent::FLEX_START,
            Align::Center => JustifyContent::CENTER,
            Align::End => JustifyContent::FLEX_END,
        };
        self
    }
    pub fn align_self(mut self, align: Align) -> Self {
        self.style.align_self = Some(match align {
            Align::Start => AlignSelf::FLEX_START,
            Align::Center => AlignSelf::CENTER,
            Align::End => AlignSelf::FLEX_END,
        });
        self
    }
    /// Lies over its parent at these distances from its edges, out of its neighbours' way.
    pub fn place(
        mut self,
        top: Option<f64>,
        right: Option<f64>,
        bottom: Option<f64>,
        left: Option<f64>,
    ) -> Self {
        let edge = |it: Option<f64>| it.map_or_else(auto, |it| length(it as f32));
        self.style.position = Position::Absolute;
        self.style.inset = Rect {
            top: edge(top),
            right: edge(right),
            bottom: edge(bottom),
            left: edge(left),
        };
        self
    }
    /// Covers its parent.
    pub fn cover(self) -> Self {
        self.place(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
    }

    // ---- looks ----

    pub fn background(mut self, color: Rgba) -> Self {
        self.look.background = Some(color);
        self
    }
    pub fn background_if(self, on: bool, color: Rgba) -> Self {
        if on {
            self.background(color)
        } else {
            self
        }
    }
    pub fn hover(mut self, color: Rgba) -> Self {
        self.look.hover = Some(color);
        self
    }
    pub fn pressed(mut self, color: Rgba) -> Self {
        self.look.pressed = Some(color);
        self
    }
    pub fn border(mut self, color: Rgba) -> Self {
        self.look.border = Some(color);
        self
    }
    pub fn radius(mut self, radius: f64) -> Self {
        self.look.radius = radius;
        self
    }
    pub fn fade_in(mut self) -> Self {
        self.look.fade_in = true;
        self
    }
    pub fn opacity(mut self, opacity: f64) -> Self {
        self.look.opacity = opacity;
        self
    }
    pub fn shadow(mut self) -> Self {
        self.look.shadow = true;
        self
    }
    pub fn clip(mut self) -> Self {
        self.look.clips = true;
        self
    }

    // ---- text ----

    fn words(mut self, change: impl FnOnce(&mut Words)) -> Self {
        if let Content::Words(words) = &mut self.content {
            change(words);
        }
        self
    }
    pub fn thickness(mut self, thickness: Thickness) -> Self {
        if let Content::Icon(icon) = &mut self.content {
            icon.thickness = thickness;
        }
        self.words(|it| it.thickness = thickness)
    }
    pub fn medium(self) -> Self {
        self.thickness(Thickness::Medium)
    }
    pub fn semibold(self) -> Self {
        self.thickness(Thickness::Semibold)
    }
    pub fn mono(self) -> Self {
        self.words(|it| it.mono = true)
    }
    /// The most lines text may take. Zero is any number.
    pub fn lines(self, lines: usize) -> Self {
        self.words(|it| it.lines = lines)
    }
    pub fn text_align(self, align: Align) -> Self {
        self.words(|it| it.align = align)
    }
    /// Gives a picture one colour.
    pub fn tint(mut self, color: Rgba) -> Self {
        if let Content::Icon(icon) = &mut self.content {
            icon.color = Some(color);
        }
        self
    }

    // ---- what it does ----

    pub fn on_click(mut self, act: Handler<Click>) -> Self {
        self.acts.click = Some(act);
        self
    }
    pub fn on_menu(mut self, items: Rc<dyn Fn() -> Vec<menu::Item>>) -> Self {
        self.acts.menu = Some(items);
        self
    }
    /// Makes it a button for a menu.
    pub fn opens(mut self, items: Rc<dyn Fn() -> Vec<menu::Item>>) -> Self {
        self.acts.menu = Some(items);
        self.acts.opens = true;
        self
    }
    pub fn on_drag(mut self, act: Handler<Drag>) -> Self {
        self.acts.drag = Some(act);
        self
    }
    pub fn on_hover(mut self, act: Handler<bool>) -> Self {
        self.acts.hover = Some(act);
        self
    }
    pub fn on_middle(mut self, act: Handler<Click>) -> Self {
        self.acts.middle = Some(act);
        self
    }
    pub fn on_scroll(mut self, act: Handler<(f64, f64)>) -> Self {
        self.acts.scrolls = Some(act);
        self
    }
    /// Makes the largest thing in it scroll wherever the pointer is, unless what is there scrolls itself.
    pub fn shares_wheel(mut self) -> Self {
        self.acts.shares_wheel = true;
        self
    }
    pub fn on_pinch(mut self, act: Handler<f64>) -> Self {
        self.acts.pinch = Some(act);
        self
    }
    pub fn on_wheel(mut self, act: Handler<f64>) -> Self {
        self.acts.wheel = Some(act);
        self
    }
    pub fn on_drop(mut self, act: Handler<Vec<String>>) -> Self {
        self.acts.drop = Some(act);
        self
    }
    /// It lies over something else, and only what is in it can be clicked.
    pub fn lets_through(mut self) -> Self {
        self.acts.through = true;
        self
    }
    /// Lets the window be moved by it.
    pub fn drags_window(mut self) -> Self {
        self.acts.moves_window = true;
        self
    }
    /// Adds a child after the others.
    pub fn with(mut self, child: Self) -> Self {
        if let Content::Group(parts) | Content::Scroll { parts, .. } = &mut self.content {
            parts.push(child);
        }
        self
    }
    /// Which part of something that scrolls has to be in sight, by its key.
    pub fn reveals(mut self, key: Option<String>) -> Self {
        if let Content::Scroll { reveal, .. } = &mut self.content {
            *reveal = key;
        }
        self
    }
    /// The same, if there is one.
    pub fn with_some(self, child: Option<Self>) -> Self {
        match child {
            Some(child) => self.with(child),
            None => self,
        }
    }
    pub fn cursor(mut self, cursor: Cursor) -> Self {
        self.acts.cursor = Some(cursor);
        self
    }
}
