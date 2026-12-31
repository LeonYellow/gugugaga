//! Pieces that pages share: buttons, fields, dialogs, and how the user's language is chosen.

use gugugaga_kit::element::*;
use gugugaga_kit::menu::{self, Act, Item};
use gugugaga_kit::theme::{Rgba, Theme};
use std::rc::Rc;

use super::{enter, palette, Desk};

/// Carries out `work` when something is clicked.
pub fn on(work: impl Fn(&mut Desk) + 'static) -> Handler<Click> {
    let work = Rc::new(work);
    Rc::new(move |_| {
        let work = Rc::clone(&work);
        enter(move |desk| work(desk));
    })
}

/// Hands on what a control says: what was typed, how far something was dragged.
pub fn hears<E: 'static>(work: impl Fn(&mut Desk, E) + 'static) -> Handler<E> {
    let work = Rc::new(work);
    Rc::new(move |event| {
        let work = Rc::clone(&work);
        enter(move |desk| work(desk, event));
    })
}

/// A menu item that does something to the desk.
pub fn item(title: impl Into<String>, work: impl Fn(&mut Desk) + 'static) -> Act {
    let work = Rc::new(work);
    menu::act(title, move || {
        let work = Rc::clone(&work);
        enter(move |desk| work(desk));
    })
}

/// A menu of what there is when it opens.
pub fn menu(items: impl Fn(&Desk) -> Vec<Item> + 'static) -> Rc<dyn Fn() -> Vec<Item>> {
    Rc::new(move || super::look(&items).unwrap_or_default())
}

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Primary,
    Secondary,
    Quiet,
    Destructive,
}

pub fn button(theme: &Theme, title: &str, kind: Kind, act: Handler<Click>) -> Element {
    let (back, front) = match kind {
        Kind::Primary => (Some(theme.primary), theme.primary_foreground),
        Kind::Secondary => (Some(theme.secondary), theme.foreground),
        Kind::Quiet => (None, theme.foreground),
        Kind::Destructive => (Some(theme.destructive), Rgba::hex(0xffffff)),
    };
    let made = row([words(title, 13.0, front).medium()])
        .name(title)
        .justify(Align::Center)
        .height(30.0)
        .pad_x(12.0)
        .radius(7.0)
        .hover(back.map_or(theme.accent, |it| it.alpha(0.85)))
        .on_click(act);
    match back {
        Some(back) => made.background(back),
        None => made,
    }
}

/// A symbol that can be clicked. `hint` says what it does.
pub fn symbol(theme: &Theme, name: &str, hint: &str, act: Handler<Click>) -> Element {
    row([icon(name, 15.0, theme.muted_foreground)])
        .name(hint)
        .hint(hint)
        .justify(Align::Center)
        .size(26.0, 26.0)
        .radius(6.0)
        .hover(theme.accent)
        .on_click(act)
}

/// A text field with nothing typed yet. Callers change what they need.
pub fn typed(theme: &Theme, value: &str, placeholder: &str) -> Field {
    Field {
        value: value.to_owned(),
        placeholder: placeholder.to_owned(),
        size: 13.0,
        mono: false,
        color: theme.foreground,
        soft: theme.muted_foreground,
        secret: false,
        enabled: true,
        multiline: false,
        spellcheck: false,
        focused: false,
        changed: None,
        key: None,
        pasted: None,
        blurred: None,
        edited: None,
        caret: None,
        chosen: None,
        enter_mode: None,
    }
}

/// The frame around a text field.
pub fn boxed(theme: &Theme, inner: Element) -> Element {
    row([inner])
        .pad(6.0, 10.0, 6.0, 10.0)
        .radius(7.0)
        .border(theme.border)
        .background(theme.background)
}

/// Shows what is chosen, and opens a menu to choose something else.
pub fn chooser(
    theme: &Theme,
    name: &str,
    shown: Vec<Element>,
    items: Rc<dyn Fn() -> Vec<Item>>,
) -> Element {
    choice(theme, name, shown).opens(items)
}

/// The same for a choice that takes more than a menu.
pub fn picker(theme: &Theme, name: &str, shown: Vec<Element>, look: Handler<Click>) -> Element {
    choice(theme, name, shown).on_click(look)
}

fn choice(theme: &Theme, name: &str, shown: Vec<Element>) -> Element {
    row(shown)
        .with(icon(
            "chevron.up.chevron.down",
            10.0,
            theme.muted_foreground,
        ))
        .name(name)
        .gap(6.0)
        .height(28.0)
        .max_width(260.0)
        .shrink()
        .pad_x(9.0)
        .radius(7.0)
        .border(theme.border)
        .hover(theme.accent)
}

/// Puts a panel over everything, until the user is done with it or clicks beside it.
pub fn floating(theme: &Theme, name: &str, panel: Element) -> Element {
    row([framed(theme, panel)])
        .key(name)
        .name(name)
        .justify(Align::Center)
        .background(theme.scrim)
        .on_click(on(Desk::uncover))
}

/// The same, this far from the top instead of in the middle.
pub fn floating_at(theme: &Theme, name: &str, panel: Element, top: f64) -> Element {
    floating_over(theme, name, panel, (top, on(Desk::uncover)))
}

/// The same for something that can lie over another panel. `leave` puts away only what is on top.
pub fn floating_over(
    theme: &Theme,
    name: &str,
    panel: Element,
    (top, leave): (f64, Handler<Click>),
) -> Element {
    row([framed(theme, panel)])
        .key(name)
        .name(name)
        .align(Align::Start)
        .justify(Align::Center)
        .pad(top, 0.0, 0.0, 0.0)
        .background(theme.scrim.alpha(if theme.dark { 0.35 } else { 0.12 }))
        .on_click(leave)
}

fn framed(theme: &Theme, panel: Element) -> Element {
    panel
        .key("floating")
        .radius(12.0)
        .border(theme.border)
        .background(theme.popover)
        .shadow()
        .on_click(on(|_| {}))
}

/// Something the user is told, with what they can do about it.
pub struct Notice {
    id: u64,
    text: String,
    act: Option<(String, Handler<Click>)>,
    /// Something is wrong, so it stays until the user puts it away.
    is_trouble: bool,
    /// The pointer is on it.
    is_held: bool,
}

pub type DialogDone = Rc<dyn Fn(&mut Desk, String)>;
pub type DeskAction = Rc<dyn Fn(&mut Desk)>;

/// What a dialog asks, and what happens when the user says yes.
pub struct Dialog {
    pub title: String,
    pub detail: String,
    /// Code the user should read first.
    pub script: Option<String>,
    /// The label of a line of text to enter, with what is in it.
    pub field: Option<(String, String)>,
    /// Optional masked second input (e.g. password), with its label and value.
    pub secret_field: Option<(String, String)>,
    /// It cannot stay empty.
    pub required: bool,
    pub action: String,
    pub destructive: bool,
    /// Why it did not work the last time.
    pub error: Option<String>,
    pub busy: bool,
    /// Gets the text of the field.
    pub done: DialogDone,
    /// Something else the user may want instead.
    pub other: Option<(String, DeskAction)>,
    /// What to do when the user closes it while it is busy.
    pub given_up: Option<fn(&mut Desk)>,
}

impl Dialog {
    pub fn new(title: &str, action: &str, done: impl Fn(&mut Desk, String) + 'static) -> Self {
        Self {
            title: title.into(),
            detail: String::new(),
            script: None,
            field: None,
            secret_field: None,
            required: false,
            action: action.into(),
            destructive: false,
            error: None,
            busy: false,
            done: Rc::new(done),
            other: None,
            given_up: None,
        }
    }
}

impl Desk {
    /// The words for this user, who reads Chinese or else English.
    pub fn say(&self, chinese: &'static str, english: &'static str) -> &'static str {
        if self.chinese {
            chinese
        } else {
            english
        }
    }

    /// Idiomatic platform label for opening a path in the OS file manager.
    pub(in crate::desk) fn reveal_in_files(&self) -> &'static str {
        if cfg!(windows) {
            self.say("在文件资源管理器中显示", "Show in File Explorer")
        } else {
            self.say("在访达中显示", "Reveal in Finder")
        }
    }

    /// Whether something lies over the page and has the keyboard.
    pub fn is_covered(&self) -> bool {
        self.dialog.is_some()
            || self.draft.is_some()
            || self.details.is_some()
            || self.palette.is_some()
            || self.pick.is_some()
            || self.quick.has_modal()
            || self.viewer.is_some()
            || self.pasted_preview.is_some()
            || self.rewind_preview.is_some()
            || self.goal_modal.is_some()
            || self.fork_prompt_modal.is_some()
            || self.export_modal.is_some()
            || self.distribute_modal.is_some()
            || self.status_bar.resources.open
            || self.handoff.is_some()
            || self.fork_modal.is_some()
            || self.launch_modal.is_some()
            || self.stranger_view.is_some()
            || self.tidying.is_open()
            || self.newcomer.is_some()
            || self.nest.is_some()
            || self.has_model_picker_open()
            || self.has_guide()
    }

    /// Whether there is a dialog in which nothing has to be written.
    pub(super) fn asks_only(&self) -> bool {
        match &self.dialog {
            Some(dialog) => dialog.field.is_none(),
            None => self.has_guide(),
        }
    }

    /// Return says yes, but not to code that nobody can have read that fast.
    pub(super) fn confirm_by_key(&mut self) {
        if self.dialog.as_ref().is_some_and(|it| it.script.is_none()) {
            self.confirm_dialog();
        }
    }

    /// Escape goes back to what the palette was opened from, or puts everything away.
    pub(super) fn step_back(&mut self) {
        if self.pick.is_some() {
            return self.leave_pick();
        }
        if self.tidying.step_back() {
            return;
        }
        match self.palette.take().and_then(palette::Palette::into_search) {
            Some(search) => self.draft = Some(search.draft),
            None => self.uncover(),
        }
    }

    /// Puts away whatever lies over the page, and gives the keyboard back.
    pub fn uncover(&mut self) {
        let given_up = self.dialog.take().and_then(|it| it.given_up);
        (self.draft, self.details, self.palette) = (None, None, None);
        self.pick = None;
        self.quick.close_modal();
        self.viewer = None;
        self.pasted_preview = None;
        self.rewind_preview = None;
        self.goal_modal = None;
        self.fork_prompt_modal = None;
        self.export_modal = None;
        self.distribute_modal = None;
        self.status_bar.resources.open = false;
        self.handoff = None;
        self.fork_modal = None;
        self.launch_modal = None;
        self.stranger_view = None;
        self.tidying.close();
        self.close_newcomer();
        self.close_all_model_pickers();
        self.close_link_peek();
        if !self.side.has_keys {
            self.want_keys();
        }
        if let Some(stop) = given_up {
            stop(self);
        }
    }

    pub fn open_dialog(&mut self, dialog: Dialog) {
        self.uncover();
        self.dialog = Some(dialog);
    }

    pub fn close_dialog(&mut self) {
        self.uncover();
    }

    /// Tells the user of something that went wrong.
    pub fn complain(&mut self, message: impl Into<String>) {
        let message = message.into();
        eprintln!("[desk] {message}");
        self.warn(message, None);
    }

    /// The same, when the user can do something about it.
    pub fn warn(&mut self, text: String, act: Option<(String, Handler<Click>)>) {
        self.notice(text, act, true);
    }

    /// Tells the user of something that is as it should be. It goes away by itself.
    pub fn tell(&mut self, text: String, act: Option<(String, Handler<Click>)>) {
        self.notice(text, act, false);
        self.let_fade(self.next_notice);
    }

    fn notice(&mut self, text: String, act: Option<(String, Handler<Click>)>, is_trouble: bool) {
        self.next_notice += 1;
        // Said again, it counts once.
        self.notices.retain(|it| it.text != text);
        self.notices.push(Notice {
            id: self.next_notice,
            text,
            act,
            is_trouble,
            is_held: false,
        });
        // The oldest make room.
        let extra = self.notices.len().saturating_sub(4);
        self.notices.drain(..extra);
        self.stale = true;
    }

    /// Puts a notice away once there was time to read it.
    fn let_fade(&self, id: u64) {
        let Some(notice) = self.notices.iter().find(|it| it.id == id) else {
            return;
        };
        let letters = notice.text.chars().count() as u64;
        let to_act = if notice.act.is_some() { 3_000 } else { 0 };
        let wait = std::time::Duration::from_millis(5_000 + 60 * letters + to_act);
        self.later(wait, move |desk| {
            // Nobody reads it while they work in another app.
            let is_seen = desk.window.is_key() || desk.backend.background;
            if is_seen && !desk.notices.iter().any(|it| it.id == id && it.is_held) {
                return desk.notices.retain(|it| it.id != id);
            }
            desk.unchanged = true;
            desk.let_fade(id);
        });
    }

    /// Leaves a dialog open and says in it what went wrong.
    pub fn dialog_failed(&mut self, error: String) {
        match &mut self.dialog {
            Some(dialog) => {
                dialog.busy = false;
                dialog.error = Some(error);
            }
            None => self.complain(error),
        }
    }

    pub(super) fn confirm_dialog(&mut self) {
        let empty = self.say("这里不能空着", "This cannot be empty");
        let Some(dialog) = self.dialog.as_mut().filter(|it| !it.busy) else {
            return;
        };
        let text = dialog.field.as_ref().map(|it| it.1.clone());
        let text = text.unwrap_or_default();
        if dialog.required && text.trim().is_empty() {
            dialog.error = Some(empty.into());
            return;
        }
        dialog.busy = true;
        dialog.error = None;
        let done = Rc::clone(&dialog.done);
        done(self, text);
    }

    pub(super) fn dialog_layer(&self) -> Option<Element> {
        let (theme, dialog) = (&self.theme, self.dialog.as_ref()?);
        let mut parts = vec![words(&dialog.title, 15.0, theme.foreground)
            .semibold()
            .lines(2)];
        if !dialog.detail.is_empty() {
            parts.push(words(&dialog.detail, 13.0, theme.muted_foreground).lines(0));
        }
        if let Some(script) = &dialog.script {
            let script = words(script, 12.0, theme.foreground).mono().lines(0);
            parts.push(
                row([script.grow()])
                    .padding(10.0)
                    .radius(7.0)
                    .background(theme.muted),
            );
        }
        if let Some((label, text)) = &dialog.field {
            let mut field = typed(theme, text, label);
            field.focused = true;
            field.changed = Some(hears(|desk, text: String| {
                if let Some((_, field)) = desk.dialog.as_mut().and_then(|it| it.field.as_mut()) {
                    *field = text;
                }
            }));
            field.key = Some(Rc::new(|key| match key {
                Key::Enter { .. } => {
                    enter(Desk::confirm_dialog);
                    true
                }
                Key::Escape => {
                    enter(Desk::close_dialog);
                    true
                }
                _ => false,
            }));
            parts.push(boxed(
                theme,
                gugugaga_kit::element::field(field).name(label.clone()),
            ));
        }
        if let Some((label, text)) = &dialog.secret_field {
            let mut secret = typed(theme, text, label);
            secret.secret = true;
            secret.changed = Some(hears(|desk, text: String| {
                if let Some((_, value)) =
                    desk.dialog.as_mut().and_then(|it| it.secret_field.as_mut())
                {
                    *value = text;
                }
            }));
            secret.key = Some(Rc::new(|key| match key {
                Key::Enter { .. } => {
                    enter(Desk::confirm_dialog);
                    true
                }
                Key::Escape => {
                    enter(Desk::close_dialog);
                    true
                }
                _ => false,
            }));
            parts.push(boxed(
                theme,
                gugugaga_kit::element::field(secret).name(label.clone()),
            ));
        }
        if let Some(error) = &dialog.error {
            parts.push(words(error, 12.5, theme.destructive).lines(6));
        }
        let kind = if dialog.destructive {
            Kind::Destructive
        } else {
            Kind::Primary
        };
        let mut buttons = vec![space()];
        if let Some((title, act)) = dialog.other.as_ref().filter(|_| !dialog.busy) {
            let act = Rc::clone(act);
            let other = button(theme, title, Kind::Secondary, on(move |desk| act(desk)));
            buttons = vec![other, space()];
        }
        if dialog.busy {
            buttons.push(spinner(16.0));
        }
        buttons.push(button(
            theme,
            self.say("取消", "Cancel"),
            Kind::Quiet,
            on(Desk::close_dialog),
        ));
        buttons.push(
            button(theme, &dialog.action, kind, on(Desk::confirm_dialog)).opacity(if dialog.busy {
                0.5
            } else {
                1.0
            }),
        );
        parts.push(row(buttons).gap(8.0));
        let wide = if dialog.script.is_some() {
            560.0
        } else {
            400.0
        };
        let panel = column(parts).width(wide).gap(12.0).padding(18.0);
        Some(floating(theme, "dialog", panel))
    }

    pub(super) fn notice_layer(&self) -> Option<Element> {
        let theme = &self.theme;
        if self.notices.is_empty() {
            return None;
        }
        let notices = self.notices.iter().map(|notice| {
            let id = notice.id;
            let mut said = vec![words(&notice.text, 13.0, theme.foreground).lines(4)];
            if let Some((title, act)) = &notice.act {
                let act = Rc::clone(act);
                // Once is enough: it is not there any more for a second click.
                let once: Handler<Click> = Rc::new(move |click| {
                    act(click);
                    super::enter(move |desk| desk.notices.retain(|it| it.id != id));
                });
                said.push(row([button(theme, title, Kind::Secondary, once)]));
            }
            let sign = if notice.is_trouble {
                icon("exclamationmark.circle", 15.0, theme.warning)
            } else {
                icon("info.circle", 15.0, theme.muted_foreground)
            };
            row([
                sign,
                column(said).gap(8.0).grow(),
                symbol(
                    theme,
                    "xmark",
                    self.say("关闭提示", "Dismiss"),
                    on(move |desk| {
                        desk.notices.retain(|it| it.id != id);
                    }),
                ),
            ])
            .key(format!("notice-{id}"))
            .name("notice")
            .align(Align::Start)
            .gap(8.0)
            .padding(12.0)
            .radius(10.0)
            .border(theme.border)
            .background(theme.popover)
            .shadow()
            .on_hover(hears(move |desk: &mut Self, is_near: bool| {
                desk.unchanged = true;
                let mut notices = desk.notices.iter_mut();
                if let Some(notice) = notices.find(|it| it.id == id) {
                    notice.is_held = is_near;
                }
            }))
        });
        Some(column(notices).key("notices").gap(8.0).width(340.0).place(
            None,
            Some(16.0),
            Some(16.0 + self.status_bar_height()),
            None,
        ))
    }
}
