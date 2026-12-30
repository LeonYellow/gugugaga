//! Reads other people's repositories. Nothing of them is checked out or run: files are taken as they
//! were stored, without filters, hooks, links or submodules.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use super::super::{finish, new_id, programs};
use super::tree::{self, MOST_BYTES, MOST_FILES};

const PATIENCE: Duration = Duration::from_secs(120);
const SETTINGS: [&str; 16] = [
    #[cfg(windows)]
    "core.hooksPath=NUL",
    #[cfg(not(windows))]
    "core.hooksPath=/dev/null",
    // Not even a redirect or a rewritten address may reach anything but a server.
    "protocol.allow=never",
    "protocol.https.allow=always",
    "protocol.ssh.allow=always",
    "protocol.file.allow=never",
    "protocol.ext.allow=never",
    "protocol.git.allow=never",
    "protocol.http.allow=never",
    "protocol.ftp.allow=never",
    "protocol.ftps.allow=never",
    "submodule.recurse=false",
    "fetch.recurseSubmodules=false",
    "gc.auto=0",
    "maintenance.auto=false",
    "init.defaultObjectFormat=sha1",
    "fetch.unpackLimit=0",
];

/// Where a repository is, whichever way its address is written.
#[derive(Debug, PartialEq)]
pub struct Place {
    pub host: String,
    /// Everything after the host, without `.git`.
    pub path: String,
}

impl Place {
    /// Only HTTPS and SSH: git runs programs for some other kinds of address.
    pub fn of(url: &str) -> Option<Self> {
        let url = url.trim();
        if url.is_empty() || url.contains(char::is_whitespace) || url.contains(char::is_control) {
            return None;
        }
        let (user, host, path) = if let Some(rest) = url.strip_prefix("https://") {
            let (host, path) = rest.split_once('/')?;
            // No name or password in an address that is shown and saved.
            ("", host.contains('@').then_some("").or(Some(host))?, path)
        } else if let Some(rest) = url.strip_prefix("ssh://") {
            let (place, path) = rest.split_once('/')?;
            let (user, host) = place.split_once('@').unwrap_or(("", place));
            (user, host, path)
        } else {
            let (place, path) = url.split_once(':')?;
            let (user, host) = place.split_once('@')?;
            (user, host, path)
        };
        let name = host.split(':').next().unwrap_or_default().to_lowercase();
        // ssh takes a leading dash for an option.
        let odd = |it: &str| it.starts_with('-') || it.contains("..") || it.contains(':');
        let plain = |it: char| it.is_ascii_alphanumeric() || matches!(it, '.' | '-');
        if name.is_empty() || !name.chars().all(plain) || odd(&name) || odd(user) {
            return None;
        }
        let path = path.trim_matches('/').trim_end_matches(".git");
        let parts: Vec<&str> = path.split('/').filter(|it| !it.is_empty()).collect();
        if parts.len() < 2 || parts.contains(&"..") {
            return None;
        }
        let mut path = parts.join("/");
        if matches!(name.as_str(), "github.com" | "gitlab.com" | "bitbucket.org") {
            path = path.to_lowercase();
        }
        Some(Self { host: name, path })
    }

    /// The name of whoever owns it, in the form plugins use.
    pub fn publisher(&self) -> String {
        let owner = self.path.split('/').next().unwrap_or_default();
        let parts = owner.split(['.', '_', '-']).filter(|it| !it.is_empty());
        parts.collect::<Vec<_>>().join("-").to_lowercase()
    }
}

pub fn is_commit(text: &str) -> bool {
    text.len() == 40 && text.chars().all(|it| matches!(it, '0'..='9' | 'a'..='f'))
}

fn run(folder: Option<&Path>, args: &[&str], input: &[u8], most: u64) -> Result<Vec<u8>, String> {
    if programs::find("git").is_none() {
        return Err("plugin_catalog_git_missing".into());
    }
    let mut git = programs::command("git");
    for setting in SETTINGS {
        git.args(["-c", setting]);
    }
    if let Some(folder) = folder {
        git.current_dir(folder);
    }
    let mut child = git
        .args(args)
        // Nobody is there to answer a question.
        .env("GIT_TERMINAL_PROMPT", "0")
        // Contents are asked for together, not one by one as git comes across them.
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GCM_INTERACTIVE", "never")
        .env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes")
        .env("LC_ALL", "C.UTF-8")
        .env_remove("GIT_ASKPASS")
        .env_remove("SSH_ASKPASS")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| error.to_string())?;
    if let Some(mut stdin) = child.stdin.take() {
        let input = input.to_owned();
        std::thread::spawn(move || stdin.write_all(&input));
    }
    let began = Instant::now();
    let ended = finish::wait(child, usize::MAX, |heard| {
        began.elapsed() > PATIENCE || heard.stdout.len() as u64 > most
    });
    let ended = ended.map_err(|error| error.to_string())?;
    if ended.stdout.len() as u64 > most {
        return Err("the repository sent more than a plugin may hold".into());
    }
    let status = ended.status.ok_or("git did not finish in time")?;
    if status.success() {
        return Ok(ended.stdout);
    }
    let words = String::from_utf8_lossy(&ended.stderr);
    let mut said = words.lines().filter(|it| !it.trim().is_empty());
    let last = said.next_back().unwrap_or("git failed");
    Err(last.trim_start_matches("fatal: ").to_owned())
}

/// The commit a branch, a tag or a commit itself stands for.
pub fn resolve(url: &str, wanted: &str) -> Result<String, String> {
    if is_commit(wanted) {
        return Ok(wanted.to_owned());
    }
    let branch = format!("refs/heads/{wanted}");
    let tag = format!("refs/tags/{wanted}");
    let peeled = format!("{tag}^{{}}");
    let whole = format!("{wanted}^{{}}");
    let names: Vec<&str> = if wanted.is_empty() {
        vec!["HEAD"]
    } else if wanted.starts_with("refs/") {
        vec![&whole, wanted]
    } else {
        // An annotated tag stands for the commit it was put on.
        vec![&branch, &peeled, &tag]
    };
    let mut args = vec!["ls-remote", "--", url];
    args.extend(&names);
    let list = run(None, &args, b"", 1 << 20)?;
    let list = String::from_utf8_lossy(&list).into_owned();
    let found = |name: &&str| {
        let line = list
            .lines()
            .find(|line| line.ends_with(&format!("\t{name}")))?;
        line.split('\t').next().map(ToOwned::to_owned)
    };
    names
        .iter()
        .find_map(found)
        .filter(|it| is_commit(it))
        .ok_or_else(|| "ref-not-found".into())
}

/// What a name in a repository stands for.
#[derive(Debug, PartialEq, Eq)]
pub struct Found {
    pub commit: String,
    pub name: String,
    /// `tag`, `branch`, `commit` or `default-branch`.
    pub kind: &'static str,
}

/// Looks up what somebody wants to install: a tag or else a branch of this name, or the newest version
/// if they gave none.
pub fn find(url: &str, wanted: &str) -> Result<Found, String> {
    if is_commit(wanted) {
        return Ok(Found {
            commit: wanted.to_owned(),
            name: wanted.to_owned(),
            kind: "commit",
        });
    }
    let bare = wanted.trim_start_matches("refs/tags/");
    let names = if wanted.is_empty() {
        vec!["HEAD".to_owned(), "refs/tags/*".to_owned()]
    } else {
        // An annotated tag stands for the commit it was put on.
        let tag = format!("refs/tags/{bare}");
        vec![format!("{tag}^{{}}"), tag, format!("refs/heads/{wanted}")]
    };
    let mut args = vec!["ls-remote", "--", url];
    args.extend(names.iter().map(String::as_str));
    let list = run(None, &args, b"", 1 << 20)?;
    chosen(&String::from_utf8_lossy(&list), wanted, bare).ok_or_else(|| "ref-not-found".into())
}

/// The numbers of a version that a tag names, such as `v1.2.0`.
fn numbers(tag: &str) -> Option<[u64; 3]> {
    let mut parts = tag.strip_prefix('v').unwrap_or(tag).split('.');
    let mut next = || parts.next()?.parse().ok();
    let numbers = [next()?, next()?, next()?];
    parts.next().is_none().then_some(numbers)
}

/// Picks from what `ls-remote` has listed.
fn chosen(list: &str, wanted: &str, bare: &str) -> Option<Found> {
    let all = list.lines().filter_map(|line| line.split_once('\t'));
    let all: Vec<(&str, &str)> = all.filter(|it| is_commit(it.0)).collect();
    let commit = |name: &str| {
        let found = all.iter().find(|it| it.1 == name)?;
        Some(found.0.to_owned())
    };
    let tagged = |tag: &str| {
        let name = format!("refs/tags/{tag}");
        let commit = commit(&format!("{name}^{{}}")).or_else(|| commit(&name))?;
        Some(Found {
            commit,
            name: tag.to_owned(),
            kind: "tag",
        })
    };
    if wanted.is_empty() {
        let tags = all.iter().filter_map(|it| it.1.strip_prefix("refs/tags/"));
        let newest = tags
            .filter_map(|it| Some((numbers(it)?, it)))
            .max_by_key(|it| it.0);
        let head = || {
            let commit = commit("HEAD")?;
            Some(Found {
                name: commit.clone(),
                commit,
                kind: "default-branch",
            })
        };
        return newest.and_then(|it| tagged(it.1)).or_else(head);
    }
    tagged(bare).or_else(|| {
        Some(Found {
            commit: commit(&format!("refs/heads/{wanted}"))?,
            name: wanted.to_owned(),
            kind: "branch",
        })
    })
}

/// One commit of a repository, without its history. Contents are fetched when they are read.
pub struct Commit {
    folder: PathBuf,
    pub id: String,
    /// Gone with this value.
    passing: bool,
}

impl Drop for Commit {
    fn drop(&mut self) {
        if self.passing {
            let _ = std::fs::remove_dir_all(&self.folder);
        }
    }
}

struct Entry {
    name: String,
    object: String,
    runs: bool,
}

impl Commit {
    /// Fetches into a folder that is kept, or into one below `temporary` that is not.
    pub fn fetch(
        url: &str,
        id: &str,
        kept: Option<&Path>,
        temporary: &Path,
    ) -> Result<Self, String> {
        if Place::of(url).is_none() || !is_commit(id) {
            return Err("git URL must use HTTPS or SSH".into());
        }
        let passing = temporary.join(new_id());
        let commit = Self {
            folder: kept.map_or(passing, Into::into),
            id: id.to_owned(),
            passing: kept.is_none(),
        };
        if kept.is_some() && commit.git(&["cat-file", "-e", id], b"", 1 << 10).is_ok() {
            return Ok(commit);
        }
        let _ = std::fs::remove_dir_all(&commit.folder);
        std::fs::create_dir_all(&commit.folder).map_err(|error| error.to_string())?;
        commit.git(&["init", "--quiet", "--bare", "--template="], b"", 1 << 10)?;
        commit.git(&["remote", "add", "origin", url], b"", 1 << 10)?;
        let fetch = ["fetch", "--quiet", "--no-tags", "--depth", "1"];
        let fetch = [&fetch[..], &["--filter=blob:none", "origin", id]].concat();
        commit.git(&fetch, b"", 1 << 20)?;
        Ok(commit)
    }

    fn git(&self, args: &[&str], input: &[u8], most: u64) -> Result<Vec<u8>, String> {
        if !self.folder.is_dir() {
            return Err("the repository is gone".into());
        }
        run(Some(&self.folder), args, input, most)
    }

    /// What lies below a folder of the repository, or one file of it.
    fn list(&self, below: &str, only: Option<&str>) -> Result<Vec<Entry>, String> {
        let place = if below.is_empty() {
            self.id.clone()
        } else {
            format!("{}:{below}", self.id)
        };
        let mut args = vec!["ls-tree", "-r", "-z", "--full-tree", &place];
        args.extend(only.iter().flat_map(|it| ["--", it]));
        let list = self.git(&args, b"", 8 << 20)?;
        let list = String::from_utf8(list).map_err(|_| "unreadable file name in the repository")?;
        let mut entries = Vec::new();
        for line in list.split('\0').filter(|it| !it.is_empty()) {
            let (about, name) = line.split_once('\t').ok_or("unreadable repository")?;
            let about: Vec<&str> = about.split(' ').collect();
            let runs = match about[..] {
                ["100644", "blob", _] => false,
                ["100755", "blob", _] => true,
                _ => return Err("plugins cannot contain symlinks or submodules".into()),
            };
            if tree::unsafe_path(name) {
                return Err(format!("unsafe plugin path: {name}"));
            }
            entries.push(Entry {
                name: name.to_owned(),
                object: about[2].to_owned(),
                runs,
            });
        }
        if entries.len() > MOST_FILES {
            return Err(format!("plugin exceeds the {MOST_FILES}-entry limit"));
        }
        let mut names: Vec<String> = entries.iter().map(|it| it.name.to_lowercase()).collect();
        names.sort();
        if names.windows(2).any(|pair| pair[0] == pair[1]) {
            // They would be one file on this disk.
            return Err("two files of the plugin differ only in case".into());
        }
        Ok(entries)
    }

    /// The contents of files, fetched together.
    fn contents(&self, objects: &[&str]) -> Result<Vec<Vec<u8>>, String> {
        if objects.is_empty() {
            return Ok(Vec::new());
        }
        let names = objects.join("\n") + "\n";
        let ask = [
            "-c",
            "fetch.negotiationAlgorithm=noop",
            "fetch",
            "--quiet",
            "--no-tags",
            "--no-write-fetch-head",
            "--filter=blob:none",
            "--stdin",
            "origin",
        ];
        // A server that ignores filters has sent everything already.
        let known = self.git(&["cat-file", "--batch-check"], names.as_bytes(), 1 << 20);
        let missing = known.map_or(true, |it| String::from_utf8_lossy(&it).contains(" missing"));
        if missing {
            self.git(&ask, names.as_bytes(), 1 << 20)?;
        }
        let bytes = self.git(
            &["cat-file", "--batch"],
            names.as_bytes(),
            MOST_BYTES + (MOST_FILES as u64) * 128,
        )?;
        let mut rest = &bytes[..];
        let mut all = Vec::with_capacity(objects.len());
        for object in objects {
            let end = rest.iter().position(|it| *it == b'\n');
            let end = end.ok_or("the repository's answer was cut short")?;
            let head = String::from_utf8_lossy(&rest[..end]).into_owned();
            let size: usize = head
                .strip_prefix(&format!("{object} blob "))
                .and_then(|it| it.parse().ok())
                .ok_or("the repository lacks a file")?;
            let content = rest.get(end + 1..end + 1 + size);
            all.push(
                content
                    .ok_or("the repository's answer was cut short")?
                    .to_vec(),
            );
            rest = rest.get(end + 2 + size..).unwrap_or_default();
        }
        Ok(all)
    }

    pub fn read(&self, name: &str) -> Result<Vec<u8>, String> {
        let found = self.list("", Some(name))?;
        let entry = found.iter().find(|it| it.name == name);
        let entry = entry.ok_or_else(|| format!("{name} is missing"))?;
        Ok(self.contents(&[&entry.object])?.remove(0))
    }

    /// Writes a folder of the repository to disk.
    pub fn write(&self, below: &str, target: &Path) -> Result<(), String> {
        #[cfg(unix)]
        use std::os::unix::fs::PermissionsExt;
        let entries = self.list(below, None)?;
        let mut objects: Vec<&str> = entries.iter().map(|it| it.object.as_str()).collect();
        objects.sort_unstable();
        objects.dedup();
        let contents = self.contents(&objects)?;
        for entry in &entries {
            let at = objects.binary_search(&entry.object.as_str());
            let bytes = at.ok().and_then(|at| contents.get(at));
            let bytes = bytes.ok_or("the repository lacks a file")?;
            let path = target.join(&entry.name);
            if let Some(folder) = path.parent() {
                std::fs::create_dir_all(folder).map_err(|error| error.to_string())?;
            }
            std::fs::write(&path, bytes).map_err(|error| error.to_string())?;
            #[cfg(unix)]
            {
                let mode = if entry.runs { 0o755 } else { 0o644 };
                let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode));
            }
            #[cfg(not(unix))]
            let _ = entry.runs;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_a_tag_before_a_branch_and_the_newest_version() {
        let id = |it: char| it.to_string().repeat(40);
        let list = [
            (id('a'), "HEAD"),
            (id('a'), "refs/heads/main"),
            (id('b'), "refs/heads/v1.10.0"),
            (id('c'), "refs/tags/v1.9.0"),
            (id('d'), "refs/tags/v1.10.0"),
            (id('e'), "refs/tags/v1.10.0^{}"),
            (id('f'), "refs/tags/nightly"),
        ];
        let list: Vec<String> = list
            .iter()
            .map(|it| format!("{}\t{}", it.0, it.1))
            .collect();
        let list = list.join("\n");
        let found = |wanted: &str| {
            let found = chosen(&list, wanted, wanted)?;
            Some((found.kind, found.commit))
        };
        assert_eq!(found("v1.10.0"), Some(("tag", id('e'))));
        assert_eq!(found("main"), Some(("branch", id('a'))));
        assert_eq!(found("nightly"), Some(("tag", id('f'))));
        assert_eq!(found("gone"), None);
        assert_eq!(chosen(&list, "", "").unwrap().name, "v1.10.0");
        let bare = format!("{}\tHEAD", id('a'));
        assert_eq!(chosen(&bare, "", "").unwrap().kind, "default-branch");
    }

    #[test]
    fn accepts_only_addresses_git_runs_nothing_for() {
        let place = |url: &str| Place::of(url).map(|it| format!("{} {}", it.host, it.path));
        let hub = Some("github.com acme/tools".to_owned());
        for url in [
            "https://github.com/Acme/Tools.git",
            "https://github.com/acme/tools",
            "git@github.com:acme/tools.git",
            "ssh://git@github.com/acme/tools",
        ] {
            assert_eq!(place(url), hub, "{url}");
        }
        for url in [
            "ext::sh -c id",
            "file:///etc/repo/x",
            "http://github.com/acme/tools",
            "https://me:secret@github.com/acme/tools",
            "-oProxyCommand=id@host:a/b",
            "git@-oProxyCommand=id:a/b",
            "git@github.com:acme/../evil",
            "https://github.com/acme",
            "/tmp/repo",
        ] {
            assert_eq!(place(url), None, "{url}");
        }
        let place = Place::of("https://gitlab.com/My_Team.x/a/b").unwrap();
        assert_eq!(place.publisher(), "my-team-x");
    }
}
