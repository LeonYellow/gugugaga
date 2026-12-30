//! Menus of the system, described by what they offer.

#[cfg(target_os = "macos")]
use objc2::rc::Retained;
#[cfg(target_os = "macos")]
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, Sel};
#[cfg(target_os = "macos")]
use objc2::{
    define_class, msg_send, sel, AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly,
};
#[cfg(target_os = "macos")]
use objc2_app_kit::{
    NSControlStateValueOff, NSControlStateValueOn, NSEventModifierFlags, NSImage,
    NSImageSymbolConfiguration, NSMenu, NSMenuItem,
};
#[cfg(target_os = "macos")]
use objc2_foundation::{NSData, NSPoint, NSSize, NSString};
use std::rc::Rc;

use crate::platform::View;
use crate::theme::Rgba;

#[derive(Clone)]
pub enum Item {
    Act(Act),
    Group {
        title: String,
        items: Vec<Item>,
    },
    /// A word above the items that follow.
    Heading(String),
    Line,
}

#[derive(Clone)]
pub struct Act {
    pub title: String,
    pub symbol: Option<String>,
    pub color: Option<Rgba>,
    /// A picture instead of a symbol. A plain one takes the colour of the words.
    pub art: Option<Art>,
    pub checked: bool,
    pub enabled: bool,
    /// As it is written, such as `⇧⌘P`. It is only shown; the owner listens for keys.
    pub shortcut: String,
    /// Smaller words below the title.
    pub about: String,
    pub run: Rc<dyn Fn()>,
}

/// A picture given as a file's content.
#[derive(Clone)]
pub struct Art {
    pub data: Rc<Vec<u8>>,
    pub plain: bool,
}

pub fn act(title: impl Into<String>, run: impl Fn() + 'static) -> Act {
    Act {
        title: title.into(),
        symbol: None,
        color: None,
        art: None,
        checked: false,
        enabled: true,
        shortcut: String::new(),
        about: String::new(),
        run: Rc::new(run),
    }
}

impl Act {
    pub fn symbol(mut self, name: &str) -> Self {
        self.symbol = Some(name.into());
        self
    }
    pub fn color(mut self, color: Rgba) -> Self {
        self.color = Some(color);
        self
    }
    pub fn art(mut self, art: Option<Art>) -> Self {
        self.art = art;
        self
    }
    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }
    pub fn about(mut self, about: impl Into<String>) -> Self {
        self.about = about.into();
        self
    }
    pub fn shortcut(mut self, shortcut: impl Into<String>) -> Self {
        self.shortcut = shortcut.into();
        self
    }
}

impl From<Act> for Item {
    fn from(act: Act) -> Self {
        Self::Act(act)
    }
}

#[cfg(target_os = "macos")]
pub struct TargetIvars {
    acts: Vec<Rc<dyn Fn()>>,
}

#[cfg(target_os = "macos")]
define_class!(
    /// Hears which item was chosen. Items know theirs by number.
    // SAFETY: NSObject has no subclassing requirements, and this adds no Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = TargetIvars]
    struct Target;

    // SAFETY: NSObjectProtocol has no requirements.
    unsafe impl NSObjectProtocol for Target {}

    impl Target {
        #[unsafe(method(choose:))]
        fn choose(&self, item: &NSMenuItem) {
            if let Some(act) = self.ivars().acts.get(item.tag() as usize) {
                crate::views::let_go();
                act();
            }
        }
    }
);

/// Every item that does something, in the order of their numbers.
#[cfg(target_os = "macos")]
fn acts(items: &[Item], all: &mut Vec<Rc<dyn Fn()>>) {
    for item in items {
        match item {
            Item::Act(act) => all.push(Rc::clone(&act.run)),
            Item::Group { items, .. } => acts(items, all),
            Item::Heading(_) | Item::Line => {}
        }
    }
}

/// The key and its modifiers from how a shortcut is written.
#[cfg(target_os = "macos")]
fn keys(shortcut: &str) -> (String, NSEventModifierFlags) {
    let mut flags = NSEventModifierFlags::empty();
    let mut key = String::new();
    for letter in shortcut.chars() {
        match letter {
            '⌘' => flags |= NSEventModifierFlags::Command,
            '⇧' => flags |= NSEventModifierFlags::Shift,
            '⌥' => flags |= NSEventModifierFlags::Option,
            '⌃' => flags |= NSEventModifierFlags::Control,
            '↩' => key.push('\r'),
            '⌫' => key.push('\u{8}'),
            '←' => key.push('\u{f702}'),
            '→' => key.push('\u{f703}'),
            '↑' => key.push('\u{f700}'),
            '↓' => key.push('\u{f701}'),
            other => key.extend(other.to_lowercase()),
        }
    }
    (key, flags)
}

#[cfg(target_os = "macos")]
fn fill(
    menu: &NSMenu,
    items: &[Item],
    target: &AnyObject,
    next: &mut isize,
    main: MainThreadMarker,
) {
    for item in items {
        let made = match item {
            Item::Line => NSMenuItem::separatorItem(main),
            Item::Heading(title) => {
                NSMenuItem::sectionHeaderWithTitle(&NSString::from_str(title), main)
            }
            Item::Group { title, items } => {
                let made = NSMenuItem::new(main);
                made.setTitle(&NSString::from_str(title));
                let inner = NSMenu::new(main);
                inner.setAutoenablesItems(false);
                fill(&inner, items, target, next, main);
                made.setSubmenu(Some(&inner));
                made
            }
            Item::Act(act) => {
                let made = NSMenuItem::new(main);
                made.setTitle(&NSString::from_str(&act.title));
                made.setTag(*next);
                *next += 1;
                made.setEnabled(act.enabled);
                made.setState(if act.checked {
                    NSControlStateValueOn
                } else {
                    NSControlStateValueOff
                });
                if let Some(symbol) = &act.symbol {
                    let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                        &NSString::from_str(symbol),
                        None,
                    );
                    let image = match (image, act.color) {
                        (Some(image), Some(color)) => {
                            let how =
                                NSImageSymbolConfiguration::configurationWithHierarchicalColor(
                                    &color.color(),
                                );
                            image.imageWithSymbolConfiguration(&how).or(Some(image))
                        }
                        (image, _) => image,
                    };
                    made.setImage(image.as_deref());
                }
                if let Some(Art { data, plain }) = &act.art {
                    let data = NSData::with_bytes(data);
                    let image = NSImage::initWithData(NSImage::alloc(), &data);
                    if let Some(image) = &image {
                        image.setSize(NSSize::new(16.0, 16.0));
                        image.setTemplate(*plain);
                    }
                    made.setImage(image.as_deref());
                }
                if !act.about.is_empty() {
                    made.setSubtitle(Some(&NSString::from_str(&act.about)));
                }
                let (key, flags) = keys(&act.shortcut);
                made.setKeyEquivalent(&NSString::from_str(&key));
                made.setKeyEquivalentModifierMask(flags);
                // SAFETY: the target has this method, and outlives the menu while it is open.
                unsafe {
                    made.setTarget(Some(target));
                    made.setAction(Some(sel!(choose:)));
                }
                made
            }
        };
        menu.addItem(&made);
    }
}

/// A menu, and what has to be kept for as long as something in it can be chosen.
#[cfg(target_os = "macos")]
pub(crate) fn build(
    items: &[Item],
    main: MainThreadMarker,
) -> (Retained<NSMenu>, Retained<NSObject>) {
    let mut all = Vec::new();
    acts(items, &mut all);
    let this = Target::alloc(main).set_ivars(TargetIvars { acts: all });
    // SAFETY: NSObject's initializer.
    let target: Retained<Target> = unsafe { msg_send![super(this), init] };
    let menu = NSMenu::new(main);
    menu.setAutoenablesItems(false);
    fill(&menu, items, &target, &mut 0, main);
    (menu, Retained::into_super(target))
}

/// Opens a menu at a point of a view, measured in the view's own coordinates. Returns once it is
/// closed again.
pub fn open(items: &[Item], view: &View, x: f64, y: f64) {
    #[cfg(target_os = "macos")]
    {
        let Some(main) = MainThreadMarker::new() else {
            return;
        };
        let (menu, _target) = build(items, main);
        menu.popUpMenuPositioningItem_atLocation_inView(None, NSPoint::new(x, y), Some(view.ns()));
    }
    #[cfg(target_os = "windows")]
    {
        crate::win::menu::open(items, view.win(), x, y);
    }
}

/// An item for a menu of the system, which calls `action` on its target.
#[cfg(target_os = "macos")]
pub(crate) fn plain(
    main: MainThreadMarker,
    offer: &crate::element::Offer,
    action: Sel,
) -> Retained<NSMenuItem> {
    let mut title = offer.title.clone();
    if !offer.shortcut.is_empty() {
        title = format!("{title}  {}", offer.shortcut);
    }
    // SAFETY: the target knows the action, which takes a sender.
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(main),
            &NSString::from_str(&title),
            Some(action),
            &NSString::new(),
        )
    };
    let name = NSString::from_str(&offer.symbol);
    let sign = NSImage::imageWithSystemSymbolName_accessibilityDescription(&name, None);
    item.setImage(sign.as_deref());
    item
}

/// The items as text, for tests: a menu that is open would stop them.
pub fn describe(items: &[Item]) -> Vec<String> {
    let mut all = Vec::new();
    for item in items {
        match item {
            Item::Act(act) => all.push(act.title.clone()),
            Item::Group { title, items } => {
                all.extend(
                    describe(items)
                        .into_iter()
                        .map(|it| format!("{title} › {it}")),
                );
            }
            Item::Heading(_) | Item::Line => {}
        }
    }
    all
}

/// Does what the item of this title does. False when there is none, or it is off.
pub fn choose(items: &[Item], title: &str) -> bool {
    items.iter().any(|item| match item {
        Item::Act(act) if act.enabled && act.title == title => {
            crate::views::let_go();
            (act.run)();
            true
        }
        Item::Group {
            title: group,
            items,
        } => {
            let rest = title
                .strip_prefix(group.as_str())
                .and_then(|it| it.strip_prefix(" › "));
            rest.is_some_and(|rest| choose(items, rest))
        }
        _ => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn finds_items_by_title() {
        let count = Rc::new(Cell::new(0));
        let (one, two) = (Rc::clone(&count), Rc::clone(&count));
        let items = vec![
            act("Open", move || one.set(one.get() + 1)).into(),
            Item::Line,
            Item::Group {
                title: "More".into(),
                items: vec![
                    act("Deep", move || two.set(two.get() + 10)).into(),
                    act("Off", || {}).enabled(false).into(),
                ],
            },
        ];
        assert_eq!(describe(&items), ["Open", "More › Deep", "More › Off"]);
        assert!(choose(&items, "Open") && choose(&items, "More › Deep"));
        assert!(!choose(&items, "More › Off") && !choose(&items, "Deep"));
        assert_eq!(count.get(), 11);
        #[cfg(target_os = "macos")]
        assert_eq!(
            keys("⇧⌘P"),
            (
                "p".into(),
                NSEventModifierFlags::Shift | NSEventModifierFlags::Command
            )
        );
    }
}
