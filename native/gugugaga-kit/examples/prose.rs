//! A long answer with everything Markdown has, in a list that only has views for what is in sight.
//! `prose <file.png> [light]` never shows its window, and says how much memory it takes.

use block2::RcBlock;
use gugugaga_kit::element::*;
use gugugaga_kit::list::{List, RowHeight};
use gugugaga_kit::markdown::{parse, Block};
use gugugaga_kit::memory::footprint;
use gugugaga_kit::picture;
use gugugaga_kit::prose::{pieces, Prose};
use gugugaga_kit::theme::Theme;
use gugugaga_kit::tree::Tree;
use gugugaga_kit::views::Pane;
use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::*;
use objc2_foundation::*;
use std::cell::RefCell;
use std::ptr::NonNull;
use std::rc::Rc;

const SAMPLE: &str = "## 登录已经修好

问题出在 `src/login.rs` 的 **过期判断**：令牌的时间是秒，却按毫秒比较，所以刚登录就被当成过期。The *quick* brown fox ~~jumps~~ 见 [说明](https://example.com/token)。

- 统一换算成毫秒再比较，这一项故意写得很长，好看看第二行是不是和第一行的文字对齐，而不是和圆点对齐，应该是对齐的。
- 补了两个测试：
  1. 刚签发的令牌有效
  2. 过期一秒的令牌无效
- [x] 顺便删掉没人用的 `old_check`
- [ ] 还没做的

```rust
pub fn is_valid(token: &Token, now: u64) -> bool {
    // 签发时间以秒计
    token.expires * 1000 > now && token.issuer == \"gugugaga\" && token.audience.contains(\"desktop\") && token.scopes.len() > 3
}
```

| 场景 | 修之前 | 现在 |
| --- | :---: | ---: |
| 刚登录 | 失败 | 通过 |
| 过期后很久才想起来重新打开 | 通过 | 失败 |

> 旧令牌不用重新签发，见 [说明](https://example.com/token)。
>
> 第二段。

### 三级标题

---

最后一段。
";

fn main() {
    let main = MainThreadMarker::new().expect("main runs on the main thread");
    let mut arguments = std::env::args().skip(1);
    let file = arguments
        .next()
        .unwrap_or_else(|| "/tmp/gugugaga-kit-prose.png".into());
    let light = arguments.next().is_some_and(|it| it == "light");
    let app = NSApplication::sharedApplication(main);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let theme = if light { Theme::light() } else { Theme::dark() };
    let (width, height) = (900.0, 860.0);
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
        let look = if light {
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
    let empty = footprint();

    // As many answers as a long conversation has.
    let blocks: Vec<Block> = (0..100).flat_map(|_| pieces(parse(SAMPLE))).collect();
    let blocks = Rc::new(blocks);
    let tree = Rc::new(RefCell::new(Tree::new(
        gugugaga_kit::platform::MainThread::from_marker(main),
        gugugaga_kit::platform::View::from_ns(Retained::into_super(host)),
    )));
    let show = {
        let (tree, blocks) = (Rc::clone(&tree), Rc::clone(&blocks));
        let theme = theme.clone();
        move |reveal: Option<(u64, usize)>| {
            let (rows, theme) = (Rc::clone(&blocks), theme.clone());
            let ground = theme.background;
            let list = List {
                margin: 20.0,
                reveal,
                ..List::new(
                    blocks.len(),
                    RowHeight::About(60.0),
                    |at| at.to_string(),
                    move |at| {
                        let prose = Prose {
                            theme: &theme,
                            size: 13.5,
                            follow: Rc::new(|link| println!("{link}")),
                            copy: Rc::new(|_| ()),
                            copy_hint: "复制",
                            more: &|count| format!("显示全部 {count} 行"),
                            picture: &|_| None,
                            diagram: None,
                            toggle_task: None,
                            offer: None,
                            menu: None,
                        };
                        let shown = prose.block(&rows[at], false, None).width(728.0);
                        row([shown]).justify(Align::Center).pad(0.0, 0.0, 12.0, 0.0)
                    },
                )
            };
            // Right below the title bar the system blurs what scrolls, which no picture shows.
            let head = row([]).height(40.0);
            let page = column([head, gugugaga_kit::element::list(list)]).background(ground);
            let mut tree = tree.borrow_mut();
            tree.show(page);
            tree.arrange(width, Some(height));
        }
    };
    show(None);
    let count = Rc::new(RefCell::new(0));
    let megabytes = |bytes: u64| bytes as f64 / 1_048_576.0;
    println!(
        "{} blocks, empty {:.1} MB",
        blocks.len(),
        megabytes(empty as u64)
    );
    let step = RcBlock::new(move |_: NonNull<NSTimer>| {
        let mut count = count.borrow_mut();
        *count += 1;
        println!("{} {:.1} MB", *count, footprint() as f64 / 1_048_576.0);
        if *count == 9 {
            // Taken last, because pictures take memory of their own.
            let ground = theme.background.color();
            let taken = picture::of(&window.contentView().expect("there is one"), &ground);
            let png = taken.and_then(|it| picture::png(&it)).expect("a picture");
            std::fs::write(&file, png).expect("it can be written");
            std::process::exit(0);
        }
        // Far down, further, and back to the beginning. While it draws, the system takes some more.
        if let Some(row) = [100, 300, 500, 100, 0].get(*count as usize - 1) {
            show(Some((*count, *row)));
        }
    });
    // SAFETY: the timer runs on the main thread, where the block was made.
    unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(1.0, true, &step) };
    app.run();
}
