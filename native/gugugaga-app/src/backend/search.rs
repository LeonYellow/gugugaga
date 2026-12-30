//! Finds files by name and by content, the way ripgrep does, with the same libraries.

use grep_matcher::Matcher;
use grep_regex::{RegexMatcher, RegexMatcherBuilder};
use grep_searcher::sinks::Lossy;
use grep_searcher::{BinaryDetection, SearcherBuilder};
use ignore::overrides::OverrideBuilder;
use ignore::{WalkBuilder, WalkState};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use super::Answer;
use crate::host::lock;

const LONGEST_LINE: usize = 500;
/// A file with more matches than this shows only these.
const PER_FILE: usize = 100;

/// Searches to give up on. A newer search of the same kind also ends the one before it.
fn cancelled() -> &'static Mutex<HashSet<String>> {
    static CANCELLED: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    CANCELLED.get_or_init(Mutex::default)
}

pub fn cancel(token: &str) {
    if !token.is_empty() {
        lock(cancelled()).insert(token.to_owned());
    }
}

struct Search {
    token: String,
    stopped: AtomicBool,
    found: AtomicUsize,
    limit: usize,
}

impl Search {
    fn new(args: &Value, limit: usize) -> Arc<Self> {
        Arc::new(Self {
            token: args["requestToken"].as_str().unwrap_or_default().to_owned(),
            stopped: AtomicBool::new(false),
            found: AtomicUsize::new(0),
            limit: args["maxResults"].as_u64().map_or(limit, |it| it as usize),
        })
    }

    fn is_over(&self) -> bool {
        if self.stopped.load(Ordering::Relaxed) {
            return true;
        }
        let over = self.found.load(Ordering::Relaxed) >= self.limit
            || (!self.token.is_empty() && lock(cancelled()).contains(&self.token));
        if over {
            self.stopped.store(true, Ordering::Relaxed);
        }
        over
    }
}

impl Drop for Search {
    fn drop(&mut self) {
        lock(cancelled()).remove(&self.token);
    }
}

fn walk(args: &Value, ignored_too: bool) -> Result<WalkBuilder, String> {
    let root = args["rootPath"].as_str().unwrap_or_default();
    let mut walk = WalkBuilder::new(root);
    walk.hidden(false)
        .follow_links(args["followSymlinks"] == true)
        .require_git(false);
    if ignored_too {
        walk.standard_filters(false).hidden(false);
    }
    let mut globs = OverrideBuilder::new(root);
    let mut add = |pattern: &str| {
        globs
            .add(pattern)
            .map(|_| ())
            .map_err(|error| error.to_string())
    };
    add("!**/.git/**")?;
    if ignored_too {
        // Nobody looks for these by name, and there are too many of them.
        add("!**/node_modules/**")?;
    }
    for (field, mark) in [("includePattern", ""), ("excludePattern", "!")] {
        for pattern in args[field].as_str().unwrap_or_default().split(',') {
            let pattern = pattern.trim().trim_start_matches("./");
            if pattern.is_empty() {
                continue;
            }
            add(&format!("{mark}{pattern}"))?;
            if !pattern.contains('*') {
                add(&format!("{mark}{}/**", pattern.trim_end_matches('/')))?;
            }
        }
    }
    for path in args["excludePaths"].as_array().into_iter().flatten() {
        add(&format!(
            "!{}/**",
            path.as_str().unwrap_or_default().trim_matches('/')
        ))?;
    }
    walk.overrides(globs.build().map_err(|error| error.to_string())?);
    Ok(walk)
}

fn relative(root: &str, path: &Path) -> String {
    let inside = path.strip_prefix(root).unwrap_or(path);
    #[cfg(windows)]
    {
        inside.to_string_lossy().replace('\\', "/")
    }
    #[cfg(not(windows))]
    {
        inside.to_string_lossy().into_owned()
    }
}

/// The files of a folder, by their path in it.
pub fn files(args: &Value) -> Value {
    let root = args["rootPath"].as_str().unwrap_or_default().to_owned();
    let Ok(walk) = walk(args, args["includeIgnored"] == true) else {
        return json!([]);
    };
    let search = Search::new(args, usize::MAX);
    let filter = ["nameFilter", "searchQuery"]
        .iter()
        .find_map(|name| args[*name].as_str())
        .unwrap_or_default()
        .to_lowercase();
    let found = Mutex::new(Vec::new());
    walk.build_parallel().run(|| {
        Box::new(|entry| {
            if search.is_over() {
                return WalkState::Quit;
            }
            if let Ok(entry) = entry {
                if entry.file_type().is_some_and(|kind| !kind.is_dir()) {
                    let path = relative(&root, entry.path());
                    if filter.is_empty() || path.to_lowercase().contains(&filter) {
                        search.found.fetch_add(1, Ordering::Relaxed);
                        lock(&found).push(path);
                    }
                }
            }
            WalkState::Continue
        })
    });
    let mut found = std::mem::take(&mut *lock(&found));
    found.sort_unstable();
    found.truncate(search.limit);
    json!(found)
}

pub fn markdown(args: &Value) -> Value {
    documents(args["rootPath"].as_str().unwrap_or_default(), &files(args))
}

/// The Markdown files among those of a folder.
pub fn documents(root: &str, files: &Value) -> Value {
    files
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|path| {
            let lower = path.to_lowercase();
            [".md", ".mdx", ".markdown"]
                .iter()
                .any(|it| lower.ends_with(it))
        })
        .map(|path| {
            let base = path.rsplit('/').next().unwrap_or(path);
            json!({
                "filePath": format!("{root}/{path}"),
                "relativePath": path,
                "basename": base,
                "name": base.rsplit_once('.').map_or(base, |it| it.0),
            })
        })
        .collect()
}

fn matcher(args: &Value) -> Result<RegexMatcher, String> {
    RegexMatcherBuilder::new()
        .case_insensitive(args["caseSensitive"] != true)
        .word(args["wholeWord"] == true)
        .fixed_strings(args["useRegex"] != true)
        .line_terminator(Some(b'\n'))
        .build(args["query"].as_str().unwrap_or_default())
        .map_err(|error| error.to_string())
}

/// Columns as the editor counts them: from one, in UTF-16 units.
fn column(line: &str, byte: usize) -> usize {
    line[..byte].encode_utf16().count()
}

pub fn text(args: &Value) -> Answer {
    let empty = json!({ "files": [], "totalMatches": 0, "truncated": false });
    if args["query"].as_str().is_none_or(str::is_empty) {
        return Ok(empty);
    }
    let root = args["rootPath"].as_str().unwrap_or_default().to_owned();
    let matcher = matcher(args)?;
    let search = Search::new(args, 2000);
    let found = Mutex::new(Vec::new());
    walk(args, false)?.build_parallel().run(|| {
        let mut searcher = SearcherBuilder::new()
            .line_number(true)
            .binary_detection(BinaryDetection::quit(0))
            .build();
        let (search, matcher, found, root) = (&search, &matcher, &found, &root);
        Box::new(move |entry| {
            if search.is_over() {
                return WalkState::Quit;
            }
            let Ok(entry) = entry else {
                return WalkState::Continue;
            };
            if !entry.file_type().is_some_and(|kind| kind.is_file()) {
                return WalkState::Continue;
            }
            let mut matches = Vec::new();
            let mut count = 0;
            let sink = Lossy(|number, line| {
                let line = line.trim_end_matches(['\n', '\r']);
                let _ = matcher.find_iter(line.as_bytes(), |it| {
                    count += 1;
                    let whole =
                        line.is_char_boundary(it.start()) && line.is_char_boundary(it.end());
                    if matches.len() < PER_FILE && whole {
                        matches.push(describe(number, line, it.start(), it.end()));
                    }
                    true
                });
                Ok(!search.is_over())
            });
            let _ = searcher.search_path(matcher, entry.path(), sink);
            if count > 0 {
                search.found.fetch_add(count, Ordering::Relaxed);
                lock(found).push(json!({
                    "filePath": entry.path(),
                    "relativePath": relative(root, entry.path()),
                    "matches": matches,
                    "matchCount": count,
                }));
            }
            WalkState::Continue
        })
    });
    let mut files = std::mem::take(&mut *lock(&found));
    files.sort_by(|a, b| a["relativePath"].as_str().cmp(&b["relativePath"].as_str()));
    let total = search.found.load(Ordering::Relaxed);
    Ok(json!({ "files": files, "totalMatches": total, "truncated": total >= search.limit }))
}

fn describe(number: u64, line: &str, start: usize, end: usize) -> Value {
    let (at, length) = (column(line, start), column(&line[start..], end - start));
    let mut found = json!({
        "line": number, "column": at + 1, "matchLength": length, "lineContent": line,
    });
    if line.len() > LONGEST_LINE {
        // Only what is around the match is shown of a very long line.
        let from = (0..=start.saturating_sub(80))
            .rev()
            .find(|at| line.is_char_boundary(*at));
        let from = from.unwrap_or(0);
        let to = (from + LONGEST_LINE..=line.len()).find(|at| line.is_char_boundary(*at));
        let shown = &line[from..to.unwrap_or(line.len())];
        found["lineContent"] = json!(shown);
        found["displayColumn"] = json!(column(line, start) - column(line, from) + 1);
        found["displayMatchLength"] = json!(length);
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder() -> std::path::PathBuf {
        let folder = std::env::temp_dir().join(format!("gugugaga-test-{}", super::super::new_id()));
        std::fs::create_dir_all(folder.join("src/.git")).unwrap();
        std::fs::write(
            folder.join("src/a.ts"),
            "const 中文 = 1\nconst Two = 2 // const\n",
        )
        .unwrap();
        std::fs::write(folder.join("src/.git/config"), "const").unwrap();
        std::fs::write(folder.join("b.log"), "const").unwrap();
        std::fs::write(folder.join(".gitignore"), "*.log\n").unwrap();
        folder
    }

    #[test]
    fn finds_text_where_git_would() {
        let folder = folder();
        let result = text(&json!({ "rootPath": folder, "query": "const" })).unwrap();
        assert_eq!(result["files"].as_array().unwrap().len(), 1);
        assert_eq!(result["totalMatches"], 3);
        assert_eq!(result["files"][0]["matches"][2]["column"], 18);
        let two =
            text(&json!({ "rootPath": folder, "query": "two", "caseSensitive": true })).unwrap();
        assert_eq!(two["totalMatches"], 0);
        let wide =
            text(&json!({ "rootPath": folder, "query": "= \\d", "useRegex": true })).unwrap();
        assert_eq!(wide["files"][0]["matches"][0]["column"], 10);
        assert!(text(&json!({ "rootPath": folder, "query": "(", "useRegex": true })).is_err());
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn lists_files() {
        let folder = folder();
        assert_eq!(
            files(&json!({ "rootPath": folder })),
            json!([".gitignore", "src/a.ts"])
        );
        let all = files(&json!({ "rootPath": folder, "includeIgnored": true }));
        assert_eq!(all, json!([".gitignore", "b.log", "src/a.ts"]));
        assert_eq!(
            files(&json!({ "rootPath": folder, "excludePattern": "src" })),
            json!([".gitignore"])
        );
        std::fs::remove_dir_all(folder).unwrap();
    }
}
