//! What a text goes through on its way to the disk: the formatter of its project, when the user
//! wants that.

use serde_json::json;
use similar::{DiffOp, TextDiff};
use std::ops::Range;

use super::{by_lines, plain_lines, PAUSE};
use crate::desk::Desk;

/// What has to be replaced to make one text of another, by whole lines. Places count UTF-16 units.
fn edits(before: &str, after: &str) -> Vec<(Range<usize>, String)> {
    let mut config = TextDiff::configure();
    let (old, new) = (by_lines(before), by_lines(after));
    let diff = config.timeout(PAUSE).diff_slices(&old, &new);
    let mut starts = vec![0];
    for line in &old {
        starts.push(starts[starts.len() - 1] + line.encode_utf16().count());
    }
    let changed = diff.ops().iter();
    let changed = changed.filter(|it| !matches!(it, DiffOp::Equal { .. }));
    let edit = |it: &DiffOp| {
        let old = it.old_range();
        (
            starts[old.start]..starts[old.end],
            new[it.new_range()].concat(),
        )
    };
    changed.map(edit).collect()
}

impl Desk {
    /// Lets the formatter of its project go over a text. When that fails, the text stays as it is.
    /// `again` says how often to begin anew when something was typed meanwhile.
    pub(super) fn format_document(
        &mut self,
        id: u64,
        again: u8,
        then: impl FnOnce(&mut Self) + Send + 'static,
    ) {
        let document = self.by_id(id).filter(|it| it.can_be_changed());
        let Some(document) = document else {
            return then(self);
        };
        let text = document.text().unwrap_or_default();
        let request = json!({ "filePath": document.path, "content": text });
        let request = document.home.of_git(request);
        self.client
            .ask("fs:formatText", vec![request], move |desk, made| {
                let Some(document) = desk.by_id(id) else {
                    return then(desk);
                };
                if document.text().as_ref() != Some(&text) {
                    return match again {
                        // Somebody who keeps typing gets it as it is.
                        0 => then(desk),
                        _ => desk.format_document(id, again - 1, then),
                    };
                }
                let is_known = document.unformatted;
                document.unformatted = made.is_err();
                match made {
                    Ok(made) => {
                        let made = made["content"].as_str().map(ToOwned::to_owned);
                        if let (Some(made), Some(editor)) = (made, document.editor()) {
                            editor.replace(&edits(&text, &plain_lines(made).0));
                        }
                    }
                    // Said once, and not with every save until it works again.
                    Err(error) if !is_known => {
                        let name = document.short().to_owned();
                        let error = error.lines().next().unwrap_or_default();
                        let said = desk.say("没能格式化，照原样保存了", "Saved without formatting");
                        desk.complain(format!("{name}: {said}\n{error}"));
                    }
                    Err(_) => {}
                }
                then(desk);
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces_only_the_lines_that_differ() {
        let before = "a = 1\n中文😀\nb=2\n\n\nc";
        let after = "a = 1\n中文😀\nb = 2\n\nc\n";
        let edits = edits(before, after);
        assert!(edits.iter().all(|it| it.0.start >= 11), "{edits:?}");
        let mut text: Vec<u16> = before.encode_utf16().collect();
        for (place, new) in edits.into_iter().rev() {
            text.splice(place, new.encode_utf16());
        }
        assert_eq!(String::from_utf16(&text).unwrap(), after);
    }
}
