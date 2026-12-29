//! Words from elsewhere that go along with a message: from an answer, a file, a comparison or a
//! terminal. They wait above what is written, and are sent as quotes ahead of it.

use gugugaga_kit::element::*;
use gugugaga_kit::native::Native;
use serde_json::{json, Value};

use super::{composer::Writing, Chat};
use crate::desk::handing::Receiver;
use crate::desk::parts::*;
use crate::desk::Desk;

/// How much of a quote is shown before it is sent.
const SHOWN: usize = 160;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Quote {
    pub text: String,
    /// The file it is from, perhaps with its lines, such as `src/a.rs:3-9`.
    pub source: String,
    /// The language of code. Anything else has none.
    pub language: Option<String>,
}

/// A place in a file, as agents and people write it.
pub fn place(path: &str, first: usize, last: usize) -> String {
    if first == last {
        format!("{path}:{first}")
    } else {
        format!("{path}:{first}-{last}")
    }
}

impl Quote {
    pub fn read(value: &Value) -> Option<Self> {
        let text = |name: &str| value[name].as_str().map(ToOwned::to_owned);
        Some(Self {
            text: text("text").filter(|it| !it.trim().is_empty())?,
            source: text("source").unwrap_or_default(),
            language: text("language"),
        })
    }

    pub fn keep(&self) -> Value {
        json!({ "text": self.text, "source": self.source, "language": self.language })
    }

    /// The text alone, with code between fences.
    pub fn fenced(&self) -> String {
        let text = self.text.trim_matches(['\n', '\r']).trim_end();
        let Some(language) = &self.language else {
            return text.to_owned();
        };
        // A fence has to be longer than any that is in there.
        let ticks = self.text.split(|it| it != '`').map(str::len).max();
        let fence = "`".repeat(ticks.unwrap_or(0).max(2) + 1);
        format!("{fence}{language}\n{text}\n{fence}")
    }

    /// The quote in Markdown.
    pub fn write(&self) -> String {
        let source = Some(self.source.clone()).filter(|it| !it.is_empty());
        let text = self.fenced();
        let lines = source
            .into_iter()
            .chain(text.lines().map(ToOwned::to_owned));
        let quoted = lines.map(|it| match it.as_str() {
            "" => ">".to_owned(),
            line => format!("> {line}"),
        });
        quoted.collect::<Vec<_>>().join("\n")
    }

    /// What it is known by: where it is from, or how it begins.
    fn title(&self) -> String {
        if self.source.is_empty() {
            let line = self.text.trim().lines().next().unwrap_or_default();
            line.chars().take(SHOWN).collect()
        } else {
            self.source.clone()
        }
    }
}

/// A message with its quotes ahead of it.
pub fn with_quotes(quotes: &[Quote], text: &str) -> String {
    let mut parts: Vec<String> = quotes.iter().map(Quote::write).collect();
    if !text.is_empty() {
        parts.push(text.to_owned());
    }
    parts.join("\n\n")
}

impl Writing {
    pub fn quote(&mut self, quote: Quote) {
        if !self.quotes.contains(&quote) {
            self.quotes.push(quote);
        }
        self.focused = true;
    }
}

impl Desk {
    /// What selected text offers wherever one can only read.
    pub(in crate::desk) fn quoting(&self, of: impl Fn(Selected) -> Quote + 'static) -> Offer {
        quoting(self.chinese, self.keymap.of(QUOTE), of)
    }

    /// Gives words to the agent the user works with, and leaves it to them to say what about it.
    pub(in crate::desk) fn quote_to_agent(&mut self, quote: Quote) {
        let Some((group, tab, receiver)) = self.receiver() else {
            return self.quote_to_new_chat(quote);
        };
        self.side.has_keys = false;
        self.show_tab(&group, &tab);
        match receiver {
            Receiver::Chat(chat) => {
                if let Some(chat) = self.chats.get_mut(&chat) {
                    chat.watched = None;
                }
                self.write_in(&chat, |it| it.quote(quote));
            }
            Receiver::Pane(leaf) => {
                if let Some(terminal) = self.terminals.get(&leaf) {
                    terminal.paste(&format!("{}\n\n", quote.write()));
                    terminal.focus();
                }
            }
        }
    }

    fn quote_to_new_chat(&mut self, quote: Quote) {
        let agents = self.default_agent().into_iter();
        let mut agents = agents.chain(self.installed.iter().cloned());
        let Some(agent) = agents.find(|it| self.chatting.contains(it)) else {
            let said = self.say(
                "先打开一个 Agent，再引用给它",
                "Open an agent first, then quote to it",
            );
            return self.complain(said);
        };
        if let Some(chat) = self.new_chat(&agent, "", None) {
            self.write_in(&chat, |it| it.quote(quote));
        }
    }

    /// Quotes what is selected where the keyboard is.
    pub(in crate::desk) fn quote_selection(&mut self) {
        if let Some(quote) = self.quote_of_editor().or_else(|| self.quote_of_terminal()) {
            return self.quote_to_agent(quote);
        }
        if !gugugaga_kit::chrome::offer_selected(&self.window) {
            let said = self.say("先选中一段文字", "Select some text first");
            self.tell(said.into(), None);
        }
    }

    pub(super) fn quote_chips(&self, chat: &Chat) -> Option<Element> {
        let theme = &self.theme;
        let quotes = &chat.writing.quotes;
        if quotes.is_empty() {
            return None;
        }
        let one = |(at, quote): (usize, &Quote)| {
            let own = chat.id.clone();
            let remove = on(move |desk: &mut Self| {
                desk.write_in(&own, |it| {
                    if at < it.quotes.len() {
                        it.quotes.remove(at);
                    }
                });
            });
            let sign = if quote.language.is_some() {
                "chevron.left.forwardslash.chevron.right"
            } else {
                "text.quote"
            };
            let hint: String = quote.text.chars().take(600).collect();
            row([
                icon(sign, 11.0, theme.muted_foreground),
                words(quote.title(), 12.0, theme.foreground).shrink(),
                row([icon("xmark", 8.0, theme.muted_foreground)])
                    .name("remove quote")
                    .justify(Align::Center)
                    .size(16.0, 16.0)
                    .radius(4.0)
                    .hover(theme.accent)
                    .on_click(remove),
            ])
            .key(format!("quote {at}"))
            .name("quote")
            .hint(hint)
            .gap(6.0)
            .height(26.0)
            .max_width(340.0)
            .shrink()
            .pad(0.0, 5.0, 0.0, 8.0)
            .radius(7.0)
            .background(theme.secondary)
        };
        let chips = quotes.iter().enumerate().map(one);
        Some(row(chips).gap(6.0).wrap().pad(0.0, 0.0, 8.0, 0.0))
    }
}

/// The command that quotes.
pub const QUOTE: &str = "chat.quoteSelection";

/// The same for whoever draws without the desk at hand.
pub fn quoting(chinese: bool, shortcut: String, of: impl Fn(Selected) -> Quote + 'static) -> Offer {
    let title = if chinese {
        "引用到聊天"
    } else {
        "Quote in Chat"
    };
    let of = std::rc::Rc::new(of);
    Offer {
        title: title.into(),
        symbol: "text.quote".into(),
        shortcut,
        act: hears(move |desk: &mut Desk, selected| desk.quote_to_agent(of(selected))),
    }
}

/// Words by themselves.
pub fn plainly(selected: Selected) -> Quote {
    Quote {
        text: selected.text,
        ..Quote::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_quotes_in_markdown() {
        let words = Quote {
            text: "one\n\ntwo\n".into(),
            ..Quote::default()
        };
        assert_eq!(words.write(), "> one\n>\n> two");
        let code = Quote {
            text: "let a = 1;\n".into(),
            source: place("src/a.rs", 3, 3),
            language: Some("rust".into()),
        };
        assert_eq!(code.write(), "> src/a.rs:3\n> ```rust\n> let a = 1;\n> ```");
        let fenced = Quote {
            text: "````\nx\n````".into(),
            language: Some(String::new()),
            ..Quote::default()
        };
        assert!(fenced.write().starts_with("> `````\n"));
        assert_eq!(
            with_quotes(&[words.clone(), code], "why?"),
            "> one\n>\n> two\n\n> src/a.rs:3\n> ```rust\n> let a = 1;\n> ```\n\nwhy?"
        );
        assert_eq!(with_quotes(&[], "why?"), "why?");
        assert_eq!(Quote::read(&words.keep()), Some(words));
        assert_eq!(Quote::read(&json!({ "text": " " })), None);
    }
}
