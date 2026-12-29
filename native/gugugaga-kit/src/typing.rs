//! What an editor for code does with a few keys: it keeps lines indented, moves them, and turns them
//! into comments.

/// What stands before the first letter of a line.
pub fn indent(line: &str) -> &str {
    &line[..line.len() - line.trim_start_matches([' ', '\t']).len()]
}

/// One step of the indentation a text uses: a tab, or some spaces.
pub fn step(text: &str) -> String {
    let (mut tabs, mut steps) = (0, [0_usize; 9]);
    let mut before = 0;
    for line in text.lines().take(2000).filter(|it| !it.trim().is_empty()) {
        let indent = indent(line);
        if indent.starts_with('\t') {
            tabs += 1;
            continue;
        }
        let deeper = indent.len().saturating_sub(before);
        if matches!(deeper, 2..=8) {
            steps[deeper] += 1;
        }
        before = indent.len();
    }
    let best = (2..=8).rev().max_by_key(|it| steps[*it]);
    match best.filter(|it| steps[*it] > 0) {
        Some(best) if steps[best] >= tabs => " ".repeat(best),
        _ if tabs > 0 => "\t".into(),
        _ => "    ".into(),
    }
}

/// What Return puts between the parts of a line, and how many letters of that come after the caret.
pub fn new_line(before: &str, after: &str, step: &str) -> (String, usize) {
    let indent = indent(before);
    let opens = before.trim_end().ends_with(['{', '(', '[']);
    let closes = after.trim_start().starts_with(['}', ')', ']']);
    if !opens {
        // A colon begins a block in some languages, where nothing closes it.
        let deeper = before.trim_end().ends_with(':') && after.trim().is_empty();
        return (format!("\n{indent}{}", if deeper { step } else { "" }), 0);
    }
    if closes {
        let rest = format!("\n{indent}");
        let units = rest.encode_utf16().count();
        return (format!("\n{indent}{step}{rest}"), units);
    }
    (format!("\n{indent}{step}"), 0)
}

pub fn indented(lines: &[&str], step: &str) -> Vec<String> {
    let one = |it: &&str| {
        if it.is_empty() {
            String::new()
        } else {
            format!("{step}{it}")
        }
    };
    lines.iter().map(one).collect()
}

/// Takes one step away, or what there is of it.
pub fn outdented(lines: &[&str], step: &str) -> Vec<String> {
    let one = |line: &&str| {
        let line = *line;
        if let Some(rest) = line.strip_prefix(step).or_else(|| line.strip_prefix('\t')) {
            return rest.to_owned();
        }
        let spaces = indent(line).len().min(step.len());
        line[spaces..].to_owned()
    };
    lines.iter().map(one).collect()
}

/// Makes comments of lines, or lines of comments when all of them are.
pub fn commented(lines: &[&str], sign: &str) -> Vec<String> {
    let has_words = |it: &&&str| !it.trim().is_empty();
    let is_comment = |it: &&str| it.trim_start().starts_with(sign);
    if lines.iter().filter(has_words).all(is_comment) {
        let one = |line: &&str| {
            let indent = indent(line);
            let rest = &line[indent.len()..];
            let rest = rest.strip_prefix(sign).unwrap_or(rest);
            format!("{indent}{}", rest.strip_prefix(' ').unwrap_or(rest))
        };
        return lines.iter().map(one).collect();
    }
    // All signs stand below each other.
    let depth = lines.iter().filter(has_words).map(|it| indent(it).len());
    let depth = depth.min().unwrap_or(0);
    let one = |line: &&str| {
        if line.trim().is_empty() {
            return (*line).to_owned();
        }
        format!("{}{sign} {}", &line[..depth], &line[depth..])
    };
    lines.iter().map(one).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_step() {
        assert_eq!(step("a\n  b\n    c\n  d"), "  ");
        assert_eq!(step("a\n    b\n        c"), "    ");
        assert_eq!(step("a\n\tb"), "\t");
        assert_eq!(step("a\nb"), "    ");
        // The lines of a comment are set in by one more, which is no step.
        assert_eq!(step("/**\n * a\n */\nx\n  y"), "  ");
    }

    #[test]
    fn keeps_the_next_line_indented() {
        assert_eq!(new_line("  a", "b", "  "), ("\n  ".into(), 0));
        assert_eq!(new_line("  if x {", "", "  "), ("\n    ".into(), 0));
        assert_eq!(new_line("  f(", ")", "\t"), ("\n  \t\n  ".into(), 3));
        assert_eq!(new_line("def x():", "", "    "), ("\n    ".into(), 0));
        assert_eq!(new_line("a: ", "b", "  "), ("\n".into(), 0));
    }

    #[test]
    fn changes_whole_lines() {
        assert_eq!(indented(&["a", "", " b"], "  "), ["  a", "", "   b"]);
        assert_eq!(
            outdented(&["    a", " b", "\tc", "d"], "  "),
            ["  a", "b", "c", "d"]
        );
        let lines = ["  a", "", "    b"];
        let made = commented(&lines, "//");
        assert_eq!(made, ["  // a", "", "  //   b"]);
        let made: Vec<&str> = made.iter().map(String::as_str).collect();
        assert_eq!(commented(&made, "//"), lines);
        assert_eq!(commented(&["#a", "b"], "#"), ["# #a", "# b"]);
    }
}
