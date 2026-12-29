//! Finds web addresses, file paths (with optional line:column), terminal IDs, and GitHub `#123`
//! references in terminal rows and chat prose.

use std::collections::HashSet;

const KNOWN_BARE_FILES: &[&str] = &[
    "Makefile",
    "makefile",
    "GNUmakefile",
    "Dockerfile",
    "Containerfile",
    "justfile",
    "Justfile",
    "Rakefile",
    "Gemfile",
    "Procfile",
    "LICENSE",
    "README",
    "CHANGELOG",
    "AUTHORS",
    "NOTICE",
    "CONTRIBUTING",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkKind {
    Web(String),
    File {
        path: String,
        line: Option<usize>,
        column: Option<usize>,
        /// True when there is no `/` or `\` separator (requires stricter verification).
        bare: bool,
        /// True when stripped from a git diff prefix (`a/` or `b/`).
        diff: bool,
    },
    Terminal(String),
    GithubRef {
        owner: Option<String>,
        repo: Option<String>,
        number: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoundLink {
    /// Byte offsets in the scanned UTF-8 text.
    pub start: usize,
    pub end: usize,
    pub kind: LinkKind,
}

fn is_url_stop(ch: char) -> bool {
    ch.is_whitespace()
        || ch.is_control()
        || matches!(
            ch,
            '"' | '\''
                | '*'
                | '{'
                | '}'
                | '|'
                | '\\'
                | '^'
                | '<'
                | '>'
                | '`'
                | '、'
                | '。'
                | '，'
                | '．'
                | '！'
                | '？'
                | '：'
                | '；'
                | '｡'
                | '､'
                | '…'
                | '‥'
                | '—'
                | '（'
                | '）'
                | '【'
                | '】'
                | '「'
                | '」'
                | '『'
                | '』'
                | '《'
                | '》'
                | '“'
                | '”'
                | '‘'
                | '’'
        )
}

fn is_cjk(ch: char) -> bool {
    matches!(
        ch,
        '\u{3000}'..='\u{303F}'
            | '\u{3040}'..='\u{30FF}'
            | '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{AC00}'..='\u{D7AF}'
            | '\u{F900}'..='\u{FAFF}'
            | '\u{FF00}'..='\u{FFEF}'
    )
}

fn is_path_body_char(ch: char) -> bool {
    ch.is_alphanumeric()
        || matches!(
            ch,
            '.' | '_'
                | '~'
                | '-'
                | '/'
                | '%'
                | '+'
                | '@'
                | '\\'
                | '('
                | ')'
                | '['
                | ']'
                | ':'
                | '#'
                | '!'
                | '\u{30FB}'
                | '\u{FF65}'
                | '\u{301C}'
                | '\u{FF5E}'
        )
}

fn is_word_token_stop(ch: char) -> bool {
    ch.is_whitespace()
        || ch.is_control()
        || matches!(
            ch,
            '(' | ')' | '[' | ']' | '{' | '}' | '\'' | '"' | ',' | ';' | '<' | '>' | '|' | '`'
        )
}

fn prev_char(text: &str, byte_idx: usize) -> Option<char> {
    text[..byte_idx].chars().next_back()
}

fn next_char(text: &str, byte_idx: usize) -> Option<char> {
    text[byte_idx..].chars().next()
}

/// Scans HTTP(S), `www.` (when `allow_www`), `mailto:`, and `file://` URLs.
pub fn scan_urls(text: &str, allow_www: bool) -> Vec<FoundLink> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let rest = &text[i..];
        let lower_prefix = |p: &str| {
            rest.len() >= p.len()
                && rest.is_char_boundary(p.len())
                && rest[..p.len()].eq_ignore_ascii_case(p)
        };
        let kind_len = if lower_prefix("https://") {
            Some(("web", 8))
        } else if lower_prefix("http://") {
            Some(("web", 7))
        } else if lower_prefix("file://") {
            Some(("file", 7))
        } else if lower_prefix("mailto:") {
            Some(("mailto", 7))
        } else if allow_www && lower_prefix("www.") {
            Some(("www", 4))
        } else {
            None
        };
        let Some((scheme, prefix_len)) = kind_len else {
            i += rest.chars().next().map_or(1, char::len_utf8);
            continue;
        };
        if let Some(prev) = prev_char(text, i) {
            if prev.is_ascii_alphanumeric() || prev == '_' {
                i += prefix_len;
                continue;
            }
        }
        let mut end = i + prefix_len;
        let mut open_parens = 0usize;
        let mut after_path_sep = false;
        while end < bytes.len() && end - i < 2048 {
            let ch = text[end..].chars().next().unwrap();
            if is_url_stop(ch) {
                break;
            }
            if ch == ']' && text[end + 1..].starts_with('(') {
                break;
            }
            if ch == '/' || ch == '?' || ch == '#' {
                after_path_sep = true;
            }
            if ch == '(' {
                if !after_path_sep {
                    break;
                }
                open_parens += 1;
            } else if ch == ')' {
                if open_parens == 0 {
                    break;
                }
                open_parens -= 1;
            }
            end += ch.len_utf8();
        }
        // Trim trailing sentence punctuation and unmatched brackets.
        let mut slice = &text[i..end];
        loop {
            let trimmed = slice.trim_end_matches(|c: char| {
                matches!(
                    c,
                    '"' | '\''
                        | ':'
                        | ';'
                        | ','
                        | '.'
                        | '!'
                        | '?'
                        | '{'
                        | '}'
                        | '|'
                        | '\\'
                        | '^'
                        | '~'
                        | '['
                        | ']'
                        | '<'
                        | '>'
                        | '`'
                )
            });
            let trimmed = if trimmed.ends_with(')')
                && trimmed.matches(')').count() > trimmed.matches('(').count()
            {
                &trimmed[..trimmed.len() - 1]
            } else {
                trimmed
            };
            if trimmed.len() == slice.len() {
                break;
            }
            slice = trimmed;
        }
        let final_end = i + slice.len();
        if slice.len() > prefix_len {
            if scheme == "file" {
                let raw = &slice[prefix_len..];
                let raw = raw
                    .strip_prefix("localhost/")
                    .map(|r| format!("/{r}"))
                    .unwrap_or_else(|| raw.to_owned());
                if raw.starts_with('/') {
                    let (p, line, col) = split_location(&crate::host::percent_decode(&raw));
                    if !p.is_empty() && p != "/" {
                        out.push(FoundLink {
                            start: i,
                            end: final_end,
                            kind: LinkKind::File {
                                path: p,
                                line,
                                column: col,
                                bare: false,
                                diff: false,
                            },
                        });
                    }
                }
            } else if scheme == "mailto" {
                if slice.contains('@') && slice.contains('.') {
                    out.push(FoundLink {
                        start: i,
                        end: final_end,
                        kind: LinkKind::Web(slice.to_owned()),
                    });
                }
            } else {
                let url = if scheme == "www" {
                    format!("https://{slice}")
                } else {
                    slice.to_owned()
                };
                if looks_like_valid_url(&url) {
                    out.push(FoundLink {
                        start: i,
                        end: final_end,
                        kind: LinkKind::Web(url),
                    });
                }
            }
        }
        i = final_end.max(i + 1);
    }
    out
}

fn looks_like_valid_url(url: &str) -> bool {
    let Some((_, rest)) = url.split_once("://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = host.rsplit_once('@').map_or(host, |(_, h)| h);
    let host = if host.starts_with('[') {
        host.split(']').next().unwrap_or("")
    } else {
        host.split(':').next().unwrap_or("")
    };
    !host.is_empty()
        && (host.contains('.') || host.eq_ignore_ascii_case("localhost") || host.starts_with('['))
}

/// Parses `:line:col`, `:line`, `#L12`, `#L12C5`, `#L10-L20` off the end of a path.
pub fn split_location(raw: &str) -> (String, Option<usize>, Option<usize>) {
    let mut path = raw;
    let mut line: Option<usize> = None;
    let mut column: Option<usize> = None;

    // Strip #L12C5 or #L12-L20 or #line-12
    if let Some((before, frag)) = path.rsplit_once('#') {
        if let Some((l, c)) = parse_hash_loc(frag) {
            path = before;
            line = Some(l);
            column = c;
        }
    }

    // Strip :line or :line:col (only if no #L location found yet)
    if line.is_none() {
        // Also handle trailing `:` (e.g., grep `file.rs:12:`)
        let candidate = path.strip_suffix(':').unwrap_or(path);
        if let Some((before, last)) = candidate.rsplit_once(':') {
            if let Ok(n1) = last.parse::<usize>() {
                if let Some((before2, mid)) = before.rsplit_once(':') {
                    if let Ok(n0) = mid.parse::<usize>() {
                        if n0 > 0 {
                            path = before2;
                            line = Some(n0);
                            column = (n1 > 0).then_some(n1);
                        }
                    } else if n1 > 0 {
                        path = before;
                        line = Some(n1);
                    }
                } else if n1 > 0 {
                    path = before;
                    line = Some(n1);
                }
            }
        }
    }

    // Strip trailing rspec `[1:3]` suffix when path has a file extension before `[`
    if let Some(bracket) = path.rfind('[') {
        if path.ends_with(']')
            && path[bracket + 1..path.len() - 1]
                .chars()
                .all(|c| c.is_ascii_digit() || c == ':')
        {
            path = &path[..bracket];
        }
    }

    // Strip query string if file:// had one
    if let Some((before, _)) = path.split_once('?') {
        if !before.is_empty() {
            path = before;
        }
    }

    (path.to_owned(), line, column)
}

fn parse_hash_loc(frag: &str) -> Option<(usize, Option<usize>)> {
    let rest = frag
        .strip_prefix('L')
        .or_else(|| frag.strip_prefix('l'))
        .or_else(|| frag.strip_prefix("line-"))
        .or_else(|| frag.strip_prefix("line"))?;
    let digits_end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    if digits_end == 0 {
        return None;
    }
    let line = rest[..digits_end]
        .parse::<usize>()
        .ok()
        .filter(|n| *n > 0)?;
    let tail = &rest[digits_end..];
    let col = if let Some(after_c) = tail.strip_prefix('C').or_else(|| tail.strip_prefix('c')) {
        let c_end = after_c
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(after_c.len());
        after_c[..c_end].parse::<usize>().ok().filter(|n| *n > 0)
    } else {
        None
    };
    Some((line, col))
}

/// Looks right after a path for `(12, 7)`, `(12)`, `, line 12, col 5`, `line 12`, ` (12:7)`.
fn trailing_location(after: &str) -> (Option<usize>, Option<usize>, usize) {
    let parse_uint = |s: &str| -> Option<(usize, usize)> {
        let end = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
        if end == 0 {
            return None;
        }
        let n = s[..end].parse::<usize>().ok().filter(|v| *v > 0)?;
        Some((n, end))
    };

    // `(12, 7)` or `(12)` or `:(12, 7)`
    let trimmed_colon = after.strip_prefix(':');
    let paren_src = trimmed_colon.unwrap_or(after);
    if let Some(inner) = paren_src.strip_prefix('(') {
        if let Some((l, l_len)) = parse_uint(inner) {
            let rest = &inner[l_len..];
            if let Some(after_close) = rest.strip_prefix(')') {
                if after_close.starts_with(':')
                    || after_close.starts_with(' ')
                    || after_close.is_empty()
                {
                    let consumed = (after.len() - paren_src.len()) + 1 + l_len + 1;
                    return (Some(l), None, consumed);
                }
            }
            if let Some(after_sep) = rest
                .strip_prefix(", ")
                .or_else(|| rest.strip_prefix(','))
                .or_else(|| rest.strip_prefix(':'))
            {
                let zero_based = rest.starts_with(':');
                if let Some((c, c_len)) = parse_uint(after_sep) {
                    let after_c = &after_sep[c_len..];
                    if after_c.starts_with(')') {
                        let col = if zero_based { c + 1 } else { c };
                        let consumed = after.len() - after_c.len() + 1;
                        return (Some(l), Some(col), consumed);
                    }
                }
            }
        }
    }

    // ` line 12`, `, line 12`, `: line 12`, ` on line 12`, ` @ line 12`
    for prefix in [
        ", line ",
        ": line ",
        " on line ",
        " @ line ",
        " line ",
        " Line: ",
    ] {
        if let Some(rest) = after.strip_prefix(prefix) {
            if let Some((l, l_len)) = parse_uint(rest) {
                let mut col = None;
                let mut consumed = prefix.len() + l_len;
                let tail = &rest[l_len..];
                for cp in [", col ", ", column ", " col ", " column ", " Column: "] {
                    if let Some(cr) = tail.strip_prefix(cp) {
                        if let Some((c, c_len)) = parse_uint(cr) {
                            col = Some(c);
                            consumed += cp.len() + c_len;
                            break;
                        }
                    }
                }
                return (Some(l), col, consumed);
            }
        }
    }

    (None, None, 0)
}

fn has_extension(path: &str) -> bool {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let Some((_, ext)) = name.rsplit_once('.') else {
        return false;
    };
    !ext.is_empty()
        && ext.len() <= 16
        && ext.chars().next().is_some_and(|c| c.is_alphanumeric())
        && ext
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '+' | '-'))
}

fn is_bare_filename(name: &str) -> bool {
    if name.len() < 2 || name.len() > 100 || name.contains('/') || name.contains('\\') {
        return false;
    }
    if name.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return false;
    }
    if KNOWN_BARE_FILES.contains(&name) {
        return true;
    }
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return false;
    };
    if stem.is_empty() || stem == "." || ext.is_empty() || ext.len() > 14 {
        return false;
    }
    // Require extension to start with a letter to avoid version numbers like `1.2.3` or `v1.0`.
    ext.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
        && ext
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '+' | '-'))
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '+' | '$' | '-'))
}

fn is_rooted(path: &str) -> bool {
    path.starts_with('/')
        || path.starts_with("~/")
        || path.starts_with("./")
        || path.starts_with("../")
}

/// Strips glued CJK prefix and non-ASCII trailing suffix (e.g. `修改了src/a.rs` or `src/a.ts를`).
fn strip_cjk_glue(slice: &str, base_start: usize) -> (&str, usize) {
    let mut s = slice;
    let mut start = base_start;
    if let Some(first_non_cjk) = s.char_indices().find(|&(_, ch)| !is_cjk(ch)) {
        if first_non_cjk.0 > 0 {
            let ch = first_non_cjk.1;
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '$' | '/' | '~') {
                start += first_non_cjk.0;
                s = &s[first_non_cjk.0..];
            }
        }
    }
    // Trim trailing non-ASCII letters glued right after an ASCII extension (`src/a.ts를`).
    if let Some(last_ascii) = s.rfind(|c: char| c.is_ascii() && !c.is_whitespace()) {
        let after = last_ascii + 1;
        if after < s.len()
            && s[after..]
                .chars()
                .all(|c| !c.is_ascii() && c.is_alphabetic())
        {
            let candidate = &s[..after];
            if has_extension(candidate) {
                s = candidate;
            }
        }
    }
    (s, start)
}

fn trim_enclosing(mut s: &str, mut start: usize) -> (&str, usize) {
    while let Some(first) = s.chars().next() {
        if matches!(
            first,
            '(' | '[' | '{' | '"' | '\'' | '\u{FE0E}' | '\u{FE0F}'
        ) {
            let len = first.len_utf8();
            s = &s[len..];
            start += len;
        } else {
            break;
        }
    }
    loop {
        let before = s.len();
        s = s.trim_end_matches(|c: char| {
            matches!(
                c,
                ')' | ']'
                    | '}'
                    | '"'
                    | '\''
                    | ','
                    | ';'
                    | '.'
                    | ':'
                    | '。'
                    | '！'
                    | '？'
                    | '，'
                    | '、'
                    | '；'
                    | '：'
            )
        });
        if s.ends_with(')') && s.matches(')').count() > s.matches('(').count() {
            s = &s[..s.len() - 1];
        }
        if s.len() == before {
            break;
        }
    }
    (s, start)
}

fn inside_any(ranges: &[(usize, usize)], start: usize, end: usize) -> bool {
    ranges.iter().any(|&(a, b)| start < b && end > a)
}

/// Scans a terminal line (or soft/hard wrapped logical line) for all candidate links:
/// URLs, terminal IDs, quoted paths, multi-word paths with spaces, slash paths, diff paths, bare filenames.
pub fn scan_terminal_line(text: &str) -> Vec<FoundLink> {
    let mut out = scan_urls(text, false);
    let url_ranges: Vec<(usize, usize)> = out.iter().map(|it| (it.start, it.end)).collect();

    // Terminal links: term_[A-Za-z0-9_-]{1,128}
    let mut pos = 0;
    while let Some(rel) = text[pos..].find("term_") {
        let start = pos + rel;
        let ok_prev = prev_char(text, start).is_none_or(|c| !c.is_alphanumeric() && c != '_');
        let rest = &text[start + 5..];
        let len = rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
            .unwrap_or(rest.len());
        let end = start + 5 + len;
        if ok_prev && (1..=128).contains(&len) && !inside_any(&url_ranges, start, end) {
            out.push(FoundLink {
                start,
                end,
                kind: LinkKind::Terminal(text[start..end].to_owned()),
            });
        }
        pos = end.max(start + 5);
    }

    // Quoted paths with spaces ("..." or '...')
    let mut q = 0;
    let bytes = text.as_bytes();
    while q < bytes.len() {
        let b = bytes[q];
        if b == b'"' || b == b'\'' {
            if let Some(close_rel) = text[q + 1..].find(b as char) {
                let inner_start = q + 1;
                let inner_end = inner_start + close_rel;
                let inner = &text[inner_start..inner_end];
                if !inner.is_empty()
                    && !inner.contains('\n')
                    && !inner.contains("://")
                    && (inner.contains('/') || is_bare_filename(inner))
                    && !inside_any(&url_ranges, inner_start, inner_end)
                {
                    let (p, mut line, mut col) = split_location(inner);
                    let mut end = inner_end;
                    if line.is_none() {
                        let (l, c, extra) = trailing_location(&text[inner_end + 1..]);
                        if l.is_some() {
                            line = l;
                            col = c;
                            end = inner_end + 1 + extra;
                        }
                    }
                    if !p.is_empty() && p != "/" && p != "~/" {
                        let bare = !p.contains('/');
                        out.push(FoundLink {
                            start: inner_start,
                            end,
                            kind: LinkKind::File {
                                path: p,
                                line,
                                column: col,
                                bare,
                                diff: false,
                            },
                        });
                    }
                }
                q = inner_end + 1;
                continue;
            }
        }
        q += text[q..].chars().next().map_or(1, char::len_utf8);
    }

    // Token-based scan for slash paths, loader-bang paths, diff paths, grep context, bare filenames,
    // and space-containing rooted/relative paths.
    let mut i = 0;
    let mut seen_keys: HashSet<(usize, usize, String)> = HashSet::new();
    while i < bytes.len() {
        let ch = text[i..].chars().next().unwrap();
        if is_word_token_stop(ch) {
            i += ch.len_utf8();
            continue;
        }
        let tok_start = i;
        while i < bytes.len() {
            let c = text[i..].chars().next().unwrap();
            if is_word_token_stop(c) {
                break;
            }
            i += c.len_utf8();
        }
        let tok_end = i;
        if inside_any(&url_ranges, tok_start, tok_end) {
            continue;
        }
        let raw_tok = &text[tok_start..tok_end];
        let (tok, adj_start) = strip_cjk_glue(raw_tok, tok_start);
        let (tok, adj_start) = trim_enclosing(tok, adj_start);
        if tok.is_empty() || tok.contains("://") {
            continue;
        }
        let adj_end = adj_start + tok.len();

        // Webpack/CSS loader syntax `a!./src/a.css` -> use tail after last `!` when rooted.
        if let Some(bang) = tok.rfind('!') {
            let tail = &tok[bang + 1..];
            if is_rooted(tail) {
                push_path_candidate(
                    text,
                    adj_start + bang + 1,
                    adj_end,
                    tail,
                    &mut out,
                    &mut seen_keys,
                );
                continue;
            }
        }

        // Grep context `path-12-text` at start of line
        if tok_start == 0 {
            if let Some((p, rest)) = tok.split_once('-') {
                if let Some((num, _)) = rest.split_once('-') {
                    if let Ok(ln) = num.parse::<usize>() {
                        if ln > 0 && has_extension(p) {
                            let bare = !p.contains('/');
                            let end = adj_start + p.len() + 1 + num.len();
                            let key = (adj_start, end, p.to_owned());
                            if seen_keys.insert(key) {
                                out.push(FoundLink {
                                    start: adj_start,
                                    end,
                                    kind: LinkKind::File {
                                        path: p.to_owned(),
                                        line: Some(ln),
                                        column: None,
                                        bare,
                                        diff: false,
                                    },
                                });
                            }
                        }
                    }
                }
            }
        }

        // Single-token candidate
        push_path_candidate(text, adj_start, adj_end, tok, &mut out, &mut seen_keys);

        // Multi-word path with spaces: only grow when the current token doesn't already end
        // with a file extension (e.g. `/Users/me/My` -> `/Users/me/My Project/readme.md`),
        // and stop once we reach a word that ends with an extension or line number.
        if tok.contains('/') && !tok.ends_with('/') && !has_extension(tok) {
            let rooted = tok.starts_with('/') || tok.starts_with("~/");
            let mut cur_end = tok_end;
            let mut words = 0usize;
            while words < 10 && cur_end < bytes.len() {
                if !text[cur_end..].starts_with(' ') {
                    break;
                }
                let next_start = cur_end + 1;
                if next_start >= bytes.len() {
                    break;
                }
                let mut w_end = next_start;
                while w_end < bytes.len() {
                    let c = text[w_end..].chars().next().unwrap();
                    if is_word_token_stop(c) {
                        break;
                    }
                    w_end += c.len_utf8();
                }
                if w_end == next_start {
                    break;
                }
                let word = &text[next_start..w_end];
                if word.starts_with('/') || word.starts_with("~/") || word.contains("://") {
                    break;
                }
                words += 1;
                cur_end = w_end;
                let grown_raw = &text[adj_start..cur_end];
                let (grown, _) = trim_enclosing(grown_raw, adj_start);
                let (p, line, col) = split_location(grown);
                let looks_like_file = has_extension(&p) || line.is_some();
                if rooted || looks_like_file {
                    let g_end = adj_start + grown.len();
                    let key = (adj_start, g_end, p.clone());
                    if !p.is_empty() && seen_keys.insert(key) {
                        out.push(FoundLink {
                            start: adj_start,
                            end: g_end,
                            kind: LinkKind::File {
                                path: p,
                                line,
                                column: col,
                                bare: false,
                                diff: false,
                            },
                        });
                    }
                    if looks_like_file {
                        break;
                    }
                }
            }
        }
    }

    out
}

fn push_path_candidate(
    text: &str,
    start: usize,
    end: usize,
    tok: &str,
    out: &mut Vec<FoundLink>,
    seen: &mut HashSet<(usize, usize, String)>,
) {
    // Strip pytest `file.py::TestFoo`
    let tok = tok.split("::").next().unwrap_or(tok);
    // Strip `ls -F` trailing `*` or `@`
    let tok = tok.trim_end_matches(['*', '@']);
    // Strip program prefix `eslint:src/a.ts:12` when followed by `path:line`
    let (tok, start) = strip_program_prefix(tok, start);
    if tok.is_empty() {
        return;
    }
    // Skip scp `user@host:path` (not shell prompt or Go module `@v1.2.3`)
    if let Some((before_colon, _)) = tok.split_once(':') {
        if before_colon.contains('@') && !before_colon.contains('/') {
            return;
        }
    }

    // Handle diff prefix `a/src/foo.rs` or `b/src/foo.rs`
    let (clean_tok, is_diff) = if (tok.starts_with("a/") || tok.starts_with("b/"))
        && (text.starts_with("diff --git ")
            || text.starts_with("--- a/")
            || text.starts_with("+++ b/"))
    {
        (&tok[2..], true)
    } else {
        (tok, false)
    };

    let (path, mut line, mut col) = split_location(clean_tok);
    if path.is_empty() || path == "/" || path == "~/" {
        return;
    }
    // Relative folder with trailing `/` is not a link; absolute or `~/` folder is.
    if path.ends_with('/') && !path.starts_with('/') && !path.starts_with("~/") {
        return;
    }
    let has_sep = path.contains('/') || path.contains('\\');
    if !has_sep && !is_bare_filename(&path) {
        return;
    }
    if has_sep && !is_rooted(&path) && !has_extension(&path) && line.is_none() && !is_diff {
        // Still allow relative path if segments look like plausible path components (existence check filters it!)
        if !path.chars().all(is_path_body_char) {
            return;
        }
    }

    let mut final_end = end.min(start + tok.len());
    if line.is_none() && final_end < text.len() {
        let (l, c, extra) = trailing_location(&text[final_end..]);
        if l.is_some() {
            line = l;
            col = c;
            final_end += extra;
        }
    }

    let key = (start, final_end, path.clone());
    if seen.insert(key) {
        out.push(FoundLink {
            start,
            end: final_end,
            kind: LinkKind::File {
                path,
                line,
                column: col,
                bare: !has_sep,
                diff: is_diff,
            },
        });
    }
}

fn strip_program_prefix(tok: &str, start: usize) -> (&str, usize) {
    let Some((prefix, rest)) = tok.split_once(':') else {
        return (tok, start);
    };
    if prefix.len() >= 2
        && prefix
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic())
        && prefix
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        && !prefix.contains('.')
        && rest.contains(':')
        && rest
            .rsplit_once(':')
            .is_some_and(|(_, n)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    {
        return (rest, start + prefix.len() + 1);
    }
    (tok, start)
}

/// Returns all candidates covering `byte_offset`, sorted with URLs/terminals first and longest paths first.
pub fn candidates_at(text: &str, byte_offset: usize) -> Vec<FoundLink> {
    let mut hits: Vec<FoundLink> = scan_terminal_line(text)
        .into_iter()
        .filter(|it| byte_offset >= it.start && byte_offset < it.end)
        .collect();
    hits.sort_by(|a, b| {
        let rank = |k: &LinkKind| match k {
            LinkKind::Web(_) | LinkKind::Terminal(_) => 0,
            LinkKind::File {
                path,
                line,
                bare: false,
                ..
            } if has_extension(path) || line.is_some() => 1,
            LinkKind::File { bare: false, .. } => 2,
            LinkKind::File { bare: true, .. } => 3,
            LinkKind::GithubRef { .. } => 4,
        };
        rank(&a.kind)
            .cmp(&rank(&b.kind))
            .then_with(|| (b.end - b.start).cmp(&(a.end - a.start)))
    });
    hits
}

/// Checks if an entire inline-code span is a file path or bare filename (with optional `:line:col`).
pub fn scan_inline_code_path(code: &str) -> Option<FoundLink> {
    let trimmed = code.trim();
    if trimmed.is_empty()
        || trimmed.len() > 260
        || trimmed.contains('\n')
        || trimmed.contains("://")
    {
        return None;
    }
    let (path, line, col) = split_location(trimmed);
    if path.is_empty() || path == "/" || path == "~/" || path.starts_with("//") {
        return None;
    }
    let has_sep = path.contains('/') || path.contains('\\');
    let ok = if has_sep {
        is_rooted(&path) || has_extension(&path) || line.is_some()
    } else {
        is_bare_filename(&path)
    };
    ok.then_some(FoundLink {
        start: 0,
        end: code.len(),
        kind: LinkKind::File {
            path,
            line,
            column: col,
            bare: !has_sep,
            diff: false,
        },
    })
}

/// Scans chat prose for bare URLs, file paths, and `#123` / `owner/repo#123` GitHub references.
pub fn scan_chat_prose(text: &str, allow_files: bool, allow_github: bool) -> Vec<FoundLink> {
    let mut out = scan_urls(text, true);
    let mut taken: Vec<(usize, usize)> = out.iter().map(|it| (it.start, it.end)).collect();

    if allow_github {
        for gh in scan_github_refs(text) {
            if !inside_any(&taken, gh.start, gh.end) {
                taken.push((gh.start, gh.end));
                out.push(gh);
            }
        }
    }

    if allow_files {
        let mut files: Vec<FoundLink> = scan_terminal_line(text)
            .into_iter()
            .filter(|it| matches!(&it.kind, LinkKind::File { bare: false, .. }))
            .filter(|it| !inside_any(&taken, it.start, it.end))
            .collect();
        // Prefer longest non-overlapping paths.
        files.sort_by_key(|a| std::cmp::Reverse(a.end - a.start));
        for f in files {
            if !inside_any(&taken, f.start, f.end) {
                taken.push((f.start, f.end));
                out.push(f);
            }
        }
    }

    out.sort_by_key(|it| it.start);
    out
}

/// Scans `#123` and `owner/repo#123` GitHub references (per spec 1.2).
pub fn scan_github_refs(text: &str) -> Vec<FoundLink> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'#' {
            i += 1;
            continue;
        }
        let num_start = i + 1;
        if num_start >= bytes.len() || !matches!(bytes[num_start], b'1'..=b'9') {
            i += 1;
            continue;
        }
        let mut num_end = num_start;
        while num_end < bytes.len() && bytes[num_end].is_ascii_digit() {
            num_end += 1;
        }
        // Check trailing boundary: not followed by alphanumeric, `_`, `#`, or `/digit`
        let bad_after = match next_char(text, num_end) {
            Some(c) if c.is_alphanumeric() || c == '_' || c == '#' => true,
            Some('/') => next_char(text, num_end + 1).is_some_and(|c| c.is_ascii_digit()),
            Some('.') => next_char(text, num_end + 1)
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '#'),
            _ => false,
        };
        if bad_after {
            i = num_end;
            continue;
        }
        // Check optional `owner/repo` directly before `#`
        let (start, owner, repo) = parse_owner_repo_before(text, i);
        let bad_before = owner.is_none()
            && prev_char(text, start).is_some_and(|c| {
                c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '/' | '#' | '&' | '-')
            });
        if !bad_before {
            if let Ok(number) = text[num_start..num_end].parse::<u64>() {
                out.push(FoundLink {
                    start,
                    end: num_end,
                    kind: LinkKind::GithubRef {
                        owner,
                        repo,
                        number,
                    },
                });
            }
        }
        i = num_end;
    }
    out
}

fn parse_owner_repo_before(text: &str, hash_idx: usize) -> (usize, Option<String>, Option<String>) {
    let is_slug = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-');
    let bytes = text.as_bytes();
    let mut r_start = hash_idx;
    while r_start > 0 && is_slug(bytes[r_start - 1]) {
        r_start -= 1;
    }
    if r_start == hash_idx || r_start == 0 || bytes[r_start - 1] != b'/' {
        return (hash_idx, None, None);
    }
    let slash = r_start - 1;
    let mut o_start = slash;
    while o_start > 0 && is_slug(bytes[o_start - 1]) {
        o_start -= 1;
    }
    if o_start == slash {
        return (hash_idx, None, None);
    }
    if prev_char(text, o_start).is_some_and(|c| c.is_ascii_alphanumeric() || c == '/' || c == ':') {
        return (hash_idx, None, None);
    }
    (
        o_start,
        Some(text[o_start..slash].to_owned()),
        Some(text[r_start..hash_idx].to_owned()),
    )
}

/// Whether a URL is eligible for fetching a remote web preview card (public host, no IP/local/userinfo).
pub fn is_public_preview_url(url: &str) -> bool {
    let Some(rest) = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
    else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    let host = authority.split(':').next().unwrap_or("").to_lowercase();
    if !host.contains('.') || host.starts_with('[') {
        return false;
    }
    if host.parse::<std::net::Ipv4Addr>().is_ok() {
        return false;
    }
    for blocked in [
        ".localhost",
        ".local",
        ".internal",
        ".lan",
        ".home.arpa",
        ".invalid",
    ] {
        if host == blocked.trim_start_matches('.') || host.ends_with(blocked) {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pick_at(line: &str, needle: &str) -> Option<LinkKind> {
        let offset = line.find(needle).unwrap();
        candidates_at(line, offset)
            .into_iter()
            .next()
            .map(|it| it.kind)
    }

    #[test]
    fn finds_terminal_paths_and_urls_from_spec() {
        assert_eq!(
            pick_at("see src/components/Button.tsx:12:7 here", "Button"),
            Some(LinkKind::File {
                path: "src/components/Button.tsx".into(),
                line: Some(12),
                column: Some(7),
                bare: false,
                diff: false,
            })
        );
        assert_eq!(
            pick_at("/Users/me/My Project/readme.md done", "readme"),
            Some(LinkKind::File {
                path: "/Users/me/My Project/readme.md".into(),
                line: None,
                column: None,
                bare: false,
                diff: false,
            })
        );
        assert_eq!(
            pick_at(
                "wrote /tmp/gugugaga report/result.json:12:3 for you",
                "result"
            ),
            Some(LinkKind::File {
                path: "/tmp/gugugaga report/result.json".into(),
                line: Some(12),
                column: Some(3),
                bare: false,
                diff: false,
            })
        );
        assert_eq!(
            pick_at("/var/log/app.log failed to start app.py", "app.py"),
            Some(LinkKind::File {
                path: "app.py".into(),
                line: None,
                column: None,
                bare: true,
                diff: false,
            })
        );
        assert_eq!(
            pick_at("open (src/a.ts) now", "src/a.ts"),
            Some(LinkKind::File {
                path: "src/a.ts".into(),
                line: None,
                column: None,
                bare: false,
                diff: false,
            })
        );
        assert_eq!(
            pick_at("Here you go: README.md", "README.md"),
            Some(LinkKind::File {
                path: "README.md".into(),
                line: None,
                column: None,
                bare: true,
                diff: false,
            })
        );
        assert_eq!(
            pick_at(
                "rspec ./spec/calc_spec.rb[1:3] # calc doubles 1",
                "calc_spec"
            ),
            Some(LinkKind::File {
                path: "./spec/calc_spec.rb".into(),
                line: None,
                column: None,
                bare: false,
                diff: false,
            })
        );
        assert_eq!(
            pick_at(
                "/root/go/pkg/mod/github.com/!burnt!sushi/toml@v1.3.2/decode.go:210 +0x276",
                "decode.go"
            ),
            Some(LinkKind::File {
                path: "/root/go/pkg/mod/github.com/!burnt!sushi/toml@v1.3.2/decode.go".into(),
                line: Some(210),
                column: None,
                bare: false,
                diff: false,
            })
        );
        assert_eq!(
            pick_at("./node_modules/css-loader/dist/cjs.js!./src/a.css", "a.css"),
            Some(LinkKind::File {
                path: "./src/a.css".into(),
                line: None,
                column: None,
                bare: false,
                diff: false,
            })
        );
        assert_eq!(pick_at("just some prose with no path here", "prose"), None);
        assert_eq!(
            pick_at("修改了src/a.rs！", "src/a.rs"),
            Some(LinkKind::File {
                path: "src/a.rs".into(),
                line: None,
                column: None,
                bare: false,
                diff: false,
            })
        );
        assert_eq!(
            pick_at("focus term_abc-123 now", "term_abc"),
            Some(LinkKind::Terminal("term_abc-123".into()))
        );
    }

    #[test]
    fn finds_github_refs_and_urls() {
        let refs = scan_github_refs("fix #42 and cli/cli#999, not foo#1 or #0 or a#2/3");
        assert_eq!(refs.len(), 2);
        assert_eq!(
            refs[0].kind,
            LinkKind::GithubRef {
                owner: None,
                repo: None,
                number: 42
            }
        );
        assert_eq!(
            refs[1].kind,
            LinkKind::GithubRef {
                owner: Some("cli".into()),
                repo: Some("cli".into()),
                number: 999
            }
        );
        assert!(is_public_preview_url("https://example.com/page"));
        assert!(!is_public_preview_url("http://127.0.0.1:3000/"));
        assert!(!is_public_preview_url("https://user:pass@example.com/"));
        assert!(!is_public_preview_url("http://app.local/test"));
    }
}
