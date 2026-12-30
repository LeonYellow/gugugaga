//! The files of a plugin, and the one hash that names exactly these files.

use std::path::{Path, PathBuf};

pub const MOST_FILES: usize = 2_000;
pub const MOST_BYTES: u64 = 50 << 20;

pub struct Sha256(crate::platform::Sha256);

impl Sha256 {
    pub fn new() -> Self {
        Self(crate::platform::Sha256::new())
    }

    pub fn add(mut self, bytes: &[u8]) -> Self {
        self.0.update(bytes);
        self
    }

    pub fn bytes(self) -> [u8; 32] {
        self.0.finalize()
    }

    pub fn hex(self) -> String {
        self.0.finalize_hex()
    }
}

/// Why a path from a plugin may not be used, if so. Windows' rules count too: plugins are shared.
pub fn unsafe_path(path: &str) -> bool {
    path.is_empty()
        || path.len() > 1024
        || path.split(['/', '\\']).count() > 64
        || path.split(['/', '\\']).any(|part| {
            let name: String = part.to_lowercase();
            part.is_empty()
                || part.ends_with(['.', ' '])
                || part
                    .chars()
                    .any(|it| it.is_control() || "<>:\"|?*".contains(it))
                || name == ".git"
                || name.starts_with("git~")
        })
}

pub struct File {
    /// With `/` between folders.
    pub name: String,
    pub path: PathBuf,
    pub size: u64,
}

/// Every file below a folder, in the order they are hashed. Links and odd entries are refused.
pub fn files(root: &Path) -> Result<Vec<File>, String> {
    let mut found = Vec::new();
    let mut entries = 0;
    walk(root, "", &mut found, &mut entries)?;
    if found.iter().map(|it| it.size).sum::<u64>() > MOST_BYTES {
        return Err(format!("plugin exceeds the {MOST_BYTES}-byte limit"));
    }
    Ok(found)
}

fn walk(
    folder: &Path,
    before: &str,
    found: &mut Vec<File>,
    entries: &mut usize,
) -> Result<(), String> {
    let list = std::fs::read_dir(folder).map_err(|error| error.to_string())?;
    let mut names: Vec<String> = Vec::new();
    for entry in list {
        let name = entry.map_err(|error| error.to_string())?.file_name();
        names.push(name.into_string().map_err(|_| "unreadable file name")?);
    }
    names.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    for name in names {
        if before.is_empty() && name == ".git" {
            continue;
        }
        *entries += 1;
        if *entries > MOST_FILES {
            return Err(format!("plugin exceeds the {MOST_FILES}-entry limit"));
        }
        let path = folder.join(&name);
        let name = format!("{before}{name}");
        if unsafe_path(&name) {
            return Err(format!("unsafe plugin path: {name}"));
        }
        let about = path.symlink_metadata().map_err(|error| error.to_string())?;
        if about.is_dir() {
            walk(&path, &format!("{name}/"), found, entries)?;
        } else if about.is_file() {
            found.push(File {
                name,
                path,
                size: about.len(),
            });
        } else {
            return Err(format!("symlink not allowed in plugin content: {name}"));
        }
    }
    Ok(())
}

/// Names the content of a folder. `kind` keeps hashes of different formats apart.
pub fn hash(root: &Path, kind: &str) -> Result<String, String> {
    let mut hash = Sha256::new().add(kind.as_bytes()).add(b"-plugin-tree-v1\0");
    for file in files(root)? {
        let bytes = std::fs::read(&file.path).map_err(|error| error.to_string())?;
        for part in [file.name.as_bytes(), &bytes] {
            // Lengths first, so that no two different trees read alike.
            hash = hash.add(&(part.len() as u64).to_be_bytes()).add(part);
        }
    }
    Ok(hash.hex())
}

/// The file a plugin names, if it is a plain file inside its folder.
pub fn inside(root: &Path, name: &str) -> Option<PathBuf> {
    if unsafe_path(name) {
        return None;
    }
    let path = root.join(name.replace('\\', "/")).canonicalize().ok()?;
    (path.starts_with(root.canonicalize().ok()?) && path.is_file()).then_some(path)
}

pub fn text(root: &Path, name: &str, most: u64) -> Result<String, String> {
    let path = inside(root, name).ok_or_else(|| format!("{name} is missing"))?;
    if path.metadata().map_or(0, |it| it.len()) > most {
        return Err(format!("{name} exceeds {most} bytes"));
    }
    std::fs::read_to_string(path).map_err(|error| format!("{name}: {error}"))
}

pub fn copy(from: &Path, to: &Path) -> Result<(), String> {
    for file in files(from)? {
        let target = to.join(&file.name);
        if let Some(folder) = target.parent() {
            std::fs::create_dir_all(folder).map_err(|error| error.to_string())?;
        }
        std::fs::copy(&file.path, target).map_err(|error| error.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_the_bundled_plugins_as_their_list_does() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../resources/plugins/launch");
        let list = std::fs::read_to_string(root.join("bundled-plugins.json")).unwrap();
        let list: serde_json::Value = serde_json::from_str(&list).unwrap();
        for plugin in list["plugins"].as_array().unwrap() {
            let folder = root.join(plugin["path"].as_str().unwrap());
            assert_eq!(hash(&folder, "gugugaga").unwrap(), plugin["contentHash"]);
        }
    }

    #[test]
    fn refuses_paths_that_leave_the_plugin() {
        for path in [
            "",
            "..",
            "../a",
            "a/../b",
            "/a",
            "a//b",
            "a\\..\\b",
            "a:b",
            ".git/config",
            "a/.GIT",
        ] {
            assert!(unsafe_path(path), "{path}");
        }
        for path in ["a.json", "themes/dark+.json", ".gitignore", "图标/文件.svg"] {
            assert!(!unsafe_path(path), "{path}");
        }
        let root = std::env::temp_dir().join(format!("gugugaga-test-{}", crate::backend::new_id()));
        std::fs::create_dir_all(&root).unwrap();
        if crate::platform::symlink(Path::new("/etc/hosts"), &root.join("link")).is_ok() {
            assert!(files(&root).is_err());
            assert!(inside(&root, "link").is_none());
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}
