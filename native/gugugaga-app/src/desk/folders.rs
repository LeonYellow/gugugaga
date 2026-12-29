//! Files put together by the folders they are in.

use std::collections::BTreeMap;

/// One line of such a list. Files are given by their place among all paths.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Leaf {
    Folder {
        path: String,
        /// Its own name, after those of folders that have nothing else in them.
        name: String,
        depth: usize,
        /// All files in it, however deep.
        files: Vec<usize>,
    },
    File {
        at: usize,
        depth: usize,
    },
}

#[derive(Default)]
struct Folder {
    /// By their names in small letters, and then as they are written.
    folders: BTreeMap<(String, String), Folder>,
    files: Vec<((String, String), usize)>,
}

fn order(name: &str) -> (String, String) {
    (name.to_lowercase(), name.to_owned())
}

impl Folder {
    fn put(&mut self, path: &str, at: usize) {
        match path.split_once('/') {
            Some((folder, rest)) => {
                self.folders.entry(order(folder)).or_default().put(rest, at);
            }
            None => self.files.push((order(path), at)),
        }
    }

    fn all(&self) -> Vec<usize> {
        let mut all: Vec<usize> = self.folders.values().flat_map(Self::all).collect();
        all.extend(self.files.iter().map(|it| it.1));
        all
    }

    fn list(
        &mut self,
        before: &str,
        depth: usize,
        is_folded: &dyn Fn(&str) -> bool,
        leaves: &mut Vec<Leaf>,
    ) {
        for ((_, own), mut folder) in std::mem::take(&mut self.folders) {
            let mut name = own;
            while folder.files.is_empty() && folder.folders.len() == 1 {
                let Some(((_, next), inner)) = folder.folders.pop_first() else {
                    break;
                };
                name = format!("{name}/{next}");
                folder = inner;
            }
            let path = format!("{before}{name}");
            let is_open = !is_folded(&path);
            leaves.push(Leaf::Folder {
                path: path.clone(),
                name,
                depth,
                files: folder.all(),
            });
            if is_open {
                folder.list(&format!("{path}/"), depth + 1, is_folded, leaves);
            }
        }
        self.files.sort();
        let files = self.files.iter();
        leaves.extend(files.map(|it| Leaf::File { at: it.1, depth }));
    }
}

/// Lists folders before the files beside them, and nothing of those that are folded.
pub fn tree<'a>(
    paths: impl IntoIterator<Item = &'a str>,
    is_folded: impl Fn(&str) -> bool,
) -> Vec<Leaf> {
    let mut root = Folder::default();
    for (at, path) in paths.into_iter().enumerate() {
        root.put(path, at);
    }
    let mut leaves = Vec::new();
    root.list("", 0, &is_folded, &mut leaves);
    leaves
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn puts_files_in_folders() {
        let paths = [
            "b.rs",
            "src/desk/a.rs",
            "A.md",
            "src/desk/deep/x.rs",
            "src/desk/a.rs",
        ];
        let told = |folded: &str| -> Vec<String> {
            let one = |it: Leaf| match it {
                Leaf::Folder {
                    path,
                    name,
                    depth,
                    files,
                } => {
                    format!("{depth} {name} ({path}, {})", files.len())
                }
                Leaf::File { at, depth } => format!("{depth} #{at}"),
            };
            tree(paths, |it| it == folded)
                .into_iter()
                .map(one)
                .collect()
        };
        assert_eq!(
            told(""),
            [
                "0 src/desk (src/desk, 3)",
                "1 deep (src/desk/deep, 1)",
                "2 #3",
                "1 #1",
                "1 #4",
                "0 #2",
                "0 #0",
            ]
        );
        assert_eq!(
            told("src/desk"),
            ["0 src/desk (src/desk, 3)", "0 #2", "0 #0"]
        );
    }
}
