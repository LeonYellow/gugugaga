//! Skills: folders with a `SKILL.md` that agents read, in the user's home and in projects.

use serde_json::{json, Value};
use std::path::Path;
use std::time::UNIX_EPOCH;

use super::{now, Backend, Call, Reply};

const DEEPEST: usize = 4;

struct Folder {
    id: String,
    label: String,
    path: std::path::PathBuf,
    providers: Value,
    owner: Value,
    kind: &'static str,
}

fn folders(backend: &Backend, project: Option<&str>) -> Vec<Folder> {
    let known: Vec<Value> =
        serde_json::from_str(include_str!("defaults/skill-folders.json")).unwrap_or_default();
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let mut all: Vec<Folder> = known
        .iter()
        .map(|it| Folder {
            id: text(&it["id"]),
            label: text(&it["label"]),
            path: backend.home.join(text(&it["folder"])),
            providers: it["providers"].clone(),
            owner: it["owner"].clone(),
            kind: "home",
        })
        .collect();
    if let Some(project) = project {
        for (name, folder, provider, owner) in [
            ("agents", ".agents/skills", "agent-skills", None),
            ("claude", ".claude/skills", "claude", Some("claude")),
            ("codex", ".codex/skills", "codex", Some("codex")),
        ] {
            all.push(Folder {
                id: format!("repo-{name}"),
                label: folder.into(),
                path: Path::new(project).join(folder),
                providers: json!([provider]),
                owner: json!(owner),
                kind: "repo",
            });
        }
    }
    all
}

/// A field of the front matter at the top of a `SKILL.md`.
pub fn front_field(text: &str, name: &str) -> Option<String> {
    let front = text.strip_prefix("---")?.split("\n---").next()?;
    let mut lines = front.lines();
    let first = lines
        .find_map(|line| line.strip_prefix(name)?.strip_prefix(':'))?
        .trim();
    if matches!(first, ">" | "|" | ">-" | "|-" | "") {
        // The text follows, indented.
        let block: Vec<_> = lines
            .take_while(|line| line.starts_with([' ', '\t']))
            .map(str::trim)
            .collect();
        return Some(block.join(" ")).filter(|it| !it.is_empty());
    }
    let quoted = |quote: char| first.strip_prefix(quote)?.strip_suffix(quote);
    let plain = quoted('"').or_else(|| quoted('\'')).unwrap_or(first);
    Some(plain.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|it| !it.is_empty())
}

pub fn collect_skill_dirs(folder: &Path, depth: usize, found: &mut Vec<std::path::PathBuf>) {
    if folder.join("SKILL.md").is_file() {
        return found.push(folder.to_owned());
    }
    if depth == 0 {
        return;
    }
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    for entry in entries {
        let path = entry.path();
        let hidden = entry.file_name().to_string_lossy().starts_with('.');
        if !hidden && path.is_dir() && entry.file_name() != "node_modules" {
            collect_skill_dirs(&path, depth - 1, found);
        }
    }
}

fn discover(backend: &Backend, request: &Value) -> Value {
    let wanted = |name: &str, list: &Value| {
        list.as_array()
            .is_none_or(|all| all.iter().any(|it| it == name))
    };
    let project = request["cwd"]
        .as_str()
        .or_else(|| request["projectPath"].as_str());
    let mut skills: Vec<Value> = Vec::new();
    let mut sources = Vec::new();
    for folder in folders(backend, project) {
        if !wanted(folder.kind, &request["sourceKinds"]) {
            continue;
        }
        let exists = folder.path.is_dir();
        let mut source = json!({
            "id": folder.id, "label": folder.label, "path": folder.path, "sourceKind": folder.kind,
            "providers": folder.providers, "owner": folder.owner, "exists": exists,
        });
        if !exists {
            source["skippedReason"] = json!("missing");
        }
        sources.push(source);
        let mut found = Vec::new();
        collect_skill_dirs(&folder.path, DEEPEST, &mut found);
        for path in found {
            let file = path.join("SKILL.md");
            let text = std::fs::read_to_string(&file).unwrap_or_default();
            let own = path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            let name = front_field(&text, "name").unwrap_or(own);
            if !wanted(&name, &request["names"]) {
                continue;
            }
            // The same skill linked into several agents' folders is one skill.
            let real = path.canonicalize().unwrap_or_else(|_| path.clone());
            if let Some(known) = skills.iter_mut().find(|it| it["id"] == json!(real)) {
                for provider in folder.providers.as_array().into_iter().flatten() {
                    if let Some(all) = known["providers"].as_array_mut() {
                        if !all.contains(provider) {
                            all.push(provider.clone());
                        }
                    }
                }
                if let Some(roots) = known["rootPaths"].as_array_mut() {
                    roots.push(json!(folder.path));
                }
                continue;
            }
            let changed = file.metadata().and_then(|it| it.modified()).ok();
            let changed = changed.and_then(|it| it.duration_since(UNIX_EPOCH).ok());
            skills.push(json!({
                "id": real,
                "name": name,
                "description": front_field(&text, "description"),
                "providers": folder.providers,
                "sourceKind": folder.kind,
                "sourceLabel": folder.label,
                "rootPath": folder.path,
                "rootPaths": [folder.path],
                "directoryPath": path,
                "skillFilePath": file,
                "installed": true,
                "updatedAt": changed.map(|it| it.as_millis() as u64),
            }));
        }
    }
    json!({ "skills": skills, "sources": sources, "scannedAt": now() })
}

pub fn answer(backend: &Backend, call: &Call) -> Option<Reply> {
    let own = backend.clone();
    let request = call.arg(0).clone();
    match call.channel.as_str() {
        "skills:discover" => Reply::later(move || Ok(discover(&own, &request))),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_front_matter() {
        let text = "---\nname: \"a b\"\ndescription: >-\n  one\n  two\nother: x\n---\nname: no\n";
        assert_eq!(front_field(text, "name").as_deref(), Some("a b"));
        assert_eq!(front_field(text, "description").as_deref(), Some("one two"));
        assert_eq!(front_field(text, "missing"), None);
        assert_eq!(front_field("name: x", "name"), None);
    }
}
