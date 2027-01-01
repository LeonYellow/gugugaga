//! Keeps views in step with descriptions: finds what belongs together, changes what differs, and
//! gives everything its place.

use objc2::rc::Retained;
use objc2::MainThreadMarker;
use objc2_app_kit::*;
use objc2_foundation::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use taffy::prelude::{
    length, AlignItems, AvailableSpace, FlexDirection, NodeId, Size, Style, TaffyTree,
};
use taffy::{compute_leaf_layout, LayoutInput, LayoutOutput};

use crate::element::*;
use crate::list::ListState;
use crate::native::Native;
use crate::platform::{MainThread, Size as ViewSize, View};
use crate::rich::RichView;
use crate::scroller::Scroller;
use crate::text;
use crate::thumb::Thumb;
use crate::views::{Action, Area, Label, Pane, RingView, SketchView, Watcher};
use crate::zoom;

/// What decides how large a leaf wants to be.
enum Measure {
    Words {
        text: Retained<NSAttributedString>,
        size: f64,
        lines: usize,
    },
    Fixed(NSSize),
    Area(Retained<Area>),
    Rich(Retained<RichView>),
}

enum Mounted {
    Pane(Retained<Pane>),
    Label {
        view: Retained<Label>,
        words: Words,
    },
    Rich(Retained<RichView>),
    Icon {
        view: Retained<NSImageView>,
        icon: Icon,
    },
    Picture {
        view: Retained<NSImageView>,
        picture: Rc<Thumb>,
    },
    Ring(Retained<RingView>),
    Sketch(Retained<SketchView>),
    Field {
        view: Retained<NSTextField>,
        watcher: Retained<Watcher>,
        field: Box<Field>,
    },
    Area {
        scroll: Retained<NSScrollView>,
        view: Retained<Area>,
        watcher: Retained<Watcher>,
        field: Box<Field>,
    },
    Switch {
        view: Retained<NSSwitch>,
        action: Retained<Action>,
    },
    Scroll {
        view: Retained<NSScrollView>,
        inside: Retained<Pane>,
        reveal: Option<String>,
        /// What was brought into sight last, and how wide and high the room for it was.
        revealed: RefCell<Option<(String, NSSize)>>,
    },
    List {
        view: Retained<NSScrollView>,
        state: Rc<ListState>,
    },
    Native {
        native: Rc<dyn Native>,
        view: Retained<NSView>,
    },
    Spinner(Retained<NSProgressIndicator>),
}

struct Node {
    id: NodeId,
    key: Option<String>,
    name: Option<String>,
    hint: Option<String>,
    style: Style,
    mounted: Mounted,
    children: Vec<Node>,
}

/// One part of what a tree shows, for tests and for programs that read the interface.
#[derive(Clone, Debug, PartialEq)]
pub struct Seen {
    pub depth: usize,
    pub kind: &'static str,
    pub name: Option<String>,
    pub text: String,
    /// In what the window holds, from its top left corner.
    pub frame: (f64, f64, f64, f64),
    pub clicks: bool,
}

pub struct Tree {
    main: MainThreadMarker,
    host: Retained<NSView>,
    layout: TaffyTree<Measure>,
    root: Option<Node>,
    /// Where the root was last laid out, to do nothing when nothing changed.
    room: Option<(f64, Option<f64>, Option<f64>)>,
    dirty: bool,
    /// Whoever wants the keyboard once everything is in place.
    focus: Option<Retained<NSView>>,
    /// What is chosen in it then.
    chosen: Option<Range<usize>>,
    /// Which node has each native view. One that moves gets a new node before the old one goes.
    holders: HashMap<*const NSView, NodeId>,
}

impl Tree {
    pub fn new(main: MainThread, host: View) -> Self {
        let mut layout = TaffyTree::new();
        // `place()` already snaps edges to physical pixels via `zoom::edge` / `zoom::next`.
        // Disabling taffy's internal rounding pass avoids double-rounding and sidesteps a
        // taffy 0.16.1 bug where unmounted `Position::Absolute` nodes can leave stale keys in
        // ancestor `hoisted_children` during `round_layout`.
        layout.disable_rounding();
        Self {
            main: main.marker(),
            host: host.into_ns(),
            layout,
            root: None,
            room: None,
            dirty: true,
            focus: None,
            chosen: None,
            holders: HashMap::new(),
        }
    }

    /// Tears down all mounted views and resets the layout tree after an unexpected panic.
    pub fn reset(&mut self) {
        if let Some(root) = self.root.take() {
            self.drop_node(root);
        }
        self.layout = TaffyTree::new();
        self.layout.disable_rounding();
        self.room = None;
        self.dirty = true;
        self.focus = None;
        self.chosen = None;
        self.holders.clear();
    }

    /// Reuse only passive views. Keep all editing, scrolling and selection state
    /// tied to the original row, never a subsequent one at the same position.
    pub(crate) fn reusable(&self) -> bool {
        fn passive(node: &Node) -> bool {
            match &node.mounted {
                Mounted::Pane(view) => view.at_rest() && node.children.iter().all(passive),
                Mounted::Icon { .. } | Mounted::Label { .. } => true,
                Mounted::Rich(view) => view.wraps() && NSText::selectedRange(view).length == 0,
                _ => false,
            }
        }
        self.focus.is_none() && self.root.as_ref().is_some_and(passive)
    }

    /// Changes the views to what `element` describes. They move at the next [`Self::arrange`].
    pub fn show(&mut self, element: Element) {
        let element = wrapped(element);
        let root = match self.root.take() {
            Some(node) if fits(&node, &element) => self.update(node, element),
            before => {
                if let Some(before) = before {
                    self.drop_node(before);
                }
                let node = self.mount(element);
                self.host.addSubview(node.view());
                node
            }
        };
        self.root = Some(root);
    }

    /// Gives everything its place in this much room, and says how high it is.
    pub fn arrange(&mut self, width: f64, height: Option<f64>) -> f64 {
        let Some(root) = &self.root else { return 0.0 };
        let id = root.id;
        let now = Some((width, height, zoom::dot()));
        if self.dirty || self.room != now || self.layout.dirty(id).unwrap_or(true) {
            let mut style = root.style.clone();
            style.size.width = length(width as f32);
            if let Some(height) = height {
                style.size.height = length(height as f32);
            }
            if self.layout.style(id).ok() != Some(&style) {
                let _ = self.layout.set_style(id, style);
            }
            let room = Size {
                width: AvailableSpace::Definite(width as f32),
                height: height.map_or(AvailableSpace::MaxContent, |it| {
                    AvailableSpace::Definite(it as f32)
                }),
            };
            let _ = self.layout.compute_layout_with_measure(id, room, measured);
            self.room = now;
            self.dirty = false;
            place(&self.layout, root, (0.0, 0.0));
        }
        if let Some(view) = self.focus.take() {
            if let Some(window) = view.window() {
                let line = view.downcast_ref::<NSTextField>();
                let editor = || line.and_then(|it| it.currentEditor());
                // One that is typed in already would select what was just written.
                if editor().is_none() {
                    window.makeFirstResponder(Some(&view));
                }
                let editor = editor();
                if let (Some(chosen), Some(editor)) = (self.chosen.take(), editor) {
                    let end = chosen.end.min(editor.string().length());
                    let start = chosen.start.min(end);
                    editor.setSelectedRange(NSRange::new(start, end - start));
                }
            } else {
                self.focus = Some(view);
            }
        }
        self.layout
            .layout(id)
            .map_or(0.0, |it| f64::from(it.size.height))
    }

    pub fn see(&self) -> Vec<Seen> {
        let mut all = Vec::new();
        if let Some(root) = &self.root {
            root.see(0, &mut all);
        }
        all
    }

    /// The view of the part with this name, or else the first that says exactly this.
    pub fn find(&self, name: &str) -> Option<View> {
        self.find_ns(name).map(View::from_ns)
    }

    /// The last part with this name, where there are several.
    pub fn find_last(&self, name: &str) -> Option<View> {
        self.find_last_ns(name).map(View::from_ns)
    }

    fn find_ns(&self, name: &str) -> Option<Retained<NSView>> {
        let root = self.root.as_ref()?;
        root.find(&|node| node.name.as_deref() == Some(name))
            .or_else(|| root.find(&|node| node.mounted.says(name)))
    }

    fn find_last_ns(&self, name: &str) -> Option<Retained<NSView>> {
        let mut all = Vec::new();
        let named = |node: &Node| node.name.as_deref() == Some(name);
        self.root.as_ref()?.gather(&named, false, &mut all);
        all.pop()
    }

    /// Gives the keyboard to the field of this name. False when it is not there.
    pub fn focus(&self, name: &str) -> bool {
        let Some(view) = self.find_ns(name) else {
            return false;
        };
        let view = match view.clone().downcast::<NSScrollView>() {
            Ok(scroll) => scroll.documentView().unwrap_or(view),
            Err(_) => view,
        };
        view.window()
            .is_some_and(|it| it.makeFirstResponder(Some(&view)))
    }

    /// Puts something else where text is selected in a field of several lines, as if it had been typed.
    /// `change` gets what is selected, and says what stands there then and how many UTF-16 units of that
    /// come after the caret.
    pub fn rewrite(&self, name: &str, change: impl FnOnce(&str) -> (String, usize)) -> bool {
        let area = self.find_ns(name).and_then(|it| it.downcast::<Area>().ok());
        let Some(area) = area else {
            return false;
        };
        area.rewrite(change);
        self.focus(name)
    }

    /// Where the part of this key is in the view of this tree: its top left corner, width and height.
    pub fn frame(&self, key: &str) -> Option<(f64, f64, f64, f64)> {
        let view = self
            .root
            .as_ref()?
            .find(&|node| node.key.as_deref() == Some(key))?;
        view.window()?;
        let whole = view.convertRect_toView(view.bounds(), Some(&self.host));
        let (at, size) = (whole.origin, whole.size);
        Some((at.x, at.y, size.width, size.height))
    }

    /// Shows everything `by` times as large, and says how much room there is then.
    pub fn zoom(&self, by: f64) -> ViewSize {
        ViewSize::from(zoom::show(&self.host, by))
    }

    /// Whether what has the keyboard is in the part of this key.
    pub fn has_keyboard(&self, key: &str) -> bool {
        let is_it = |node: &Node| node.key.as_deref() == Some(key);
        let part = self.root.as_ref().and_then(|it| it.find(&is_it));
        let holder = part.as_ref().and_then(|it| it.window()?.firstResponder());
        let holder = holder.and_then(|it| it.downcast::<NSView>().ok());
        part.zip(holder)
            .is_some_and(|(part, holder)| holder.isDescendantOf(&part))
    }

    /// What the part of this name does when it is clicked, or opens as its menu.
    pub fn acts(&self, name: &str) -> Option<Acts> {
        let view = self.find_ns(name)?;
        let mut at = Some(view);
        while let Some(view) = at {
            if let Ok(pane) = view.clone().downcast::<Pane>() {
                let acts = pane.current_acts();
                if acts.any() {
                    return Some(acts);
                }
            }
            // SAFETY: called on the main thread, as for every view.
            at = unsafe { view.superview() };
        }
        None
    }

    // ---- from descriptions to views ----

    fn mount(&mut self, element: Element) -> Node {
        let Element {
            key,
            name,
            hint,
            style,
            look,
            acts,
            content,
        } = element;
        let main = self.main;
        let mut children = Vec::new();
        let (mounted, measure) = match content {
            Content::Group(parts) => {
                let view = Pane::new(main);
                view.look(&look);
                view.acts(&acts);
                children = parts
                    .into_iter()
                    .map(|it| self.mount(wrapped(it)))
                    .collect();
                for child in &children {
                    view.addSubview(child.view());
                }
                (Mounted::Pane(view), None)
            }
            Content::Words(words) => {
                let text = text::attributed(&words).into_super();
                let view = Label::new(main, text.clone());
                let measure = Measure::Words {
                    text,
                    size: words.size,
                    lines: words.lines,
                };
                (Mounted::Label { view, words }, Some(measure))
            }
            Content::Rich(text) => {
                let view = RichView::new(main, &text);
                (Mounted::Rich(view.clone()), Some(Measure::Rich(view)))
            }
            Content::Picture(picture) => {
                let view = NSImageView::new(main);
                view.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
                view.setImage(Some(&picture.image));
                (Mounted::Picture { view, picture }, None)
            }
            Content::Ring(ring) => (Mounted::Ring(RingView::new(main, ring)), None),
            Content::Sketch(strokes) => (Mounted::Sketch(SketchView::new(main, strokes)), None),
            Content::Icon(icon) => {
                let view = NSImageView::new(main);
                draw_icon(&view, &icon);
                let size = NSSize::new(icon.size, icon.size);
                (Mounted::Icon { view, icon }, Some(Measure::Fixed(size)))
            }
            Content::Field(field) if field.multiline => {
                let view = Area::new(main);
                let watcher = Watcher::new(main);
                let scroll = Retained::into_super(Scroller::new(main));
                // Below the title bar macOS lays a veil over it, which must not reach what is around.
                scroll.setClipsToBounds(true);
                scroll.setDrawsBackground(false);
                scroll.setHasVerticalScroller(true);
                scroll.setAutohidesScrollers(true);
                scroll.setDocumentView(Some(&view));
                set_area(&view, &watcher, &field, None);
                // The watcher lives as long as the node.
                view.setDelegate(Some(objc2::runtime::ProtocolObject::from_ref(&*watcher)));
                if field.focused {
                    self.focus = Some(view.retain_view());
                }
                let measure = Measure::Area(view.clone());
                (
                    Mounted::Area {
                        scroll,
                        view,
                        watcher,
                        field: Box::new(field),
                    },
                    Some(measure),
                )
            }
            Content::Field(field) => {
                let view: Retained<NSTextField> = if field.secret {
                    NSSecureTextField::new(main).into_super()
                } else {
                    NSTextField::new(main)
                };
                view.setBordered(false);
                view.setDrawsBackground(false);
                view.setFocusRingType(NSFocusRingType::None);
                view.setUsesSingleLineMode(true);
                if let Some(cell) = view.cell() {
                    cell.setScrollable(true);
                }
                let watcher = Watcher::new(main);
                set_field(&view, &watcher, &field, None);
                // SAFETY: the watcher lives as long as the node.
                unsafe {
                    view.setDelegate(Some(objc2::runtime::ProtocolObject::from_ref(&*watcher)))
                };
                if field.focused {
                    self.focus = Some(view.clone().into_super().into_super());
                    self.chosen.clone_from(&field.chosen);
                }
                let size = NSSize::new(80.0, text::line_height(field.size));
                (
                    Mounted::Field {
                        view,
                        watcher,
                        field: Box::new(field),
                    },
                    Some(Measure::Fixed(size)),
                )
            }
            Content::Switch(state) => {
                let view = NSSwitch::new(main);
                view.setControlSize(NSControlSize::Small);
                let action = Action::on(main, &view);
                set_switch(&view, &action, &state);
                let size = view.intrinsicContentSize();
                (Mounted::Switch { view, action }, Some(Measure::Fixed(size)))
            }
            Content::Scroll { parts, reveal } => {
                let (view, inside) = scroll_view(main);
                if goes_sideways(&style) {
                    view.setHasHorizontalScroller(true);
                    view.setHasVerticalScroller(false);
                }
                children = parts
                    .into_iter()
                    .map(|it| self.mount(wrapped(it)))
                    .collect();
                for child in &children {
                    inside.addSubview(child.view());
                }
                let revealed = RefCell::default();
                let made = Mounted::Scroll {
                    view,
                    inside,
                    reveal,
                    revealed,
                };
                (made, None)
            }
            Content::List(list) => {
                let (view, inside) = scroll_view(main);
                let state = ListState::new(main, view.clone(), inside, list);
                (Mounted::List { view, state }, None)
            }
            Content::Native(native) => {
                let view = native.view().into_ns();
                native.shown(true);
                (Mounted::Native { native, view }, None)
            }
            Content::Spinner => {
                let view = NSProgressIndicator::new(main);
                view.setStyle(NSProgressIndicatorStyle::Spinning);
                view.setControlSize(NSControlSize::Small);
                // SAFETY: the sender may be nil.
                unsafe { view.startAnimation(None) };
                (Mounted::Spinner(view), None)
            }
        };
        let ids: Vec<NodeId> = children.iter().map(|it| it.id).collect();
        let made = match measure {
            Some(measure) => self.layout.new_leaf_with_context(style.clone(), measure),
            None => self.layout.new_with_children(style.clone(), &ids),
        };
        let node = Node {
            id: made.expect("the children were just made"),
            key,
            name,
            hint,
            style,
            mounted,
            children,
        };
        node.introduce();
        if let Mounted::Native { view, .. } = &node.mounted {
            self.holders.insert(Retained::as_ptr(view), node.id);
        }
        self.dirty = true;
        node
    }

    fn update(&mut self, mut node: Node, element: Element) -> Node {
        let Element {
            key,
            name,
            hint,
            style,
            look,
            acts,
            content,
        } = element;
        node.key = key;
        if node.style != style {
            let _ = self.layout.set_style(node.id, style.clone());
            node.style = style;
            self.dirty = true;
        }
        let mut remeasure = None;
        match (&mut node.mounted, content) {
            (Mounted::Pane(view), Content::Group(parts)) => {
                view.look(&look);
                view.acts(&acts);
                let (view, children) = (view.clone(), std::mem::take(&mut node.children));
                node.children = self.children(node.id, &view, children, parts);
            }
            (
                Mounted::Scroll {
                    inside,
                    reveal,
                    revealed,
                    ..
                },
                Content::Scroll {
                    parts,
                    reveal: wanted,
                },
            ) => {
                self.dirty |= *reveal != wanted;
                if wanted.is_none() {
                    revealed.take();
                }
                *reveal = wanted;
                let (inside, children) = (inside.clone(), std::mem::take(&mut node.children));
                node.children = self.children(node.id, &inside, children, parts);
            }
            (Mounted::Label { view, words }, Content::Words(new)) => {
                if *words != new {
                    let text = text::attributed(&new).into_super();
                    view.show(text.clone());
                    // A change of colour alone moves nothing.
                    let same = words.plain() == new.plain()
                        && (words.size, words.thickness, words.mono, words.lines)
                            == (new.size, new.thickness, new.mono, new.lines);
                    if !same || words.spans.len() != new.spans.len() {
                        remeasure = Some(Measure::Words {
                            text,
                            size: new.size,
                            lines: new.lines,
                        });
                    }
                    *words = new;
                }
            }
            (Mounted::Rich(view), Content::Rich(new)) => {
                if view.show(&new) {
                    remeasure = Some(Measure::Rich(view.clone()));
                }
            }
            (Mounted::Picture { view, picture }, Content::Picture(new)) => {
                if !Rc::ptr_eq(picture, &new) {
                    view.setImage(Some(&new.image));
                    *picture = new;
                }
            }
            (Mounted::Ring(view), Content::Ring(new)) => view.show(new),
            (Mounted::Sketch(view), Content::Sketch(new)) => view.show(new),
            (Mounted::Icon { view, icon }, Content::Icon(new)) => {
                if *icon != new {
                    draw_icon(view, &new);
                    if icon.size != new.size {
                        remeasure = Some(Measure::Fixed(NSSize::new(new.size, new.size)));
                    }
                    *icon = new;
                }
            }
            (
                Mounted::Field {
                    view,
                    watcher,
                    field,
                },
                Content::Field(new),
            ) => {
                set_field(view, watcher, &new, Some(field));
                if new.focused && !field.focused {
                    self.focus = Some(view.clone().into_super().into_super());
                    self.chosen.clone_from(&new.chosen);
                }
                **field = new;
            }
            (
                Mounted::Area {
                    view,
                    watcher,
                    field,
                    ..
                },
                Content::Field(new),
            ) => {
                let before = view.string().length();
                set_area(view, watcher, &new, Some(field));
                if new.focused && !field.focused {
                    self.focus = Some(view.retain_view());
                }
                if field.value != new.value || view.string().length() != before {
                    remeasure = Some(Measure::Area(view.clone()));
                }
                **field = new;
            }
            (Mounted::Switch { view, action }, Content::Switch(new)) => {
                set_switch(view, action, &new);
            }
            (Mounted::List { state, .. }, Content::List(list)) => state.update(list),
            (Mounted::Native { native, .. }, Content::Native(new)) => *native = new,
            // Only nodes of the same kind come here.
            _ => {}
        }
        if let Some(measure) = remeasure {
            let _ = self.layout.set_node_context(node.id, Some(measure));
            self.dirty = true;
        }
        if node.name != name || node.hint != hint {
            node.name = name;
            node.hint = hint;
            node.introduce();
        }
        node
    }

    /// Turns the children there are into those wanted: by key, or in the order they come.
    fn children(
        &mut self,
        parent: NodeId,
        view: &NSView,
        before: Vec<Node>,
        wanted: Vec<Element>,
    ) -> Vec<Node> {
        let order: Vec<NodeId> = before.iter().map(|it| it.id).collect();
        let (mut keyed, mut plain) = (HashMap::new(), Vec::new());
        for node in before {
            match &node.key {
                Some(key) => {
                    if let Some(duplicate) = keyed.insert(key.clone(), node) {
                        self.drop_node(duplicate);
                    }
                }
                None => plain.push(Some(node)),
            }
        }
        let mut next = 0;
        let mut after = Vec::with_capacity(wanted.len());
        for element in wanted {
            let element = wrapped(element);
            let known = match &element.key {
                Some(key) => keyed.remove(key),
                None => {
                    let found = (next..plain.len())
                        .find(|at| plain[*at].as_ref().is_some_and(|it| fits(it, &element)));
                    found.and_then(|at| {
                        next = at + 1;
                        plain[at].take()
                    })
                }
            };
            after.push(match known {
                Some(node) if fits(&node, &element) => self.update(node, element),
                Some(node) => {
                    self.drop_node(node);
                    self.mount(element)
                }
                None => self.mount(element),
            });
        }
        for node in keyed.into_values().chain(plain.into_iter().flatten()) {
            self.drop_node(node);
        }
        let ids: Vec<NodeId> = after.iter().map(|it| it.id).collect();
        if ids != order {
            let _ = self.layout.set_children(parent, &ids);
            let views: Vec<Retained<NSView>> =
                after.iter().map(|it| it.view().retain_view()).collect();
            view.setSubviews(&NSArray::from_retained_slice(&views));
            self.dirty = true;
        }
        after
    }

    fn drop_node(&mut self, node: Node) {
        for child in node.children {
            self.drop_node(child);
        }
        match &node.mounted {
            Mounted::Native { native, view } => {
                let place = Retained::as_ptr(view);
                if self.holders.get(&place) == Some(&node.id) {
                    self.holders.remove(&place);
                    native.shown(false);
                    view.removeFromSuperview();
                }
            }
            Mounted::Label { view, .. } => {
                if let Some(layer) = view.layer() {
                    // SAFETY: clearing CALayer.contents releases the cached text backing surface.
                    unsafe { layer.setContents(None) };
                }
                view.removeFromSuperview();
            }
            Mounted::Rich(view) => {
                view.outer().removeFromSuperview();
                view.detach();
            }
            Mounted::Area { scroll, view, .. } => {
                view.setDelegate(None);
                scroll.setDocumentView(None);
                view.detach();
                scroll.removeFromSuperview();
            }
            Mounted::Spinner(view) => {
                // SAFETY: the sender may be nil.
                unsafe { view.stopAnimation(None) };
                view.removeFromSuperview();
            }
            mounted => mounted.view().removeFromSuperview(),
        }
        let _ = self.layout.remove(node.id);
        self.dirty = true;
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        if let Some(root) = self.root.take() {
            self.drop_node(root);
        }
    }
}

/// Text and pictures cannot have a background or be clicked, so they get a container for that.
fn wrapped(element: Element) -> Element {
    let leaf = matches!(
        element.content,
        Content::Words(_)
            | Content::Rich(_)
            | Content::Icon(_)
            | Content::Picture(_)
            | Content::Ring(_)
            | Content::Sketch(_)
            | Content::Spinner
            | Content::Switch(_)
    );
    if !leaf || (element.look == Look::default() && !element.acts.any()) {
        return element;
    }
    let Element {
        key,
        name,
        hint,
        style,
        look,
        acts,
        content,
    } = element;
    let mut inner = Element {
        key: None,
        name: None,
        hint: None,
        style: Style {
            flex_shrink: 1.0,
            ..Style::default()
        },
        look: Look::default(),
        acts: Acts::default(),
        content,
    };
    if matches!(inner.content, Content::Words(_) | Content::Rich(_)) {
        inner.style.min_size.width = length(0.0);
    }
    if matches!(
        inner.content,
        Content::Picture(_) | Content::Ring(_) | Content::Sketch(_)
    ) {
        // These have no size but the one they were given.
        inner.style.size = style.size;
    }
    let mut style = style;
    style.flex_direction = FlexDirection::Row;
    style.align_items = AlignItems::CENTER;
    Element {
        key,
        name,
        hint,
        style,
        look,
        acts,
        content: Content::Group(vec![inner]),
    }
}

/// Whether a node can become what an element describes.
fn fits(node: &Node, element: &Element) -> bool {
    node.key == element.key
        && match (&node.mounted, &element.content) {
            (Mounted::Pane(_), Content::Group(_))
            | (Mounted::Label { .. }, Content::Words(_))
            | (Mounted::Icon { .. }, Content::Icon(_))
            | (Mounted::Picture { .. }, Content::Picture(_))
            | (Mounted::Ring(_), Content::Ring(_))
            | (Mounted::Sketch(_), Content::Sketch(_))
            | (Mounted::Switch { .. }, Content::Switch(_))
            | (Mounted::Scroll { .. }, Content::Scroll { .. })
            | (Mounted::List { .. }, Content::List(_))
            | (Mounted::Spinner(_), Content::Spinner) => true,
            (Mounted::Rich(view), Content::Rich(new)) => view.wraps() == new.wraps,
            (Mounted::Field { field, .. }, Content::Field(new)) => {
                !new.multiline && field.secret == new.secret
            }
            (Mounted::Area { .. }, Content::Field(new)) => new.multiline,
            (Mounted::Native { view, .. }, Content::Native(new)) => *view == new.view().into_ns(),
            _ => false,
        }
}

trait RetainView {
    fn retain_view(&self) -> Retained<NSView>;
}

impl RetainView for NSView {
    fn retain_view(&self) -> Retained<NSView> {
        use objc2::Message;
        self.retain()
    }
}

fn goes_sideways(style: &Style) -> bool {
    style.overflow.x == taffy::Overflow::Scroll
}

fn scroll_view(main: MainThreadMarker) -> (Retained<NSScrollView>, Retained<Pane>) {
    let view = Retained::into_super(Scroller::new(main));
    view.setDrawsBackground(false);
    view.setHasVerticalScroller(true);
    view.setAutohidesScrollers(true);
    view.setScrollerStyle(NSScrollerStyle::Overlay);
    view.setAutomaticallyAdjustsContentInsets(false);
    let inside = Pane::new(main);
    view.setDocumentView(Some(&inside));
    (view, inside)
}

fn draw_icon(view: &NSImageView, icon: &Icon) {
    // Symbols come in the size they were asked for; pictures in any.
    view.setImageScaling(if icon.art.is_some() {
        NSImageScaling::ScaleProportionallyUpOrDown
    } else {
        NSImageScaling::ScaleNone
    });
    let image = match &icon.art {
        Some(art) => crate::art::ready(art, icon.color.is_some()),
        None => {
            let weight = match icon.thickness {
                Thickness::Regular => 0.0,
                Thickness::Medium => 0.23,
                Thickness::Semibold => 0.3,
                Thickness::Bold => 0.4,
            };
            let name = NSString::from_str(&icon.name);
            // Symbols are drawn a little larger than their letters.
            let how = NSImageSymbolConfiguration::configurationWithPointSize_weight(
                icon.size * 0.8,
                weight,
            );
            NSImage::imageWithSystemSymbolName_accessibilityDescription(&name, None)
                .and_then(|it| it.imageWithSymbolConfiguration(&how))
        }
    };
    if image.is_none() {
        eprintln!("[kit] there is no symbol {}", icon.name);
    }
    view.setImage(image.as_deref());
    view.setContentTintColor(icon.color.map(|it| it.color()).as_deref());
}

fn set_field(view: &NSTextField, watcher: &Watcher, field: &Field, before: Option<&Field>) {
    watcher.set(field);
    let composing = view.currentEditor().is_some_and(|it| {
        it.downcast_ref::<NSTextView>()
            .is_some_and(NSTextInputClient::hasMarkedText)
    });
    if !composing && view.stringValue().to_string() != field.value {
        view.setStringValue(&NSString::from_str(&field.value));
    }
    let put = field.caret.filter(|it| {
        let old = before.and_then(|it| it.caret);
        !composing && old.is_some_and(|old| old.0 != it.0)
    });
    if let (Some((_, at)), Some(editor)) = (put, view.currentEditor()) {
        let chosen = field.chosen.clone().unwrap_or(at..at);
        let end = chosen.end.min(editor.string().length());
        let start = chosen.start.min(end);
        editor.setSelectedRange(NSRange::new(start, end - start));
    }
    view.setEnabled(field.enabled);
    let same = before.is_some_and(|it| {
        (&it.placeholder, it.size, it.mono) == (&field.placeholder, field.size, field.mono)
            && (it.color, it.soft) == (field.color, field.soft)
    });
    if !same {
        view.setFont(Some(&text::font(
            field.size,
            Thickness::Regular,
            field.mono,
            false,
        )));
        view.setTextColor(Some(&field.color.color()));
        let words = Words {
            spans: vec![span(field.placeholder.clone())],
            size: field.size,
            thickness: Thickness::Regular,
            mono: field.mono,
            color: field.soft,
            lines: 1,
            align: Align::Start,
        };
        let placeholder = text::attributed(&words);
        // The field centres its line by itself.
        let all = NSRange::new(0, placeholder.length());
        // SAFETY: these only take attributes away.
        unsafe {
            placeholder.removeAttribute_range(NSBaselineOffsetAttributeName, all);
            placeholder.removeAttribute_range(NSParagraphStyleAttributeName, all);
        }
        view.setPlaceholderAttributedString(Some(&placeholder));
    }
}

fn set_area(view: &Area, watcher: &Watcher, field: &Field, before: Option<&Field>) {
    watcher.set(field);
    view.set(field);
    view.setEditable(field.enabled);
    if before.is_none_or(|it| it.spellcheck != field.spellcheck) {
        view.setContinuousSpellCheckingEnabled(field.spellcheck);
        view.setAutomaticSpellingCorrectionEnabled(field.spellcheck);
        view.setAutomaticTextReplacementEnabled(field.spellcheck);
    }
    let same = before
        .is_some_and(|it| (it.size, it.mono, it.color) == (field.size, field.mono, field.color));
    if !same {
        let font = text::font(field.size, Thickness::Regular, field.mono, false);
        let style = NSMutableParagraphStyle::new();
        style.setMinimumLineHeight(text::line_height(field.size));
        view.setFont(Some(&font));
        view.setTextColor(Some(&field.color.color()));
        view.setInsertionPointColor(Some(&field.color.color()));
        view.setDefaultParagraphStyle(Some(&style));
        // SAFETY: each value has the type its attribute asks for.
        unsafe {
            let typed =
                NSMutableDictionary::<NSAttributedStringKey, objc2::runtime::AnyObject>::new();
            typed.insert(NSFontAttributeName, &font);
            typed.insert(NSForegroundColorAttributeName, &field.color.color());
            typed.insert(NSParagraphStyleAttributeName, &style);
            view.setTypingAttributes(&typed);
        }
    }
    if !NSTextInputClient::hasMarkedText(&**view) && view.string().to_string() != field.value {
        watcher.knows(&field.value);
        view.setString(&NSString::from_str(&field.value));
        view.setNeedsDisplay(true);
    }
    let caret = field.caret.filter(|it| {
        before
            .and_then(|it| it.caret)
            .is_none_or(|old| old.0 != it.0)
    });
    if let Some((_, at)) = caret {
        let range = NSRange::new(at.min(view.string().length()), 0);
        view.setSelectedRange(range);
        view.scrollRangeToVisible(range);
    }
}

fn set_switch(view: &NSSwitch, action: &Action, state: &Switch) {
    let on = if state.on {
        NSControlStateValueOn
    } else {
        NSControlStateValueOff
    };
    if view.state() != on {
        view.setState(on);
    }
    view.setEnabled(state.enabled);
    let changed = state.changed.clone();
    action.set(
        changed.map(|act| -> Handler<Retained<objc2::runtime::NSObject>> {
            Rc::new(move |sender| {
                if let Ok(view) = sender.downcast::<NSSwitch>() {
                    act(view.state() == NSControlStateValueOn);
                }
            })
        }),
    );
}

fn measured(
    input: LayoutInput,
    _: NodeId,
    what: Option<&mut Measure>,
    style: &Style,
) -> LayoutOutput {
    compute_leaf_layout(
        input,
        style,
        |_, _| 0.0,
        |known, room| {
            let Some(what) = what else { return Size::ZERO };
            let width = known.width.or(match room.width {
                AvailableSpace::Definite(width) => Some(width),
                AvailableSpace::MinContent => Some(0.0),
                AvailableSpace::MaxContent => None,
            });
            let size = match what {
                Measure::Fixed(size) => *size,
                Measure::Words { text, size, lines } => {
                    text::measure(text, *size, *lines, width.map(f64::from))
                }
                Measure::Rich(view) => view.measure(width.map(f64::from)),
                Measure::Area(view) => {
                    let width = width.map_or(200.0, f64::from);
                    NSSize::new(width, view.text_height(width))
                }
            };
            Size {
                width: known.width.unwrap_or(size.width as f32),
                height: known.height.unwrap_or(size.height as f32),
            }
        },
    )
}

/// Gives a node its place. `within` is where what it lies in is, for edges to fall on whole dots.
fn place(layout: &TaffyTree<Measure>, node: &Node, within: (f64, f64)) {
    let Ok(own) = layout.layout(node.id) else {
        return;
    };
    let (left, top) = (
        within.0 + f64::from(own.location.x),
        within.1 + f64::from(own.location.y),
    );
    let (right, bottom) = (
        left + f64::from(own.size.width),
        top + f64::from(own.size.height),
    );
    // Text that lost a part of a dot would lose a letter.
    let is_leaf = !matches!(node.mounted, Mounted::Pane(_) | Mounted::Scroll { .. });
    let end = |at: f64| match zoom::dot() {
        Some(_) if is_leaf => zoom::next(at),
        _ => zoom::edge(at),
    };
    let (x, y) = (zoom::edge(left), zoom::edge(top));
    let frame = NSRect::new(
        NSPoint::new(x - zoom::edge(within.0), y - zoom::edge(within.1)),
        NSSize::new(end(right) - x, end(bottom) - y),
    );
    let view = node.view();
    if view.frame() != frame {
        view.setFrame(frame);
    }
    match &node.mounted {
        Mounted::Scroll { inside, .. } => {
            let children = node.children.iter();
            let children = children.filter_map(|child| layout.layout(child.id).ok());
            let (mut right, mut bottom) = (0.0_f32, 0.0_f32);
            for it in children {
                right = right.max(it.location.x + it.size.width);
                bottom = bottom.max(it.location.y + it.size.height);
            }
            let is_sideways = layout.style(node.id).is_ok_and(goes_sideways);
            let size = if is_sideways {
                let width = f64::from(right + own.padding.right).max(frame.size.width);
                NSSize::new(width, frame.size.height)
            } else {
                let height = f64::from(bottom + own.padding.bottom).max(frame.size.height);
                NSSize::new(frame.size.width, height)
            };
            if inside.frame().size != size {
                inside.setFrameSize(size);
            }
        }
        Mounted::Area { view, .. } => {
            let size = NSSize::new(frame.size.width, frame.size.height);
            view.setMinSize(size);
            let height = view.text_height(size.width).max(size.height);
            view.setFrameSize(NSSize::new(size.width, height));
        }
        Mounted::List { state, .. } => state.arrange(frame.size),
        Mounted::Rich(view) => view.arrange(frame.size),
        _ => {}
    }
    let is_scroll = matches!(node.mounted, Mounted::Scroll { .. });
    let own = if is_scroll { (0.0, 0.0) } else { (left, top) };
    for child in &node.children {
        place(layout, child, own);
    }
    if let Mounted::Scroll {
        inside,
        reveal: Some(key),
        revealed,
        ..
    } = &node.mounted
    {
        let now = Some((key.clone(), frame.size));
        if *revealed.borrow() != now {
            let is_it = |it: &Node| it.key.as_ref() == Some(key);
            let part = node.children.iter().find_map(|it| it.within(&is_it));
            if let Some(part) = part {
                inside.scrollRectToVisible(part.convertRect_toView(part.bounds(), Some(inside)));
                revealed.replace(now);
            }
        }
    }
}

impl Mounted {
    fn view(&self) -> &NSView {
        match self {
            Self::Pane(view) => view,
            Self::Label { view, .. } => view,
            Self::Rich(view) => view.outer(),
            Self::Icon { view, .. } | Self::Picture { view, .. } => view,
            Self::Ring(view) => view,
            Self::Sketch(view) => view,
            Self::Field { view, .. } => view,
            Self::Area { scroll, .. } => scroll,
            Self::Switch { view, .. } => view,
            Self::Scroll { view, .. } | Self::List { view, .. } => view,
            Self::Native { view, .. } => view,
            Self::Spinner(view) => view,
        }
    }

    fn says(&self, text: &str) -> bool {
        matches!(self, Self::Label { words, .. } if words.plain() == text)
    }
}

impl Node {
    fn view(&self) -> &NSView {
        self.mounted.view()
    }

    /// The view of the first part that is wanted, this one or one in it.
    fn within(&self, wanted: &dyn Fn(&Self) -> bool) -> Option<&NSView> {
        if wanted(self) {
            return Some(self.view());
        }
        self.children.iter().find_map(|it| it.within(wanted))
    }

    /// Tells macOS what this is, for its screen reader and for tests.
    fn introduce(&self) {
        let view = self.view();
        if let Some(name) = &self.name {
            view.setAccessibilityIdentifier(Some(&NSString::from_str(name)));
        }
        view.setToolTip(
            self.hint
                .as_ref()
                .map(|it| NSString::from_str(it))
                .as_deref(),
        );
        match &self.mounted {
            Mounted::Pane(pane) if pane.current_acts().click.is_some() => {
                view.setAccessibilityElement(true);
                // SAFETY: a constant string AppKit defines.
                view.setAccessibilityRole(Some(unsafe { NSAccessibilityButtonRole }));
                let label = self.hint.clone().unwrap_or_else(|| self.words());
                view.setAccessibilityLabel(Some(&NSString::from_str(&label)));
            }
            Mounted::Label { words, .. } => {
                view.setAccessibilityElement(true);
                // SAFETY: a constant string AppKit defines, and a string as the value.
                unsafe {
                    view.setAccessibilityRole(Some(NSAccessibilityStaticTextRole));
                    view.setAccessibilityValue(Some(&NSString::from_str(&words.plain())));
                }
            }
            _ => {}
        }
    }

    /// Everything written in it.
    fn words(&self) -> String {
        let own = match &self.mounted {
            Mounted::Label { words, .. } => words.plain(),
            _ => String::new(),
        };
        let all = std::iter::once(own).chain(self.children.iter().map(Self::words));
        all.filter(|it| !it.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn see(&self, depth: usize, all: &mut Vec<Seen>) {
        let view = self.view();
        let (kind, text) = match &self.mounted {
            Mounted::Pane(_) => ("group", String::new()),
            Mounted::Label { words, .. } => ("text", words.plain()),
            Mounted::Rich(view) => ("text", view.plain()),
            Mounted::Icon { icon, .. } => ("icon", icon.name.clone()),
            Mounted::Picture { .. } => ("picture", String::new()),
            Mounted::Ring(_) => ("ring", String::new()),
            Mounted::Sketch(_) => ("sketch", String::new()),
            Mounted::Field { view, field, .. } => {
                let typed = if field.secret {
                    "•".repeat(field.value.chars().count())
                } else {
                    view.stringValue().to_string()
                };
                (
                    "field",
                    if typed.is_empty() {
                        format!("({})", field.placeholder)
                    } else {
                        typed
                    },
                )
            }
            Mounted::Area { view, field, .. } => {
                let typed = view.string().to_string();
                (
                    "field",
                    if typed.is_empty() {
                        format!("({})", field.placeholder)
                    } else {
                        typed
                    },
                )
            }
            Mounted::Switch { view, .. } => (
                "switch",
                if view.state() == NSControlStateValueOn {
                    "on"
                } else {
                    "off"
                }
                .into(),
            ),
            Mounted::Scroll { .. } => ("scroll", String::new()),
            Mounted::List { state, .. } => ("list", state.about()),
            Mounted::Native { native, .. } => ("native", native.describe()),
            Mounted::Spinner(_) => ("spinner", String::new()),
        };
        let clicks =
            matches!(&self.mounted, Mounted::Pane(pane) if pane.current_acts().click.is_some());
        let page = view.window().and_then(|it| it.contentView());
        let whole = view.convertRect_toView(view.bounds(), page.as_deref());
        // Plain containers say nothing by themselves.
        let silent = kind == "group" && self.name.is_none() && !clicks;
        if !silent {
            all.push(Seen {
                depth,
                kind,
                name: self.name.clone(),
                text,
                frame: (
                    whole.origin.x,
                    whole.origin.y,
                    whole.size.width,
                    whole.size.height,
                ),
                clicks,
            });
        }
        let depth = if silent { depth } else { depth + 1 };
        for child in &self.children {
            child.see(depth, all);
        }
        if let Mounted::List { state, .. } = &self.mounted {
            state.see(depth, all);
        }
        if let Mounted::Native { native, .. } = &self.mounted {
            native.trees(&mut |tree| {
                all.extend(tree.see().into_iter().map(|mut seen| {
                    seen.depth += depth;
                    seen
                }));
            });
        }
    }

    fn find(&self, wanted: &dyn Fn(&Self) -> bool) -> Option<Retained<NSView>> {
        let mut all = Vec::new();
        self.gather(wanted, true, &mut all);
        all.pop()
    }

    /// Every part that is wanted, from top to bottom, or only the first.
    fn gather(&self, wanted: &dyn Fn(&Self) -> bool, first: bool, all: &mut Vec<Retained<NSView>>) {
        if first && !all.is_empty() {
            return;
        }
        if wanted(self) {
            all.push(match &self.mounted {
                Mounted::Area { view, .. } => view.retain_view(),
                mounted => mounted.view().retain_view(),
            });
        }
        let mut within = |tree: &Tree| {
            if let Some(root) = &tree.root {
                root.gather(wanted, first, all);
            }
        };
        match &self.mounted {
            Mounted::List { state, .. } => state.each(&mut within),
            Mounted::Native { native, .. } => native.trees(&mut within),
            _ => {}
        }
        for child in &self.children {
            child.gather(wanted, first, all);
        }
    }
}

#[cfg(test)]
mod tests {
    use taffy::prelude::*;

    #[test]
    fn unmounting_absolute_overlays_with_rounding_disabled_never_panics() {
        let mut tree: TaffyTree<()> = TaffyTree::new();
        tree.disable_rounding();

        let base = tree.new_leaf(Style::default()).unwrap();
        let overlay_leaf = tree
            .new_leaf(Style {
                position: Position::Absolute,
                inset: Rect {
                    left: length(12.0),
                    top: length(24.0),
                    right: auto(),
                    bottom: auto(),
                },
                size: Size {
                    width: length(240.0),
                    height: length(160.0),
                },
                ..Style::default()
            })
            .unwrap();
        let overlay = tree
            .new_with_children(
                Style {
                    position: Position::Absolute,
                    size: Size {
                        width: percent(1.0),
                        height: percent(1.0),
                    },
                    ..Style::default()
                },
                &[overlay_leaf],
            )
            .unwrap();
        let root = tree
            .new_with_children(
                Style {
                    size: Size {
                        width: length(1280.0),
                        height: length(800.0),
                    },
                    ..Style::default()
                },
                &[base, overlay],
            )
            .unwrap();

        let room = Size {
            width: AvailableSpace::Definite(1280.0),
            height: AvailableSpace::Definite(800.0),
        };
        tree.compute_layout(root, room).unwrap();

        // Remove the nested absolute overlay (simulating closing a popover/modal) and relayout.
        tree.set_children(root, &[base]).unwrap();
        tree.remove(overlay_leaf).unwrap();
        tree.remove(overlay).unwrap();
        tree.compute_layout(root, room).unwrap();
    }
}
