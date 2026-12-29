//! Replying to a specific message in a chat: excerpt formatting, wire format, and parsing back.

/// Which earlier message the user is replying to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplyTarget {
    pub item_id: String,
    /// Display name of the author (e.g. "Claude") or empty when replying to own message.
    pub author: String,
    pub is_user: bool,
    pub excerpt: String,
}

impl ReplyTarget {
    pub fn first_line(&self) -> &str {
        self.excerpt
            .lines()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("")
    }
}

/// A reply quote parsed back out of a sent or queued user message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedReply {
    /// `None` when replying to the user's own earlier message; `Some(name)` for an agent.
    pub author: Option<String>,
    pub excerpt: String,
    pub body: String,
}

impl ParsedReply {
    pub fn first_line(&self) -> &str {
        self.excerpt
            .lines()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("")
    }
}

/// Builds a clean <= 500-char excerpt from a message, stripping any earlier reply block,
/// fence markers, and leading Markdown headings/quotes/list markers.
pub fn excerpt_of(raw: &str) -> String {
    let source = match parse_reply(raw) {
        Some(parsed) => parsed.body,
        None => raw.to_owned(),
    };
    let mut lines = Vec::new();
    let mut in_fence = false;
    for line in source.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        let cleaned = if in_fence {
            line
        } else {
            strip_prose_marker(line)
        };
        if lines.is_empty() && cleaned.trim().is_empty() {
            continue;
        }
        lines.push(cleaned);
    }
    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    let joined = lines.join("\n");
    let count = joined.chars().count();
    if count <= 500 {
        joined
    } else {
        let cut: String = joined.chars().take(500).collect();
        format!("{}…", cut.trim_end())
    }
}

fn strip_prose_marker(line: &str) -> &str {
    let lead = line.bytes().take_while(|b| *b == b' ').count().min(3);
    let rest = &line[lead..];
    // Heading `#{1,6} `
    let hashes = rest.bytes().take_while(|b| *b == b'#').count();
    if (1..=6).contains(&hashes) && rest[hashes..].starts_with(' ') {
        return rest[hashes..].trim_start_matches(' ');
    }
    // Blockquote `> ` or `>`
    if let Some(after) = rest.strip_prefix('>') {
        return after.strip_prefix(' ').unwrap_or(after);
    }
    // Bullet `- `, `* `, `+ `
    if let Some(first) = rest.as_bytes().first() {
        if matches!(first, b'-' | b'*' | b'+') && rest[1..].starts_with(' ') {
            return rest[1..].trim_start_matches(' ');
        }
    }
    line
}

/// Formats a reply target + user body into the canonical English blockquote format.
pub fn format_reply(target: &ReplyTarget, body: &str) -> String {
    let head = if target.is_user {
        "> Replying to my earlier message:".to_owned()
    } else {
        let name = if target.author.trim().is_empty() {
            "Agent"
        } else {
            target.author.trim()
        };
        format!("> Replying to the earlier message from {name}:")
    };
    let mut lines = vec![head];
    for l in target.excerpt.lines() {
        if l.is_empty() {
            lines.push(">".into());
        } else {
            lines.push(format!("> {l}"));
        }
    }
    let quote = lines.join("\n");
    if body.is_empty() {
        quote
    } else {
        format!("{quote}\n\n{body}")
    }
}

/// Parses a sent user message that begins with the canonical reply blockquote header.
pub fn parse_reply(text: &str) -> Option<ParsedReply> {
    let mut lines = text.split('\n');
    let first = lines.next()?.trim_end_matches('\r');
    let author = if first == "> Replying to my earlier message:" {
        None
    } else {
        let rest = first
            .strip_prefix("> Replying to the earlier message from ")
            .and_then(|s| s.strip_suffix(':'))?;
        if rest.is_empty() {
            return None;
        }
        Some(rest.to_owned())
    };
    let mut quote_lines = Vec::new();
    let mut rest_lines = Vec::new();
    let mut in_quote = true;
    for raw_line in lines {
        let line = raw_line.trim_end_matches('\r');
        if in_quote {
            if let Some(after) = line.strip_prefix('>') {
                quote_lines.push(after.strip_prefix(' ').unwrap_or(after));
                continue;
            }
            in_quote = false;
            if line.is_empty() {
                continue;
            }
        }
        rest_lines.push(raw_line);
    }
    Some(ParsedReply {
        author,
        excerpt: quote_lines.join("\n"),
        body: rest_lines.join("\n"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_and_parses_reply_round_trip() {
        let target = ReplyTarget {
            item_id: "m1".into(),
            author: "Claude".into(),
            is_user: false,
            excerpt: excerpt_of("## Heading\n> quoted\n- item\n```rs\nlet x = 1;\n```"),
        };
        assert_eq!(target.excerpt, "Heading\nquoted\nitem\nlet x = 1;");
        let sent = format_reply(&target, "Sounds good");
        let parsed = parse_reply(&sent).unwrap();
        assert_eq!(parsed.author.as_deref(), Some("Claude"));
        assert_eq!(parsed.excerpt, "Heading\nquoted\nitem\nlet x = 1;");
        assert_eq!(parsed.body, "Sounds good");

        let own = ReplyTarget {
            item_id: "u1".into(),
            author: String::new(),
            is_user: true,
            excerpt: excerpt_of(&sent),
        };
        assert_eq!(own.excerpt, "Sounds good");
        let sent_own = format_reply(&own, "Actually wait");
        let parsed_own = parse_reply(&sent_own).unwrap();
        assert_eq!(parsed_own.author, None);
        assert_eq!(parsed_own.excerpt, "Sounds good");
        assert_eq!(parsed_own.body, "Actually wait");
    }
}
