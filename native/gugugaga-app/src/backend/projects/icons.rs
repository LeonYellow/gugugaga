//! The pictures projects are recognized by: found among their files, on GitHub or a website, or chosen
//! by the user. They are kept in the form the web interface and phones know.

use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use super::super::web::Request;
use super::super::{Answer, Backend, Call, Reply};
use gugugaga_kit::thumb;

/// No side of a picture has more pixels than this.
const EDGE: f64 = 128.0;
/// Larger files are no icons, and no pages one looks for icons in.
const LARGEST: u64 = 4 << 20;
const LONGEST: u64 = 256 << 10;
/// Websites answer within so many seconds, or have no icon.
const PATIENCE: u32 = 10;
/// Pictures from the web are fetched again after this.
const FRESH: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// Where projects usually have their icon.
const PLACES: [&str; 15] = [
    "favicon",
    "public/favicon",
    "app/favicon",
    "app/icon",
    "src/favicon",
    "src/app/icon",
    "assets/favicon",
    "assets/icon",
    "static/favicon",
    "logo",
    "public/logo",
    "public/icon",
    "src-tauri/icons/icon",
    "app-icon",
    "icon",
];

/// Pages that name one.
const PAGES: [&str; 7] = [
    "index.html",
    "public/index.html",
    "app/routes/__root.tsx",
    "src/routes/__root.tsx",
    "app/root.tsx",
    "src/root.tsx",
    "src/index.html",
];

fn read(path: &Path, most: u64) -> Option<Vec<u8>> {
    let about = path.metadata().ok()?;
    if !about.is_file() || about.len() > most {
        return None;
    }
    let mut bytes = Vec::new();
    let file = std::fs::File::open(path).ok()?;
    file.take(most).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

fn picture(bytes: &[u8], source: &str, label: &str) -> Option<Value> {
    let png = STANDARD.encode(thumb::png(bytes, EDGE)?);
    Some(json!({
        "type": "image", "src": format!("data:image/png;base64,{png}"), "source": source,
        "label": label.chars().take(80).collect::<String>(),
    }))
}

/// The value of an attribute, whichever quotes it has. `sign` stands between both: `=` or `:`.
fn attribute<'a>(tag: &'a str, name: &str, sign: char) -> Option<&'a str> {
    // Only plain letters change, so places stay the same.
    let lower = tag.to_ascii_lowercase();
    let mut places = lower.match_indices(name);
    places.find_map(|(at, _)| {
        let before = tag[..at].chars().next_back();
        if before.is_some_and(|it| it.is_alphanumeric() || it == '-') {
            return None;
        }
        let rest = tag[at + name.len()..]
            .trim_start_matches(['"', '\''])
            .trim_start();
        let rest = rest.strip_prefix(sign)?.trim_start();
        let quote = rest.chars().next()?;
        if matches!(quote, '"' | '\'') {
            return rest[1..].split(quote).next();
        }
        (sign == '=')
            .then(|| rest.split([' ', '>']).next())
            .flatten()
    })
}

/// The icons a page names, and how large it says they are.
fn named_icons(page: &str) -> Vec<(String, u32)> {
    let lower = page.to_ascii_lowercase();
    let tags = lower.match_indices("<link").map(|(at, _)| {
        let rest = &page[at..];
        (&rest[..rest.find('>').unwrap_or(rest.len())], '=')
    });
    // Some write their pages in a program, where links are objects.
    let objects = page
        .split('}')
        .map(|it| (it.rsplit('{').next().unwrap_or(it), ':'));
    let found = tags.chain(objects).filter_map(|(tag, sign)| {
        let kind = attribute(tag, "rel", sign)?.to_ascii_lowercase();
        if !kind
            .split_whitespace()
            .any(|it| it == "icon" || it == "apple-touch-icon")
        {
            return None;
        }
        let address = attribute(tag, "href", sign)?;
        let size = attribute(tag, "sizes", sign).unwrap_or_default();
        let size = match size
            .split(['x', 'X'])
            .next()
            .and_then(|it| it.trim().parse().ok())
        {
            Some(size) => size,
            // Drawings are as sharp as one likes.
            None if size == "any" || address.ends_with(".svg") => 512,
            None if kind.contains("apple") => 180,
            None => 32,
        };
        Some((address.replace("&amp;", "&"), size))
    });
    found.collect()
}

/// Where a file may be that a page of the project names. Nothing leads out of the project.
fn places_of(address: &str, page: &str) -> Vec<PathBuf> {
    let address = address.trim();
    if address.starts_with("//") || address.contains(':') {
        return Vec::new();
    }
    let path = address.split(['?', '#']).next().unwrap_or_default();
    let parts = path
        .split(['/', '\\'])
        .filter(|it| !it.is_empty() && *it != ".");
    let parts: Vec<&str> = parts.collect();
    if parts.is_empty() || parts.contains(&"..") {
        return Vec::new();
    }
    let path: PathBuf = parts.iter().collect();
    let beside = Path::new(page)
        .parent()
        .filter(|_| !address.starts_with('/'));
    let mut all: Vec<PathBuf> = beside.map(|it| it.join(&path)).into_iter().collect();
    all.extend([Path::new("public").join(&path), path]);
    all
}

/// Looks for the icon a project has among its own files.
pub fn detect(folder: &Path) -> Option<Value> {
    let of_file = |place: &Path| {
        let bytes = read(&folder.join(place), LARGEST)?;
        picture(&bytes, "file", &place.to_string_lossy())
    };
    let usual = PLACES
        .iter()
        .flat_map(|it| ["png", "webp"].map(|end| format!("{it}.{end}")));
    let mut usual = usual.map(PathBuf::from);
    usual.find_map(|it| of_file(&it)).or_else(|| {
        PAGES.iter().find_map(|page| {
            let text = read(&folder.join(page), LONGEST)?;
            let named = named_icons(&String::from_utf8_lossy(&text)).into_iter();
            let mut places = named.flat_map(|it| places_of(&it.0, page));
            places.find_map(|it| of_file(&it))
        })
    })
}

/// A file somebody chose, whatever kind of picture it is.
pub fn chosen(path: &str) -> Value {
    let refused =
        |code: &str, error: &str| json!({ "ok": false, "error": error, "errorCode": code });
    let Some(bytes) = read(Path::new(path), 32 << 20) else {
        return refused("tooLarge", "Repo icon image must be 256KB or smaller.");
    };
    let name = Path::new(path)
        .file_name()
        .unwrap_or_default()
        .to_string_lossy();
    match picture(&bytes, "upload", &name) {
        Some(icon) => json!({ "dataUrl": icon["src"], "fileName": name }),
        None => refused("notPng", "Repo icons must be PNG files."),
    }
}

/// The picture of whoever owns a repository on GitHub.
fn of_owner(remote: &Value) -> Option<Value> {
    let key = remote["canonicalKey"].as_str()?;
    let mut parts = key.split('/');
    let (host, owner, name) = (parts.next()?, parts.next()?, parts.next()?);
    let is_there = host.contains("github") && !owner.is_empty();
    is_there.then(|| {
        json!({
            "type": "image", "source": "github", "label": format!("{owner}/{name}"),
            "src": format!("https://{host}/{owner}.png?size=128"),
        })
    })
}

/// Makes a whole address of one that a page names.
fn resolved(page: &str, address: &str) -> Option<String> {
    let (scheme, rest) = page.split_once("://")?;
    let host = rest.split('/').next()?;
    let address = address.trim();
    if address.starts_with("https://") || address.starts_with("http://") {
        return Some(address.to_owned());
    }
    if address.starts_with("data:") {
        return None;
    }
    Some(match address.strip_prefix("//") {
        Some(rest) => format!("{scheme}://{rest}"),
        None => format!(
            "{scheme}://{host}/{}",
            address.trim_start_matches(['/', '.'])
        ),
    })
}

fn fetch(url: &str) -> Option<Vec<u8>> {
    let request = Request::get(url).within(PATIENCE, LARGEST);
    // Many send an error to whoever does not look like a browser.
    let answer = request.header("User-Agent", "Mozilla/5.0").send().ok()?;
    answer.is_ok().then_some(answer.body)
}

/// The icon of a website, as its first page names it.
fn of_website(address: &str) -> Result<Value, &'static str> {
    let address = address.trim();
    let page = if address.contains("://") {
        address.to_owned()
    } else {
        format!("https://{address}")
    };
    let host = page
        .split_once("://")
        .filter(|it| matches!(it.0, "http" | "https"));
    let host = host.and_then(|it| it.1.split(['/', '?', '#']).next());
    let host = host.filter(|it| it.len() > 2 && !it.contains([' ', '@', '"', '\\']));
    let host = host.ok_or("invalid")?.to_owned();
    let text = fetch(&page).unwrap_or_default();
    let mut named = named_icons(&String::from_utf8_lossy(&text));
    // The smallest that is large enough, or else the largest.
    named.sort_by_key(|it| (it.1 < EDGE as u32, it.1.abs_diff(EDGE as u32)));
    let named = named.into_iter().map(|it| it.0);
    let usual = ["/apple-touch-icon.png", "/favicon.ico"].map(ToOwned::to_owned);
    let mut all: Vec<String> = Vec::new();
    for address in named.chain(usual).filter_map(|it| resolved(&page, &it)) {
        if !all.contains(&address) {
            all.push(address);
        }
    }
    let mut found = all
        .iter()
        .take(8)
        .filter_map(|it| picture(&fetch(it)?, "upload", &host));
    found.next().ok_or("notFound")
}

/// Where a picture from the web is kept on this computer. It is fetched when there is none, or when that
/// was long ago.
fn kept(backend: &Backend, address: &str) -> Option<PathBuf> {
    if !address.starts_with("https://") {
        return None;
    }
    let folder = backend.data.join("pictures/projects");
    let place = folder.join(format!("{}.png", crate::backend::signature(address)));
    let age = place.metadata().and_then(|it| it.modified()).ok();
    let age = age.and_then(|it| SystemTime::now().duration_since(it).ok());
    if age.is_some_and(|it| it < FRESH) {
        return Some(place);
    }
    let made = fetch(address).and_then(|it| thumb::png(&it, EDGE));
    if let Some(png) = made {
        let done = std::fs::create_dir_all(&folder).and_then(|()| std::fs::write(&place, png));
        if let Err(error) = done {
            eprintln!("[projects] a picture was not kept: {error}");
        }
    }
    place.exists().then_some(place)
}

pub fn answer(backend: &Backend, call: &Call) -> Option<Reply> {
    let what = call.channel.strip_prefix("projectIcons:")?;
    let own = backend.clone();
    let text = |name: &str| call.text(name).to_owned();
    let (project, address) = (text("repoId"), text("url"));
    match what {
        "fromFile" => {
            let path = text("path");
            Reply::later(move || Ok(chosen(&path)))
        }
        // A picture on this computer for one on the web.
        "keep" => Reply::later(move || Ok(json!(kept(&own, &address)))),
        "fromFiles" => Reply::later(move || {
            let repo = own.projects.repo(&project)?;
            // The paths of another computer mean something else here.
            let is_here = repo["connectionId"].is_null();
            let folder = PathBuf::from(repo["path"].as_str().unwrap_or_default());
            Ok(is_here
                .then(|| detect(&folder))
                .flatten()
                .unwrap_or_default())
        }),
        "fromGitHub" => Reply::later(move || {
            let repo = own.projects.repo(&project)?;
            Ok(of_owner(&repo["gitRemoteIdentity"]).unwrap_or_default())
        }),
        "fromWebsite" => Reply::later(move || -> Answer {
            Ok(match of_website(&address) {
                Ok(icon) => json!({ "icon": icon }),
                Err(reason) => json!({ "reason": reason }),
            })
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_icon_a_page_names() {
        let page = r#"<head><link rel="stylesheet" href="/a.css">
            <LINK href='/small.png?v=1&amp;x=2' sizes="32x32" rel='Shortcut Icon'/>
            <link rel=apple-touch-icon href=/touch.png>
            <link data-rel="icon" href="/no.png"><link rel="icon" href="d.svg" sizes="any">"#;
        let named = [
            ("/small.png?v=1&x=2", 32),
            ("/touch.png", 180),
            ("d.svg", 512),
        ];
        assert_eq!(named_icons(page), named.map(|it| (it.0.to_owned(), it.1)));
        let program =
            "links: () => [{ rel: 'stylesheet', href: x }, { rel: \"icon\", href: '/i.png' }]";
        assert_eq!(named_icons(program), [("/i.png".to_owned(), 32)]);
        assert!(named_icons("<link").is_empty());
    }

    #[test]
    fn stays_within_the_project() {
        let places = |address: &str| places_of(address, "app/root.tsx");
        let all = |list: &[&str]| list.iter().map(PathBuf::from).collect::<Vec<_>>();
        assert_eq!(places("/a/i.png?x"), all(&["public/a/i.png", "a/i.png"]));
        assert_eq!(
            places("./i.png"),
            all(&["app/i.png", "public/i.png", "i.png"])
        );
        for out in [
            "../../etc/x.png",
            "/a/../../x.png",
            "https://x/i.png",
            "//x/i.png",
            "C:\\x",
            "",
            "/",
        ] {
            assert!(places(out).is_empty(), "{out}");
        }
    }

    #[test]
    fn makes_whole_addresses() {
        let whole = |address: &str| resolved("https://a.com/b/c", address).unwrap();
        assert_eq!(whole("/i.png"), "https://a.com/i.png");
        assert_eq!(whole("i.png"), "https://a.com/i.png");
        assert_eq!(whole("//cdn.com/i.png"), "https://cdn.com/i.png");
        assert_eq!(whole("http://x.com/i.png"), "http://x.com/i.png");
        assert_eq!(resolved("https://a.com", "data:image/png;base64,x"), None);
        for wrong in ["", "a b", "ftp://x.com", "https://", "x\"y.com"] {
            assert_eq!(of_website(wrong), Err("invalid"), "{wrong}");
        }
    }
}
