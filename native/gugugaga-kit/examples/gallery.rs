//! Every control in one window, light or dark, driven by real events. `gallery <file.png> [light]`.

use block2::RcBlock;
use gugugaga_kit::element::*;
use gugugaga_kit::list::{List, RowHeight};
use gugugaga_kit::theme::{Rgba, Theme};
use gugugaga_kit::tree::Tree;
use gugugaga_kit::views::Pane;
use gugugaga_kit::{drive, menu, picture};
use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::*;
use objc2_foundation::*;
use std::cell::RefCell;
use std::ptr::NonNull;
use std::rc::Rc;

#[derive(Default)]
struct Page {
    clicks: usize,
    name: String,
    note: String,
    on: bool,
    rows: usize,
    width: f64,
    dialog: bool,
}

type Shared = Rc<RefCell<Page>>;

fn button(theme: &Theme, title: &str, primary: bool, act: Handler<Click>) -> Element {
    let (back, front) = if primary {
        (theme.primary, theme.primary_foreground)
    } else {
        (theme.secondary, theme.foreground)
    };
    row([words(title, 13.0, front).medium()])
        .name(title)
        .height(30.0)
        .pad_x(12.0)
        .radius(7.0)
        .background(back)
        .hover(back.alpha(0.85))
        .on_click(act)
}

fn boxed(theme: &Theme, inner: Element) -> Element {
    row([inner])
        .pad(6.0, 10.0, 6.0, 10.0)
        .radius(7.0)
        .border(theme.border)
        .background(theme.background)
}

fn view(page: &Shared, theme: &Theme) -> Element {
    let on = |act: fn(&mut Page)| -> Handler<Click> {
        let page = Rc::clone(page);
        Rc::new(move |_| act(&mut page.borrow_mut()))
    };
    let state = page.borrow();
    let (typed, noted, switched, dragged) = (
        Rc::clone(page),
        Rc::clone(page),
        Rc::clone(page),
        Rc::clone(page),
    );
    let base = Field {
        value: String::new(),
        placeholder: String::new(),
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
    };
    let start = state.width;
    let rows = {
        let (front, soft, over) = (
            theme.foreground,
            theme.muted_foreground,
            theme.sidebar_accent,
        );
        list(List::new(
            state.rows,
            RowHeight::About(40.0),
            |at| format!("row-{at}"),
            move |at| {
                row([
                    icon("arrow.triangle.branch", 16.0, soft),
                    column([
                        words(format!("工作区 {at}"), 13.0, front).medium(),
                        words(
                            "高度不一的行：".to_owned() + &"内容 ".repeat(at % 7 * 6),
                            12.0,
                            soft,
                        )
                        .lines(0),
                    ])
                    .grow(),
                ])
                .name(format!("row {at}"))
                .align(Align::Start)
                .gap(8.0)
                .padding(8.0)
                .radius(6.0)
                .hover(over)
            },
        ))
        .name("rows")
    };
    let sidebar = column([
        row([
            words("列表", 11.0, theme.muted_foreground).semibold(),
            space(),
            icon("plus", 14.0, theme.foreground),
        ])
        .padding(10.0),
        rows,
    ])
    .width(state.width)
    .background(theme.sidebar);
    let handle = row([])
        .width(5.0)
        .name("divider")
        .cursor(Cursor::ResizeColumns)
        .on_drag(Rc::new(move |drag: Drag| {
            dragged.borrow_mut().width = (start + drag.x).clamp(160.0, 400.0);
        }));
    let form = column([
        words("控件", 20.0, theme.foreground).semibold(),
        words("The quick brown fox 跳过懒狗。一行放不下的文字会在末尾变成省略号，这里故意写得很长很长很长很长很长很长很长很长。", 13.0, theme.muted_foreground),
        words("这一段可以占两行。The quick brown fox jumps over the lazy dog, then 回来再跳一次，直到第二行也写满为止，剩下的内容用省略号代替，不会把下面的控件挤开。", 13.0, theme.foreground).lines(2),
        spans(vec![span("带 "), span("颜色").color(theme.info), span(" 和 "), span("代码 fn main()").mono().background(theme.muted), span(" 的 "), span("粗体").thickness(Thickness::Bold), span("、"), span("删除").strike()], 13.0, theme.foreground),
        row([
            button(theme, "主要操作", true, on(|it| it.clicks += 1)),
            button(theme, "打开对话框", false, on(|it| it.dialog = true)),
            button(theme, "加 100 行", false, on(|it| it.rows += 100)),
            words(format!("点了 {} 次", state.clicks), 13.0, theme.muted_foreground).name("count"),
        ])
        .gap(8.0),
        boxed(theme, field(Field { value: state.name.clone(), placeholder: "单行输入".into(), changed: Some(Rc::new(move |text| typed.borrow_mut().name = text)), ..base.clone() }).name("single")),
        boxed(theme, field(Field { value: state.note.clone(), placeholder: "多行输入，随内容变高".into(), multiline: true, changed: Some(Rc::new(move |text| noted.borrow_mut().note = text)), ..base.clone() }).name("multi").max_height(120.0)),
        boxed(theme, field(Field { value: "secret".into(), secret: true, ..base }).name("secret")),
        row([
            words("开关", 13.0, theme.foreground).grow(),
            switch(Switch { on: state.on, enabled: true, changed: Some(Rc::new(move |on| switched.borrow_mut().on = on)) }).name("switch"),
        ]),
        line(theme.border),
        row([spinner(14.0), words("正在读取…", 13.0, theme.muted_foreground)]).gap(8.0),
        row(["folder", "doc.text", "terminal", "bubble.left", "globe", "gearshape", "checkmark.circle", "xmark"].map(|name| icon(name, 18.0, theme.foreground))).gap(12.0),
        row([theme.git_added, theme.git_modified, theme.git_deleted, theme.warning, theme.info, theme.success].map(|color| row([]).size(28.0, 16.0).radius(4.0).background(color))).gap(6.0),
    ])
    .gap(12.0)
    .padding(24.0);
    let main = row([sidebar, handle, scroll([form]).background(theme.background)])
        .stretch()
        .background(theme.background);
    let mut layers = vec![main];
    if state.dialog {
        let panel = column([
            words("删除工作区？", 15.0, theme.foreground).semibold(),
            words(
                "分支还在，工作目录会移到废纸篓。",
                13.0,
                theme.muted_foreground,
            )
            .lines(0),
            row([
                space(),
                button(theme, "取消", false, on(|it| it.dialog = false)),
                button(theme, "删除", true, on(|it| it.dialog = false)),
            ])
            .gap(8.0),
        ])
        .width(360.0)
        .gap(10.0)
        .padding(18.0)
        .radius(12.0)
        .border(theme.border)
        .background(theme.popover)
        .shadow();
        layers.push(
            row([panel])
                .name("dialog")
                .justify(Align::Center)
                .background(theme.scrim)
                .on_click(on(|_| ())),
        );
    }
    stack(layers)
}

fn main() {
    let main = MainThreadMarker::new().expect("main runs on the main thread");
    let mut arguments = std::env::args().skip(1);
    let file = arguments
        .next()
        .unwrap_or_else(|| "/tmp/gugugaga-kit-gallery.png".into());
    let light = arguments.next().is_some_and(|it| it == "light");
    let app = NSApplication::sharedApplication(main);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let theme = if light { Theme::light() } else { Theme::dark() };
    let (width, height) = (980.0, 700.0);
    let frame = NSRect::new(NSPoint::new(-20_000.0, 100.0), NSSize::new(width, height));
    let style = NSWindowStyleMask::Titled | NSWindowStyleMask::FullSizeContentView;
    // SAFETY: the window is kept until the process ends.
    let window = unsafe {
        let window = NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(main),
            frame,
            style,
            NSBackingStoreType::Buffered,
            false,
        );
        window.setReleasedWhenClosed(false);
        // SAFETY: constant strings AppKit defines.
        let look = if light {
            NSAppearanceNameAqua
        } else {
            NSAppearanceNameDarkAqua
        };
        window.setAppearance(NSAppearance::appearanceNamed(look).as_deref());
        window
    };
    window.setColorSpace(Some(&NSColorSpace::sRGBColorSpace()));
    window.setTitlebarSeparatorStyle(NSTitlebarSeparatorStyle::None);
    window.setAlphaValue(0.0);
    window.setIgnoresMouseEvents(true);
    let host = Pane::new(main);
    window.setContentView(Some(&host));
    window.orderFrontRegardless();
    window.setContentSize(NSSize::new(width, height));

    let page: Shared = Rc::new(RefCell::new(Page {
        rows: 60,
        width: 260.0,
        ..Page::default()
    }));
    let mt = gugugaga_kit::platform::MainThread::from_marker(main);
    let win = gugugaga_kit::platform::Window::from_ns(window.clone());
    let mut tree = Tree::new(
        mt,
        gugugaga_kit::platform::View::from_ns(Retained::into_super(host)),
    );
    let show = {
        let page = Rc::clone(&page);
        move |tree: &mut Tree| {
            tree.show(view(&page, &theme));
            tree.arrange(width, Some(height));
            theme.background.color()
        }
    };
    show(&mut tree);
    let named = |tree: &Tree, name: &str| {
        tree.find(name)
            .unwrap_or_else(|| panic!("nothing is called {name}"))
    };

    assert!(drive::click(&named(&tree, "主要操作"), None, 1));
    show(&mut tree);
    assert!(drive::click(&named(&tree, "主要操作"), None, 1));
    show(&mut tree);
    assert_eq!(page.borrow().clicks, 2);
    assert!(tree.find("点了 2 次").is_some());

    drive::click(&named(&tree, "single"), None, 1);
    drive::enter(&win, "hello 你好");
    show(&mut tree);
    assert_eq!(page.borrow().name, "hello 你好");
    assert!(drive::click(&named(&tree, "multi"), None, 1));
    drive::enter(&win, "一行\n两行\nthree");
    show(&mut tree);
    assert_eq!(page.borrow().note, "一行\n两行\nthree");

    drive::drag(&named(&tree, "divider"), 40.0, 0.0, true);
    show(&mut tree);
    assert_eq!(page.borrow().width, 300.0);
    drive::click(&named(&tree, "switch"), None, 1);
    show(&mut tree);
    assert!(page.borrow().on);
    drive::click(&named(&tree, "加 100 行"), None, 1);
    show(&mut tree);
    let seen = tree.see();
    let shown = seen
        .iter()
        .filter(|it| it.name.as_deref().is_some_and(|it| it.starts_with("row ")))
        .count();
    assert!((8..40).contains(&shown), "{shown} rows have views");
    let menu = vec![
        menu::act("复制", || {}).shortcut("⌘C").into(),
        menu::Item::Line,
    ];
    assert_eq!(menu::describe(&menu), ["复制"]);

    let first = picture::of(
        &window.contentView().expect("there is one"),
        &Rgba::hex(0).color(),
    );
    std::fs::write(
        &file,
        first.and_then(|it| picture::png(&it)).expect("a picture"),
    )
    .expect("it can be written");
    drive::click(&named(&tree, "打开对话框"), None, 1);
    let ground = show(&mut tree);
    assert!(
        !drive::click(&named(&tree, "主要操作"), None, 1),
        "the dialog lies above it"
    );
    println!(
        "{} parts, {shown} of 160 rows, footprint {:.1} MB",
        seen.len(),
        gugugaga_kit::memory::footprint() as f64 / 1_048_576.0
    );
    let done = RcBlock::new(move |_: NonNull<NSTimer>| {
        let second = picture::of(&window.contentView().expect("there is one"), &ground);
        std::fs::write(
            file.replace(".png", "-dialog.png"),
            second.and_then(|it| picture::png(&it)).expect("a picture"),
        )
        .expect("it can be written");
        println!(
            "after a while {:.1} MB",
            gugugaga_kit::memory::footprint() as f64 / 1_048_576.0
        );
        drop(tree.see());
        std::process::exit(0);
    });
    // SAFETY: the timer runs on the main thread, where the block was made.
    unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(1.0, false, &done) };
    app.run();
}
