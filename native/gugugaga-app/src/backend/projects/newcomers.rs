//! Projects that are made here or fetched, and whether there is room for them where they are to go.
//! Nothing that is there already is ever written to.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};

use super::super::programs::git;
use super::super::{Answer, Backend};
use super::expand;

/// Whether a name is that of a single folder.
fn is_plain(name: &str) -> bool {
    !name.is_empty() && !matches!(name, "." | "..") && !name.contains(['/', '\0'])
}

fn is_empty(folder: &Path) -> bool {
    // The Finder leaves this wherever somebody looked. A folder that cannot be read is not free.
    std::fs::read_dir(folder).is_ok_and(|all| {
        let mut all = all.flatten();
        all.all(|it| it.file_name() == ".DS_Store")
    })
}

/// The folder git makes for an address by itself.
pub fn folder_for(url: &str) -> &str {
    let url = url.trim().trim_end_matches('/');
    let url = url.strip_suffix(".git").unwrap_or(url);
    url.rsplit(['/', ':']).next().unwrap_or_default()
}

/// A name nobody has yet beside one that is taken.
fn free_beside(parent: &Path, name: &str) -> Option<String> {
    let mut all = (2..100).map(|it| format!("{name}-{it}"));
    all.find(|it| !parent.join(it).exists())
}

/// Addresses of the same repository differ in how they are written.
fn same_place(a: &str, b: &str) -> bool {
    let plain = |url: &str| {
        let url = url.trim().trim_end_matches('/').trim_end_matches(".git");
        let url = url.split_once("://").map_or(url, |it| it.1);
        let url = url.rsplit_once('@').map_or(url, |it| it.1);
        url.replacen(':', "/", 1).to_lowercase()
    };
    plain(a) == plain(b)
}

/// Whether a repository can be cloned into the folder it would get. Says so in the shape of
/// `CloneTargetCheck`.
pub fn check_clone_target(home: &Path, args: &Value) -> Value {
    let text = |name: &str| args[name].as_str().unwrap_or_default().trim().to_owned();
    let (url, wanted) = (text("url"), text("folderName"));
    let name = if wanted.is_empty() {
        folder_for(&url).to_owned()
    } else {
        wanted
    };
    let parent = expand(&text("destination"), home);
    let folder = parent.join(&name);
    if !is_plain(&name) || !folder.exists() {
        return json!({ "status": "free", "folderName": name });
    }
    if folder.is_dir() && is_empty(&folder) {
        return json!({ "status": "free", "folderName": name, "existingDirectory": true });
    }
    let is_repository = folder.join(".git").exists();
    let own = git(&folder, ["remote", "get-url", "origin"]);
    let is_same = is_repository && own.is_ok_and(|it| same_place(&it, &url));
    json!({
        "status": "taken", "folderName": name,
        "reason": if is_repository { "other-repository" } else { "not-empty" },
        "sameRepository": is_same, "path": folder,
        "suggestedFolderName": free_beside(&parent, &name),
    })
}

/// Where a new project goes, unless something is there already.
fn place_for(parent: &Path, name: &str) -> Result<PathBuf, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Name cannot be empty".into());
    }
    if !is_plain(name) {
        return Err("Name cannot contain slashes, or be \".\" or \"..\"".into());
    }
    let folder = parent.join(name);
    if folder.exists() && !folder.is_dir() {
        return Err(format!(
            "\"{name}\" already exists at this location and is not a folder."
        ));
    }
    if folder.is_dir() && !is_empty(&folder) {
        return Err(format!(
            "\"{name}\" already exists at this location and is not empty."
        ));
    }
    Ok(folder)
}

pub fn create(backend: &Backend, args: &Value) -> Answer {
    let text = |name: &str| args[name].as_str().unwrap_or_default();
    let parent = expand(text("parentPath"), &backend.home);
    let folder = place_for(&parent, text("name"))?;
    let was_there = folder.is_dir();
    std::fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
    let kind = args["kind"].as_str().unwrap_or("git");
    if kind == "git" {
        let made = git(&folder, ["init", "-q"]).and_then(|_| {
            let first = ["commit", "-q", "--allow-empty", "-m", "Initial commit"];
            git(&folder, first)
        });
        if let Err(error) = made {
            // Half a project is in the way of the next attempt.
            let _ = std::fs::remove_dir_all(folder.join(".git"));
            if !was_there {
                let _ = std::fs::remove_dir(&folder);
            }
            return Err(error.into());
        }
    }
    backend.projects.add(&folder.to_string_lossy(), Some(kind))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_folder_of_an_address() {
        for (url, name) in [
            ("https://github.com/a/shop.git", "shop"),
            ("https://github.com/a/shop/", "shop"),
            ("git@github.com:shop.git", "shop"),
            ("ssh://git@host/x/y.z", "y.z"),
        ] {
            assert_eq!(folder_for(url), name, "{url}");
        }
        assert!(same_place(
            "git@github.com:A/shop.git",
            "https://github.com/a/shop"
        ));
        assert!(!same_place(
            "https://github.com/a/shop",
            "https://github.com/b/shop"
        ));
    }

    #[test]
    fn never_takes_a_place_that_is_taken() {
        let root = std::env::temp_dir().join(format!("gugugaga-new-{}", crate::backend::new_id()));
        std::fs::create_dir_all(root.join("full")).unwrap();
        std::fs::create_dir_all(root.join("empty")).unwrap();
        std::fs::write(root.join("full/a"), "x").unwrap();
        std::fs::write(root.join("empty/.DS_Store"), "x").unwrap();
        std::fs::write(root.join("file"), "x").unwrap();
        assert!(place_for(&root, " new ").is_ok_and(|it| it == root.join("new")));
        assert!(place_for(&root, "empty").is_ok());
        for name in ["", " ", "..", ".", "a/b", "/etc", "full", "file"] {
            assert!(place_for(&root, name).is_err(), "{name}");
        }
        let check = |url: &str, name: &str| {
            let args = json!({ "url": url, "destination": root, "folderName": name });
            check_clone_target(Path::new("/"), &args)
        };
        assert_eq!(check("https://x/a/new.git", "")["status"], "free");
        assert_eq!(check("https://x/a/empty", "")["existingDirectory"], true);
        let taken = check("https://x/a/full.git", "");
        assert_eq!(
            (
                &taken["status"],
                &taken["reason"],
                &taken["suggestedFolderName"]
            ),
            (&json!("taken"), &json!("not-empty"), &json!("full-2"))
        );
        git(&root.join("full"), ["init", "-q"]).unwrap();
        let url = "https://x/a/full.git";
        git(&root.join("full"), ["remote", "add", "origin", url]).unwrap();
        assert_eq!(check("git@x:a/full", "")["sameRepository"], true);
        let other = check("https://x/b/full", "");
        assert_eq!(other["reason"], "other-repository");
        assert_eq!(other["sameRepository"], false);
        let _ = std::fs::remove_dir_all(&root);
    }
}
