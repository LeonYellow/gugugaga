//! The editor, driven by real keys in a window nobody sees.
//! `editor <file.png> [light] [large]` checks what the keys do, or how much memory a large file takes.

use block2::RcBlock;
use gugugaga_kit::drive::{enter, press, stroke};
use gugugaga_kit::editor::{Editor, Listener, Look, Mark, Spot};
use gugugaga_kit::element::*;
use gugugaga_kit::memory::footprint;
use gugugaga_kit::native::Native;
use gugugaga_kit::picture;
use gugugaga_kit::theme::Theme;
use gugugaga_kit::tree::Tree;
use gugugaga_kit::views::Pane;
use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::*;
use objc2_foundation::*;
use std::cell::{Cell, RefCell};
use std::ptr::NonNull;
use std::rc::Rc;
use std::time::Instant;

const SAMPLE: &str = "//! 检查令牌。
use std::time::Duration;

/* 一段很长的说明，
   跨了几行。 */
#[derive(Debug, Clone)]
pub struct Token<'a> {
    pub expires: u64,
    pub name: &'a str,
}

impl Token<'_> {
    /// 签发时间以秒计。
    pub fn is_valid(&self, now: u64) -> bool {
        let limit = Duration::from_secs(60 * 60);
        println!(\"{} 在 {now} 还剩 {:?}\", self.name, limit);
        self.expires * 1000 > now && self.name != \"\" && self.name.len() < 200 && self.name.chars().all(char::is_alphanumeric)
    }
}
";

fn look(theme: &Theme) -> Look {
    let tint = |dark: u32, light: u32| {
        gugugaga_kit::theme::Rgba::hex(if theme.dark { dark } else { light })
    };
    Look {
        font: String::new(),
        size: 13.0,
        line_height: 1.55,
        weight: 400,
        ink: theme.ink.clone(),
        wraps: true,
        minimap: false,
        sticky: true,
        folds: true,
        guides: true,
        ambiguous: true,
        vim: false,
        text: theme.foreground,
        background: theme.background,
        numbers: theme.muted_foreground.alpha(0.6),
        line: theme.foreground.alpha(0.05),
        found: tint(0x9e6a03, 0xffdf5d).alpha(0.45),
        here: tint(0xf2cc60, 0xff9632).alpha(0.6),
        added: tint(0x2ea043, 0x2da44e),
        changed: tint(0x0078d4, 0x0969da),
        removed: tint(0xf85149, 0xcf222e),
        warning: tint(0xd29922, 0x9a6700),
        error: tint(0xf85149, 0xcf222e),
        accent: tint(0x58a6ff, 0x0969da),
        border: theme.border,
    }
}

fn main() {
    let main = MainThreadMarker::new().expect("main runs on the main thread");
    let mut arguments = std::env::args().skip(1);
    let file = arguments
        .next()
        .unwrap_or_else(|| "/tmp/gugugaga-kit-editor.png".into());
    let rest: Vec<String> = arguments.collect();
    let has = move |word: &str| rest.iter().any(|it| it == word);
    let theme = if has("light") {
        Theme::light()
    } else {
        Theme::dark()
    };
    let app = NSApplication::sharedApplication(main);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let (width, height) = (760.0, 520.0);
    let frame = NSRect::new(NSPoint::new(-20_000.0, 100.0), NSSize::new(width, height));
    // SAFETY: the window is kept until the process ends.
    let window = unsafe {
        let window = NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(main),
            frame,
            NSWindowStyleMask::Titled | NSWindowStyleMask::FullSizeContentView,
            NSBackingStoreType::Buffered,
            false,
        );
        window.setReleasedWhenClosed(false);
        // SAFETY: constant strings AppKit defines.
        let look = if has("light") {
            NSAppearanceNameAqua
        } else {
            NSAppearanceNameDarkAqua
        };
        window.setAppearance(NSAppearance::appearanceNamed(look).as_deref());
        window
    };
    window.setColorSpace(Some(&NSColorSpace::sRGBColorSpace()));
    window.setAlphaValue(0.0);
    window.setIgnoresMouseEvents(true);
    let host = Pane::new(main);
    window.setContentView(Some(&host));
    window.orderFrontRegardless();
    window.setContentSize(NSSize::new(width, height));
    let megabytes = || footprint() as f64 / 1_048_576.0;
    let empty = megabytes();

    let changes = Rc::new(Cell::new(0));
    let heard = Rc::clone(&changes);
    let listener = Listener {
        changed: Some(Rc::new(move || heard.set(heard.get() + 1))),
        ..Listener::default()
    };
    let mt = gugugaga_kit::platform::MainThread::from_marker(main);
    let win = gugugaga_kit::platform::Window::from_ns(window.clone());
    let editor = Editor::new(mt, look(&theme), listener);
    let tree = Rc::new(RefCell::new(Tree::new(
        mt,
        gugugaga_kit::platform::View::from_ns(Retained::into_super(host)),
    )));
    {
        let head = row([words("token.rs", 13.0, theme.foreground)])
            .height(40.0)
            .pad_x(14.0);
        let page = column([head, native(Rc::clone(&editor) as Rc<dyn Native>)])
            .background(theme.background);
        let mut tree = tree.borrow_mut();
        tree.show(page);
        tree.arrange(width, Some(height));
    }
    if has("large") {
        let text = SAMPLE.repeat(5000);
        let started = Instant::now();
        editor.load(&text, "rs");
        println!(
            "{} 行、{:.1} MB 的文件，打开用了 {:?}",
            text.lines().count(),
            text.len() as f64 / 1e6,
            started.elapsed()
        );
    } else {
        editor.load(SAMPLE, "rs");
        check(&editor, &win, &changes);
    }
    let count = Cell::new(0);
    let step = RcBlock::new(move |_: NonNull<NSTimer>| {
        count.set(count.get() + 1);
        println!(
            "{} {:.1} MB（空的时候 {empty:.1}）",
            count.get(),
            megabytes()
        );
        let picture = || {
            let ground = theme.background.color();
            let taken = picture::of(&window.contentView().expect("there is one"), &ground);
            let png = taken.and_then(|it| picture::png(&it)).expect("a picture");
            std::fs::write(&file, png).expect("it can be written");
        };
        if !has("large") {
            picture();
            std::process::exit(0);
        }
        let started = Instant::now();
        match count.get() {
            1 => editor.go_to(Spot {
                line: 90_000,
                column: 1,
                length: 0,
            }),
            2 => enter(&win, "/*"),
            3 => editor.go_to(Spot {
                line: 10,
                column: 5,
                length: 3,
            }),
            4 => enter(&win, "x"),
            _ => {
                picture();
                std::process::exit(0);
            }
        }
        println!(
            "  第 {} 步用了 {:?}，{}",
            count.get(),
            started.elapsed(),
            editor.describe().chars().take(60).collect::<String>()
        );
    });
    // SAFETY: the timer runs on the main thread, where the block was made.
    unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(1.0, true, &step) };
    app.run();
}

/// Types and presses keys, and looks what becomes of the text.
fn check(editor: &Editor, window: &gugugaga_kit::platform::Window, changes: &Cell<usize>) {
    editor.focus();
    let line = |at: usize| {
        editor
            .text()
            .lines()
            .nth(at - 1)
            .unwrap_or_default()
            .to_owned()
    };
    let go = |line: usize, column: usize, length: usize| {
        editor.go_to(Spot {
            line,
            column,
            length,
        })
    };
    let key = |name: &str| press(window, &stroke(name));
    go(17, 9, 0);
    enter(window, "let 中文 = 1;");
    key("enter");
    assert_eq!(line(17), "        let 中文 = 1;");
    assert!(line(18).starts_with("        self.expires"), "{}", line(18));
    go(14, 47, 0);
    key("enter");
    enter(window, "if x {");
    key("enter");
    assert_eq!(
        (line(15).as_str(), line(16).as_str()),
        ("        if x {", "            ")
    );
    // All of this came at once, so it is taken back at once.
    editor.act("undo");
    assert_eq!(editor.text(), SAMPLE);
    editor.act("redo");
    assert_eq!(line(15), "        if x {");
    editor.act("undo");
    go(8, 5, 0);
    key("cmd+/");
    assert_eq!(line(8), "    // pub expires: u64,");
    key("cmd+/");
    assert_eq!(line(8), "    pub expires: u64,");
    key("alt+down");
    assert_eq!(
        (line(8).as_str(), line(9).as_str()),
        ("    pub name: &'a str,", "    pub expires: u64,")
    );
    key("alt+up");
    assert_eq!(line(8), "    pub expires: u64,");
    go(8, 1, 30);
    key("tab");
    assert_eq!(line(8), "        pub expires: u64,");
    key("shift+tab");
    assert_eq!(line(8), "    pub expires: u64,");
    let found: Vec<_> = editor.text().match_indices("name").map(|it| it.0).collect();
    let text = editor.text();
    let units = |at: usize| text[..at].encode_utf16().count();
    let found = found
        .into_iter()
        .map(|at| units(at)..units(at) + 4)
        .collect::<Vec<_>>();
    println!(
        "找到 {} 处，改了 {} 次，光标在 {:?}",
        found.len(),
        changes.get(),
        editor.caret()
    );
    editor.show_found(found, Some(1));
    editor.set_marks(vec![
        (2, Mark::Added),
        (8, Mark::Changed),
        (9, Mark::Changed),
        (13, Mark::Removed),
    ]);
}
