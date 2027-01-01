//! Markdown, taken apart into what a page is made of.

use pulldown_cmark::{Alignment, CodeBlockKind, Event, Options, Parser, Tag, TagEnd};

use crate::element::Align;

/// A line that ends within a paragraph.
const BREAK: &str = "\u{2028}";
/// Quotes in quotes and lists in lists are told apart this deep. Thousands of them, which anybody can write,
/// would take more room than there is to draw them.
const DEEPEST: usize = 12;

#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    /// What one reads from top to bottom, and selects in one go.
    Text(Vec<Line>),
    Code {
        language: String,
        text: String,
    },
    /// Display math (`$$...$$` or fenced `math`/`latex`/`tex`).
    Math(String),
    /// The first row names the columns.
    Table {
        aligns: Vec<Align>,
        rows: Vec<Vec<Vec<Bit>>>,
    },
    Quote(Vec<Block>),
    /// A picture by itself, and what it is said to show.
    Picture {
        address: String,
        about: String,
    },
    Rule,
}

/// A paragraph, a heading, or something in a list.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Line {
    pub bits: Vec<Bit>,
    /// From 1 for the largest; 0 for none.
    pub heading: u8,
    pub marker: Option<String>,
    /// 0-based index when this line starts a GFM task list item.
    pub task: Option<usize>,
    /// How many lists it is in.
    pub depth: usize,
    /// It follows the one before without a gap.
    pub close: bool,
}

/// Some words that look the same.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Bit {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    pub link: Option<String>,
}

#[derive(Default)]
struct Maker {
    /// What is there so far, and what the quotes it is in go on with.
    blocks: Vec<Block>,
    outside: Vec<Vec<Block>>,
    /// How many more quotes are open than are told apart.
    deeper: usize,
    line: Option<Line>,
    /// The numbers of the lists that are open, and none for those with bullets.
    lists: Vec<Option<u64>>,
    marker: Option<String>,
    task: Option<usize>,
    tasks: usize,
    /// The list has no gaps between what is in it.
    tight: bool,
    bold: usize,
    italic: usize,
    strike: usize,
    links: Vec<String>,
    /// The pictures in the line that is being written.
    pictures: Vec<(String, String)>,
    /// How much of that line was there before the picture that is being read.
    before: usize,
    code: Option<(String, String)>,
    table: Option<TableData>,
}

type TableData = (Vec<Align>, Vec<Vec<Vec<Bit>>>);

pub fn parse(text: &str) -> Vec<Block> {
    parse_blocks(text, false)
}

/// Chat can lay out an illustration between two runs of text. Code and table cells
/// keep their normal handling and formatters using `parse` keep their own line layout.
pub fn parse_chat(text: &str) -> Vec<Block> {
    parse_blocks(text, true)
}

fn parse_blocks(text: &str, illustrate: bool) -> Vec<Block> {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_MATH;
    let mut maker = Maker::default();
    let mut events = Parser::new_ext(text, options);
    while let Some(event) = events.next() {
        if illustrate && maker.table.is_none() {
            if let Event::Start(Tag::Image { dest_url, .. }) = event {
                let mut about = String::new();
                let mut depth = 1;
                for alt in events.by_ref() {
                    match alt {
                        Event::Text(t) | Event::Code(t) => about.push_str(&t),
                        Event::SoftBreak | Event::HardBreak => about.push(' '),
                        Event::Start(Tag::Image { .. }) => depth += 1,
                        Event::End(TagEnd::Image) => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                maker.end_line();
                maker.blocks.push(Block::Picture {
                    address: dest_url.into_string(),
                    about,
                });
                continue;
            }
        }
        maker.take(event);
    }
    maker.end_line();
    while !maker.outside.is_empty() {
        maker.end_quote();
    }
    maker.blocks
}

/// The words alone, for a line that says what something is about.
pub fn plain(text: &str) -> String {
    let mut all = Vec::new();
    collect(&parse(text), &mut all);
    all.join(" ")
}

impl Block {
    /// Its words alone.
    pub fn plain(&self) -> String {
        let mut all = Vec::new();
        collect(std::slice::from_ref(self), &mut all);
        all.join("\n")
    }
}

fn collect(blocks: &[Block], all: &mut Vec<String>) {
    let words = |bits: &[Bit]| bits.iter().map(|it| it.text.as_str()).collect::<String>();
    for block in blocks {
        match block {
            Block::Text(lines) => all.extend(lines.iter().map(|it| words(&it.bits))),
            Block::Code { text, .. } | Block::Math(text) => all.push(text.clone()),
            Block::Table { rows, .. } => all.extend(rows.iter().flatten().map(|it| words(it))),
            Block::Quote(inner) => collect(inner, all),
            Block::Picture { about, .. } => all.push(about.clone()),
            Block::Rule => {}
        }
    }
}

impl Maker {
    fn take(&mut self, event: Event) {
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(text) => match &mut self.code {
                Some((_, code)) => code.push_str(&text),
                None => self.say(&text, false),
            },
            Event::Code(text) => self.say(&text, true),
            Event::SoftBreak | Event::HardBreak => self.say(BREAK, false),
            Event::Html(text) | Event::InlineHtml(text) => {
                let is_break = text.trim_start().to_lowercase().starts_with("<br");
                self.say(if is_break { BREAK } else { text.trim_end() }, false);
            }
            Event::Rule => {
                self.end_line();
                self.blocks.push(Block::Rule);
            }
            Event::TaskListMarker(done) => {
                self.marker = None;
                let sign = if done { "☑" } else { "☐" };
                let idx = self.tasks;
                self.tasks += 1;
                let line = self.line();
                line.marker = Some(sign.into());
                line.task = Some(idx);
            }
            Event::FootnoteReference(name) => self.say(&format!("[{name}]"), false),
            Event::InlineMath(text) => self.say(&format_inline_math(&text), true),
            Event::DisplayMath(text) => {
                self.end_line();
                self.blocks.push(Block::Math(text.trim().to_owned()));
            }
        }
    }

    fn start(&mut self, tag: Tag) {
        match tag {
            Tag::Paragraph => {
                self.end_line();
                self.line();
            }
            Tag::Heading { level, .. } => {
                self.end_line();
                self.line().heading = level as u8;
            }
            Tag::BlockQuote(_) => {
                self.end_line();
                if self.outside.len() < DEEPEST {
                    self.outside.push(std::mem::take(&mut self.blocks));
                } else {
                    self.deeper += 1;
                }
            }
            Tag::CodeBlock(kind) => {
                self.end_line();
                let language = match kind {
                    CodeBlockKind::Fenced(about) => {
                        let word = about.split([' ', ',', '{']).next();
                        word.unwrap_or_default().to_owned()
                    }
                    CodeBlockKind::Indented => String::new(),
                };
                self.code = Some((language, String::new()));
            }
            Tag::List(first) => {
                self.end_line();
                // One within another follows without a gap.
                self.tight = !self.lists.is_empty();
                self.lists.push(first);
            }
            Tag::Item => {
                self.end_line();
                let deep = self.lists.len();
                self.marker = Some(match self.lists.last_mut() {
                    Some(Some(number)) => {
                        *number += 1;
                        format!("{}.", *number - 1)
                    }
                    _ if deep.is_multiple_of(2) => "◦".into(),
                    _ => "•".into(),
                });
            }
            Tag::Emphasis => self.italic += 1,
            Tag::Strong => self.bold += 1,
            Tag::Strikethrough => self.strike += 1,
            Tag::Link { dest_url, .. } => self.links.push(dest_url.into_string()),
            Tag::Image { dest_url, .. } => {
                self.links.push(dest_url.into_string());
                self.before = self.written().len();
            }
            Tag::Table(aligns) => {
                self.end_line();
                let align = |it: &Alignment| match it {
                    Alignment::Center => Align::Center,
                    Alignment::Right => Align::End,
                    Alignment::Left | Alignment::None => Align::Start,
                };
                self.table = Some((aligns.iter().map(align).collect(), Vec::new()));
            }
            Tag::TableHead | Tag::TableRow => {
                if let Some((_, rows)) = &mut self.table {
                    rows.push(Vec::new());
                }
            }
            Tag::TableCell => self.line = Some(Line::default()),
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph | TagEnd::Heading(_) => self.end_line(),
            TagEnd::BlockQuote(_) => {
                self.end_line();
                if self.deeper > 0 {
                    self.deeper -= 1;
                } else {
                    self.end_quote();
                }
            }
            TagEnd::CodeBlock => {
                if let Some((language, mut text)) = self.code.take() {
                    if text.ends_with('\n') {
                        text.pop();
                    }
                    if matches!(
                        language.to_ascii_lowercase().as_str(),
                        "math" | "latex" | "tex"
                    ) {
                        self.blocks.push(Block::Math(text.trim().to_owned()));
                    } else {
                        self.blocks.push(Block::Code { language, text });
                    }
                }
            }
            TagEnd::List(_) => {
                self.end_line();
                self.lists.pop();
            }
            TagEnd::Item => {
                if self.marker.is_some() {
                    self.line();
                }
                self.end_line();
            }
            TagEnd::Emphasis => self.italic = self.italic.saturating_sub(1),
            TagEnd::Strong => self.bold = self.bold.saturating_sub(1),
            TagEnd::Strikethrough => self.strike = self.strike.saturating_sub(1),
            TagEnd::Link => {
                self.links.pop();
            }
            TagEnd::Image => {
                let address = self.links.pop().unwrap_or_default();
                let about = self.written().split_off(self.before);
                if about.is_empty() {
                    // Something has to stand for it.
                    self.links.push(address.clone());
                    self.say(address.rsplit('/').next().unwrap_or_default(), false);
                    self.links.pop();
                }
                self.pictures.push((address, about));
            }
            TagEnd::TableCell => {
                let cell = self.line.take().unwrap_or_default();
                if let Some(row) = self.table.as_mut().and_then(|it| it.1.last_mut()) {
                    row.push(cell.bits);
                }
            }
            TagEnd::Table => {
                if let Some((aligns, rows)) = self.table.take() {
                    self.blocks.push(Block::Table { aligns, rows });
                }
            }
            _ => {}
        }
    }

    fn say(&mut self, text: &str, code: bool) {
        let bit = Bit {
            text: text.to_owned(),
            bold: self.bold > 0,
            italic: self.italic > 0,
            strike: self.strike > 0,
            code,
            link: self.links.last().cloned(),
        };
        let line = self.line();
        // The parser hands out words in pieces.
        match line.bits.last_mut() {
            Some(last) if last.like(&bit) => last.text.push_str(&bit.text),
            _ => line.bits.push(bit),
        }
    }

    /// The line that is being written, or a new one.
    fn line(&mut self) -> &mut Line {
        let (marker, task, depth) = (
            &mut self.marker,
            &mut self.task,
            self.lists.len().min(DEEPEST),
        );
        let tight = self.tight;
        self.line.get_or_insert_with(|| Line {
            marker: marker.take(),
            task: task.take(),
            depth,
            close: depth > 0 && tight,
            ..Line::default()
        })
    }

    /// The words of the line so far.
    fn written(&self) -> String {
        let bits = self.line.iter().flat_map(|it| &it.bits);
        bits.map(|it| it.text.as_str()).collect()
    }

    fn end_line(&mut self) {
        let written = self.written();
        let pictures = std::mem::take(&mut self.pictures);
        let Some(line) = self.line.take() else { return };
        if line.bits.iter().all(|b| b.text.trim().is_empty())
            && line.marker.is_none()
            && line.heading == 0
            && pictures.is_empty()
        {
            return;
        }
        let is_plain = line.heading == 0 && line.depth == 0;
        if is_plain && !pictures.is_empty() {
            let mut others = written;
            for (address, about) in &pictures {
                let name = address.rsplit('/').next().unwrap_or_default();
                let shown = if about.is_empty() { name } else { about };
                others = others.replacen(shown, "", 1);
            }
            if others.trim().is_empty() {
                let one = |(address, about)| Block::Picture { address, about };
                return self.blocks.extend(pictures.into_iter().map(one));
            }
        }
        self.tight = line.depth > 0;
        match self.blocks.last_mut() {
            Some(Block::Text(lines)) => lines.push(line),
            _ => self.blocks.push(Block::Text(vec![line])),
        }
    }

    fn end_quote(&mut self) {
        if let Some(outside) = self.outside.pop() {
            let inner = std::mem::replace(&mut self.blocks, outside);
            self.blocks.push(Block::Quote(inner));
        }
    }
}

impl Bit {
    fn like(&self, other: &Self) -> bool {
        (self.bold, self.italic, self.strike, self.code)
            == (other.bold, other.italic, other.strike, other.code)
            && self.link == other.link
    }
}

/// Converts common inline TeX commands into readable Unicode for inline monospace math spans.
pub fn format_inline_math(tex: &str) -> String {
    let mut s = tex.trim().to_owned();
    for (from, to) in [
        ("\\alpha", "α"),
        ("\\beta", "β"),
        ("\\gamma", "γ"),
        ("\\delta", "δ"),
        ("\\lambda", "λ"),
        ("\\sigma", "σ"),
        ("\\theta", "θ"),
        ("\\pi", "π"),
        ("\\sum", "∑"),
        ("\\prod", "∏"),
        ("\\int", "∫"),
        ("\\infty", "∞"),
        ("\\le", "≤"),
        ("\\ge", "≥"),
        ("\\neq", "≠"),
        ("\\approx", "≈"),
        ("\\times", "×"),
        ("\\cdot", "·"),
        ("\\pm", "±"),
        ("\\to", "→"),
        ("\\rightarrow", "→"),
        ("\\leftarrow", "←"),
        ("\\in", "∈"),
        ("\\notin", "∉"),
        ("^2", "²"),
        ("^3", "³"),
    ] {
        s = s.replace(from, to);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Blocks in one line each, short enough to compare.
    fn told(text: &str) -> Vec<String> {
        fn bits(all: &[Bit]) -> String {
            let one = |it: &Bit| {
                let mut text = it.text.replace(BREAK, "/");
                for (on, mark) in [
                    (it.code, "`"),
                    (it.bold, "*"),
                    (it.italic, "_"),
                    (it.strike, "~"),
                ] {
                    if on {
                        text = format!("{mark}{text}{mark}");
                    }
                }
                match &it.link {
                    Some(link) => format!("[{text}]({link})"),
                    None => text,
                }
            };
            all.iter().map(one).collect()
        }
        fn one(block: &Block) -> String {
            match block {
                Block::Text(lines) => {
                    let line = |it: &Line| {
                        let marker = it
                            .marker
                            .as_ref()
                            .map_or(String::new(), |it| format!("{it} "));
                        let head = "#".repeat(it.heading as usize);
                        format!("{}{head}{marker}{}", ">".repeat(it.depth), bits(&it.bits))
                    };
                    lines.iter().map(line).collect::<Vec<_>>().join("|")
                }
                Block::Code { language, text } => format!("<{language}>{text}"),
                Block::Math(tex) => format!("<math>{tex}"),
                Block::Table { rows, .. } => {
                    let row = |it: &Vec<Vec<Bit>>| {
                        it.iter().map(|it| bits(it)).collect::<Vec<_>>().join(",")
                    };
                    rows.iter().map(row).collect::<Vec<_>>().join(";")
                }
                Block::Quote(inner) => {
                    format!("«{}»", inner.iter().map(one).collect::<Vec<_>>().join("§"))
                }
                Block::Picture { address, about } => format!("!{about}({address})"),
                Block::Rule => "---".into(),
            }
        }
        parse(text).iter().map(one).collect()
    }

    #[test]
    fn takes_text_apart() {
        assert_eq!(
            told("# A\n\nb **c** `d`\ne [f](x) ~~g~~ *h*\n\n---\ni"),
            ["#A|b *c* `d`/e [f](x) ~g~ _h_", "---", "i"]
        );
        assert_eq!(told("```rust x\nfn a() {}\n\n```"), ["<rust>fn a() {}\n"]);
        assert_eq!(told("a | b\n--|:-:\n1 | `2`\n"), ["a,b;1,`2`"]);
        assert_eq!(told("> a\n> > b\n\nc"), ["«a§«b»»", "c"]);
    }

    #[test]
    fn shows_pictures_that_stand_alone() {
        assert_eq!(told("a\n\n![b](c.png)\n\nd"), ["a", "!b(c.png)", "d"]);
        assert_eq!(
            told("![](x/c.png) ![b](d.png)"),
            ["!(x/c.png)", "!b(d.png)"]
        );
        // Among words it is one of them.
        assert_eq!(told("a ![b](c.png)"), ["a [b](c.png)"]);
        assert_eq!(told("[![b](c.png)](x)"), ["!b(c.png)"]);
    }

    #[test]
    fn chat_keeps_inline_illustrations_and_both_runs_of_text() {
        let blocks = parse_chat("对照 **原图** ![a](old.png) ![新图](<new 1.png>) 处理完毕");
        assert_eq!(blocks.len(), 4);
        assert!(blocks[0].plain().contains("原图"));
        assert!(matches!(&blocks[1], Block::Picture {address,..} if address=="old.png"));
        assert!(
            matches!(&blocks[2], Block::Picture {address,about} if address=="new 1.png" && about=="新图")
        );
        assert!(blocks[3].plain().contains("处理完毕"));
        assert!(matches!(
            &parse_chat("示例 `![xx](a.jpg)`")[..],
            [Block::Text(_)]
        ));
        assert!(matches!(
            &parse_chat("![a](x.png)\n\n接下来")[..],
            [Block::Picture { .. }, Block::Text(_)]
        ));
        assert!(matches!(&parse_chat("![a](x")[..], [Block::Text(_)]));
    }

    #[test]
    fn keeps_lists_in_order() {
        assert_eq!(
            told("- a\n- b:\n  1. c\n  2. d\n- [x] e\n- [ ] f\n-\n\ng"),
            [">• a|>• b:|>>1. c|>>2. d|>☑ e|>☐ f|>• |g"]
        );
        assert_eq!(told("3. a\n4. b"), [">3. a|>4. b"]);
        // Code within a list stands by itself, and the list goes on after it.
        assert_eq!(
            told("1. a\n   ```\n   x\n   ```\n2. b"),
            [">1. a", "<>x", ">2. b"]
        );
        assert_eq!(told("- a\n\n  b\n- c"), [">• a|>b|>• c"]);
    }

    #[test]
    fn tells_no_more_quotes_and_lists_apart_than_can_be_drawn() {
        let text = format!("{} a\n\nb", ">".repeat(20_000));
        let (mut blocks, mut deep) = (parse(&text), 0);
        assert_eq!(blocks.len(), 2);
        while let Some(Block::Quote(inner)) = blocks.first().cloned() {
            (blocks, deep) = (inner, deep + 1);
        }
        assert_eq!((deep, blocks[0].plain().as_str()), (DEEPEST, "a"));
        let lists: String = (0..60)
            .map(|it| format!("{}- x\n", "  ".repeat(it)))
            .collect();
        let deepest = |block: &Block| match block {
            Block::Text(lines) => lines.iter().map(|it| it.depth).max(),
            _ => None,
        };
        assert_eq!(
            parse(&lists).iter().filter_map(deepest).max(),
            Some(DEEPEST)
        );
    }

    #[test]
    fn reads_what_is_still_being_written() {
        assert_eq!(told("a\n```js\nlet x"), ["a", "<js>let x"]);
        assert_eq!(told("a **b"), ["a **b"]);
        assert_eq!(told("> a"), ["«a»"]);
        assert!(told("").is_empty());
        assert_eq!(plain("## A `b`\n\n- c"), "A b c");
    }

    #[test]
    fn parses_display_and_inline_math_and_mermaid() {
        assert_eq!(told("$$E = mc^2$$"), ["<math>E = mc^2"]);
        assert_eq!(told("```math\na + b\n```"), ["<math>a + b"]);
        assert_eq!(told("```mermaid\ngraph LR\n```"), ["<mermaid>graph LR"]);
        assert_eq!(told("$x \\to \\infty$"), ["`x → ∞`"]);
        let tasks = parse("- [ ] one\n- [x] two\n");
        let Block::Text(lines) = &tasks[0] else {
            panic!("expected text block");
        };
        assert_eq!((lines[0].task, lines[1].task), (Some(0), Some(1)));
    }
}
