//! The smallest thing worth measuring: a window of full size with a sidebar, a terminal and a long
//! chat. It stays out of sight and never takes the focus.
//!
//! `sample memory` waits a minute and says what it takes. `sample stress` floods the terminal.
//! `sample typing` puts Chinese together the way an input method does. `sample picture <file.png>`.

use block2::RcBlock;
use gugugaga_kit::glyphs::Glyphs;
use gugugaga_kit::memory::footprint;
use gugugaga_kit::terminal::{Emulator, Input, Size, TerminalView};
use gugugaga_kit::theme::{Palette, Rgb};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{define_class, msg_send, AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::*;
use objc2_foundation::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

const WIDTH: f64 = 1512.0;
const HEIGHT: f64 = 868.0;
const SIDEBAR: f64 = 270.0;
const COMPOSER: f64 = 96.0;

fn rect(x: f64, y: f64, width: f64, height: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(width, height))
}

fn text(words: &str, font: &NSFont, color: &NSColor) -> Retained<NSMutableAttributedString> {
    let string = NSMutableAttributedString::initWithString(
        NSMutableAttributedString::alloc(),
        &NSString::from_str(words),
    );
    let all = NSRange::new(0, string.length());
    // SAFETY: the values are of the types these attributes ask for.
    unsafe {
        string.addAttribute_value_range(NSFontAttributeName, font, all);
        string.addAttribute_value_range(NSForegroundColorAttributeName, color, all);
    }
    string
}

struct RowsIvars {
    messages: Vec<Retained<NSMutableAttributedString>>,
    heights: RefCell<HashMap<isize, f64>>,
    is_chat: bool,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and this adds no Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = RowsIvars]
    struct Rows;

    // SAFETY: NSObjectProtocol has no requirements.
    unsafe impl NSObjectProtocol for Rows {}
    // SAFETY: the protocol has no required methods.
    unsafe impl NSControlTextEditingDelegate for Rows {}

    // SAFETY: the method has the types AppKit passes.
    unsafe impl NSTableViewDataSource for Rows {
        #[unsafe(method(numberOfRowsInTableView:))]
        fn count(&self, _table: &NSTableView) -> isize {
            self.ivars().messages.len() as isize
        }
    }

    // SAFETY: the methods have the types AppKit passes.
    unsafe impl NSTableViewDelegate for Rows {
        #[unsafe(method_id(tableView:viewForTableColumn:row:))]
        fn view(
            &self,
            table: &NSTableView,
            _column: Option<&NSTableColumn>,
            row: isize,
        ) -> Option<Retained<NSView>> {
            Some(self.row(table, row))
        }

        #[unsafe(method(tableView:heightOfRow:))]
        fn height(&self, table: &NSTableView, row: isize) -> f64 {
            if !self.ivars().is_chat {
                return 44.0;
            }
            let known = self.ivars().heights.borrow().get(&row).copied();
            known.unwrap_or_else(|| {
                let room = NSSize::new(table.bounds().size.width - 34.0, 1e6);
                let options = NSStringDrawingOptions::UsesLineFragmentOrigin
                    | NSStringDrawingOptions::UsesFontLeading;
                let size = self.ivars().messages[row as usize]
                    .boundingRectWithSize_options_context(room, options, None);
                let height = size.size.height.ceil() + 20.0;
                self.ivars().heights.borrow_mut().insert(row, height);
                height
            })
        }
    }
);

impl Rows {
    fn row(&self, table: &NSTableView, row: isize) -> Retained<NSView> {
        let words = &self.ivars().messages[row as usize];
        let name = NSString::from_str("row");
        // SAFETY: only views made below carry this name.
        let known = unsafe { table.makeViewWithIdentifier_owner(&name, None) };
        if self.ivars().is_chat {
            let view = known
                .and_then(|it| it.downcast::<NSTextView>().ok())
                .unwrap_or_else(|| {
                    let view = NSTextView::initWithFrame(
                        NSTextView::alloc(self.mtm()),
                        rect(0.0, 0.0, 100.0, 10.0),
                    );
                    view.setEditable(false);
                    view.setDrawsBackground(false);
                    view.setTextContainerInset(NSSize::new(12.0, 8.0));
                    view.setIdentifier(Some(&name));
                    view
                });
            // SAFETY: called on the main thread.
            if let Some(storage) = unsafe { view.textStorage() } {
                storage.setAttributedString(words);
            }
            return view.into_super().into_super();
        }
        let row = NSView::initWithFrame(NSView::alloc(self.mtm()), rect(0.0, 0.0, SIDEBAR, 44.0));
        if let Some(image) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str("arrow.triangle.branch"),
            None,
        ) {
            let icon = NSImageView::imageViewWithImage(&image, self.mtm());
            icon.setFrame(rect(12.0, 14.0, 16.0, 16.0));
            row.addSubview(&icon);
        }
        let title = NSTextField::labelWithAttributedString(words, self.mtm());
        title.setFrame(rect(36.0, 22.0, SIDEBAR - 48.0, 18.0));
        row.addSubview(&title);
        let detail = NSTextField::labelWithString(
            &NSString::from_str("Claude 正在工作 · 3 个文件"),
            self.mtm(),
        );
        detail.setFont(Some(&NSFont::systemFontOfSize(11.0)));
        detail.setTextColor(Some(&NSColor::secondaryLabelColor()));
        detail.setFrame(rect(36.0, 5.0, SIDEBAR - 48.0, 15.0));
        row.addSubview(&detail);
        row
    }
}

fn table(
    main: MainThreadMarker,
    frame: NSRect,
    messages: Vec<Retained<NSMutableAttributedString>>,
    is_chat: bool,
) -> (
    Retained<NSScrollView>,
    Retained<NSTableView>,
    Retained<Rows>,
) {
    let this = Rows::alloc(main).set_ivars(RowsIvars {
        messages,
        heights: RefCell::default(),
        is_chat,
    });
    // SAFETY: NSObject's initializer.
    let rows: Retained<Rows> = unsafe { msg_send![super(this), init] };
    let list = NSTableView::initWithFrame(
        NSTableView::alloc(main),
        rect(0.0, 0.0, frame.size.width, frame.size.height),
    );
    let column =
        NSTableColumn::initWithIdentifier(NSTableColumn::alloc(main), &NSString::from_str("all"));
    column.setWidth(frame.size.width);
    list.addTableColumn(&column);
    list.setHeaderView(None);
    list.setStyle(NSTableViewStyle::Plain);
    list.setIntercellSpacing(NSSize::new(0.0, 0.0));
    list.setBackgroundColor(&NSColor::clearColor());
    // SAFETY: the caller keeps `rows` for as long as the table.
    unsafe {
        list.setDataSource(Some(ProtocolObject::from_ref(&*rows)));
        list.setDelegate(Some(ProtocolObject::from_ref(&*rows)));
    }
    let scroll = NSScrollView::initWithFrame(NSScrollView::alloc(main), frame);
    scroll.setDocumentView(Some(&list));
    scroll.setHasVerticalScroller(true);
    scroll.setDrawsBackground(false);
    (scroll, list, rows)
}

fn conversation() -> Vec<Retained<NSMutableAttributedString>> {
    let (body, code) = (
        NSFont::systemFontOfSize(14.0),
        NSFont::monospacedSystemFontOfSize_weight(12.5, 0.0),
    );
    let (front, soft) = (Rgb::hex(0xf0f0f0).color(), Rgb::hex(0xacacac).color());
    (0..200)
        .map(|at| {
            let message = text(&format!("第 {at} 条：把工作区列表改成虚拟滚动，保留键盘导航。The sidebar should only build the rows it shows.\n"), &body, &front);
            for part in 0..at % 5 {
                message.appendAttributedString(&text(&format!("\nfn visible_rows_{part}(&self) -> Range<usize> {{\n    let first = self.scroll / ROW;\n    first..first + self.height / ROW + 1\n}}\n"), &code, &soft));
                message.appendAttributedString(&text("改完以后跑一遍测试，再看一眼截图。滚动到底部时要停在最后一条，新消息进来不能跳。", &body, &front));
            }
            message
        })
        .collect()
}

fn output(lines: usize) -> String {
    use std::fmt::Write;
    let mut all = String::new();
    for line in 0..lines {
        let _ = write!(all, "\x1b[32m{line:>6}\x1b[0m \x1b[1;34msrc/backend/projects/mod.rs\x1b[0m:{line} 工作区 \x1b[33mwarning\x1b[0m unused variable `it` \x1b[2m(dead code)\x1b[0m\r\n");
    }
    all
}

struct Sample {
    window: Retained<NSWindow>,
    terminal: Retained<TerminalView>,
    emulator: Emulator,
    composer: Retained<NSTextView>,
    chat: Retained<NSTableView>,
    typed: Rc<RefCell<String>>,
    _rows: [Retained<Rows>; 2],
}

fn build(main: MainThreadMarker) -> Sample {
    let style = NSWindowStyleMask::Titled
        | NSWindowStyleMask::Resizable
        | NSWindowStyleMask::FullSizeContentView;
    // SAFETY: the window is kept by its owner, and told not to free itself.
    let window = unsafe {
        let window = NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(main),
            rect(-20_000.0, 100.0, WIDTH, HEIGHT),
            style,
            NSBackingStoreType::Buffered,
            false,
        );
        window.setReleasedWhenClosed(false);
        window
    };
    // In the screen's wider space every view with colours takes twice the memory.
    window.setColorSpace(Some(&NSColorSpace::sRGBColorSpace()));
    window.setTitlebarAppearsTransparent(true);
    window.setBackgroundColor(Some(&Rgb::hex(0x0a0a0a).color()));
    // SAFETY: a constant AppKit defines.
    let dark = NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua });
    window.setAppearance(dark.as_deref());
    window.setAlphaValue(0.0);
    window.setIgnoresMouseEvents(true);
    let root = NSView::initWithFrame(NSView::alloc(main), rect(0.0, 0.0, WIDTH, HEIGHT));
    root.setWantsLayer(true);
    window.setContentView(Some(&root));

    let title = NSFont::systemFontOfSize(13.0);
    let names = (0..30)
        .map(|at| {
            text(
                &format!("native-ui-{at} 侧栏改造"),
                &title,
                &NSColor::labelColor(),
            )
        })
        .collect();
    let (sidebar, _, side_rows) = table(main, rect(0.0, 0.0, SIDEBAR, HEIGHT - 40.0), names, false);
    root.addSubview(&sidebar);

    let half = (WIDTH - SIDEBAR) / 2.0;
    let typed = Rc::new(RefCell::new(String::new()));
    let heard = Rc::clone(&typed);
    let emulator = Emulator::new(
        Size {
            columns: 80,
            rows: 24,
        },
        2000,
        |_| {},
    );
    let terminal = TerminalView::new(
        gugugaga_kit::platform::MainThread::from_marker(main),
        emulator.clone(),
        Palette::dark(),
        Glyphs::new("Menlo", 13.0, 1.0),
        move |input| {
            if let Input::Text(text) = input {
                heard.borrow_mut().push_str(&text);
            }
        },
    );
    terminal.setFrame(rect(SIDEBAR, 0.0, half, HEIGHT - 40.0));
    root.addSubview(&terminal);
    emulator.feed(output(2500).as_bytes());
    terminal.refresh();

    let (chat_view, chat, chat_rows) = table(
        main,
        rect(SIDEBAR + half, COMPOSER, half, HEIGHT - 40.0 - COMPOSER),
        conversation(),
        true,
    );
    root.addSubview(&chat_view);
    let composer = NSTextView::initWithFrame(
        NSTextView::alloc(main),
        rect(0.0, 0.0, half - 24.0, COMPOSER - 24.0),
    );
    composer.setFont(Some(&NSFont::systemFontOfSize(14.0)));
    composer.setBackgroundColor(&Rgb::hex(0x171717).color());
    let holder = NSScrollView::initWithFrame(
        NSScrollView::alloc(main),
        rect(SIDEBAR + half + 12.0, 12.0, half - 24.0, COMPOSER - 24.0),
    );
    holder.setDocumentView(Some(&composer));
    root.addSubview(&holder);
    chat.scrollRowToVisible(199);
    window.orderFrontRegardless();
    // macOS cut it to what fits on the screen.
    window.setContentSize(NSSize::new(WIDTH, HEIGHT));
    Sample {
        window,
        terminal,
        emulator,
        composer,
        chat,
        typed,
        _rows: [side_rows, chat_rows],
    }
}

fn after(seconds: f64, repeats: bool, work: impl Fn() + 'static) {
    let block = RcBlock::new(move |_: NonNull<NSTimer>| work());
    // SAFETY: the timer runs on the main thread, where the block was made.
    unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(seconds, repeats, &block) };
}

fn say_memory(when: &str) {
    println!("{when:<28} {:.1} MB", footprint() as f64 / 1_048_576.0);
}

fn picture(sample: &Sample, file: &str) {
    let Some(root) = sample.window.contentView() else {
        return;
    };
    let all = root.bounds();
    let Some(bitmap) = root.bitmapImageRepForCachingDisplayInRect(all) else {
        return;
    };
    if let Some(canvas) = NSGraphicsContext::graphicsContextWithBitmapImageRep(&bitmap) {
        NSGraphicsContext::saveGraphicsState_class();
        NSGraphicsContext::setCurrentContext(Some(&canvas));
        sample.window.backgroundColor().setFill();
        NSRectFill(all);
        NSGraphicsContext::restoreGraphicsState_class();
    }
    root.cacheDisplayInRect_toBitmapImageRep(all, &bitmap);
    // SAFETY: an empty dictionary is valid for every file type.
    let data = unsafe {
        bitmap.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
    };
    if let Some(data) = data {
        std::fs::write(file, data.to_vec()).expect("the picture can be written");
        println!("picture {}x{}", bitmap.pixelsWide(), bitmap.pixelsHigh());
    }
}

/// Speaks to both text views as an input method does.
fn typing(sample: &Sample) {
    let none = NSRange::new(NSNotFound as usize, 0);
    let (part, whole) = (NSString::from_str("ni hao"), NSString::from_str("你好"));
    let clients: [(&str, &ProtocolObject<dyn NSTextInputClient>); 2] = [
        ("terminal", ProtocolObject::from_ref(&*sample.terminal)),
        ("composer", ProtocolObject::from_ref(&*sample.composer)),
    ];
    for (name, client) in clients {
        let object: &AnyObject = &part;
        // SAFETY: strings are what these methods take.
        unsafe {
            client.setMarkedText_selectedRange_replacementRange(object, NSRange::new(6, 0), none)
        };
        let composing = (client.hasMarkedText(), client.markedRange().length);
        // SAFETY: a null pointer means the range is not asked for.
        let place = unsafe {
            client.firstRectForCharacterRange_actualRange(NSRange::new(0, 0), std::ptr::null_mut())
        };
        if name == "terminal" {
            sample.terminal.displayIfNeeded();
            picture(sample, "/tmp/gugugaga-kit-typing.png");
        }
        let object: &AnyObject = &whole;
        // SAFETY: as above.
        unsafe { client.insertText_replacementRange(object, none) };
        println!("{name}: composing {composing:?}, candidates at {:.0},{:.0} height {:.0}, then still composing {}", place.origin.x, place.origin.y, place.size.height, client.hasMarkedText());
    }
    println!(
        "terminal got {:?}, composer holds {:?}",
        sample.typed.borrow(),
        sample.composer.string().to_string()
    );
}

fn stress(sample: Rc<Sample>) {
    const TOTAL: usize = 200 << 20;
    let (done, fed) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicU64::new(0)),
    );
    let started = Instant::now();
    let (emulator, over, count) = (sample.emulator.clone(), Arc::clone(&done), Arc::clone(&fed));
    std::thread::spawn(move || {
        let block = output(700);
        while (count.load(Ordering::Relaxed) as usize) < TOTAL {
            emulator.feed(block.as_bytes());
            count.fetch_add(block.len() as u64, Ordering::Relaxed);
        }
        over.store(true, Ordering::Release);
    });
    let (last, worst, draws, spent) = (
        Cell::new(Instant::now()),
        Cell::new(0.0_f64),
        Cell::new(0_u32),
        Cell::new(0.0_f64),
    );
    let waited = Cell::new(0.0_f64);
    after(1.0 / 60.0, true, move || {
        let gap = last.replace(Instant::now()).elapsed().as_secs_f64() * 1000.0;
        let begun = Instant::now();
        sample.terminal.refresh();
        waited.set(waited.get() + begun.elapsed().as_secs_f64() * 1000.0);
        sample.terminal.displayIfNeeded();
        let took = begun.elapsed().as_secs_f64() * 1000.0;
        draws.set(draws.get() + 1);
        spent.set(spent.get() + took);
        worst.set(worst.get().max(gap));
        if done.load(Ordering::Acquire) {
            let seconds = started.elapsed().as_secs_f64();
            let read = fed.load(Ordering::Relaxed) as f64 / 1_048_576.0;
            println!(
                "{read:.0} MB in {seconds:.1} s = {:.0} MB/s",
                read / seconds
            );
            println!(
                "{} frames, waiting {:.1} ms, waiting and drawing {:.1} ms on average, longest gap {:.0} ms",
                draws.get(),
                waited.get() / f64::from(draws.get()),
                spent.get() / f64::from(draws.get()),
                worst.get()
            );
            println!(
                "{}",
                sample.emulator.text().lines().last().unwrap_or_default()
            );
            say_memory("right after the flood");
            done.store(false, Ordering::Release);
            after(8.0, false, || {
                say_memory("8 s later");
                std::process::exit(0);
            });
        }
    });
}

fn main() {
    let main = MainThreadMarker::new().expect("main runs on the main thread");
    let mut arguments = std::env::args().skip(1);
    let task = arguments.next().unwrap_or_default();
    let file = arguments
        .next()
        .unwrap_or_else(|| "/tmp/gugugaga-kit-sample.png".into());
    say_memory("before any window");
    let app = NSApplication::sharedApplication(main);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let sample = Rc::new(build(main));
    println!(
        "scale {} terminal {:?}",
        sample.window.backingScaleFactor(),
        sample.terminal.size()
    );
    match task.as_str() {
        "memory" => {
            let started = Instant::now();
            for at in [2.0, 20.0, 40.0, 60.0] {
                after(at, false, move || {
                    say_memory(&format!("{:.0} s", started.elapsed().as_secs_f64()))
                });
            }
            let turning = Rc::clone(&sample);
            // Read the whole conversation once, as people do.
            for (step, at) in (5..15).enumerate() {
                let turning = Rc::clone(&turning);
                after(f64::from(at), false, move || {
                    turning.chat.scrollRowToVisible(step as isize * 20)
                });
            }
            after(61.0, false, || {
                let own = std::process::id().to_string();
                let seen = std::process::Command::new("/usr/bin/vmmap")
                    .args(["-summary", &own])
                    .output();
                let seen = String::from_utf8_lossy(&seen.expect("vmmap runs").stdout).into_owned();
                for line in seen.lines().filter(|it| {
                    [
                        "Physical", "REGION", "MALLOC_", "CoreAnim", "IOSurf", "IOAcc", "CG ",
                        "TOTAL  ", "Stack  ", "__DATA", "Image", "CoreUI",
                    ]
                    .iter()
                    .any(|name| it.starts_with(name))
                }) {
                    println!("{line}");
                }
                std::process::exit(0);
            });
        }
        "stress" => {
            let sample = Rc::clone(&sample);
            after(1.0, false, move || stress(Rc::clone(&sample)));
        }
        "typing" => {
            let sample = Rc::clone(&sample);
            after(1.0, false, move || {
                typing(&sample);
                std::process::exit(0);
            });
        }
        _ => {
            let sample = Rc::clone(&sample);
            after(1.5, false, move || {
                picture(&sample, &file);
                std::process::exit(0);
            });
        }
    }
    app.run();
}
