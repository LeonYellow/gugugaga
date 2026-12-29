//! Files the interface shows through an address instead of their content: sound, films, pictures, and
//! web pages from a workspace, which may only read what lies beside them.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use super::{new_id, wire, Backend, Call, Reply};
use crate::host::lock;

const MEDIA: &str = "gugugaga-media://file/";
/// The most of a file that is read at once. A player asks for the rest.
const PART: u64 = 4 << 20;

#[derive(Default)]
pub struct Previews {
    files: Mutex<HashMap<String, PathBuf>>,
    web_cache: Mutex<HashMap<String, (Value, u64)>>,
}

impl Previews {
    /// An address for a file that a viewer reads in parts.
    pub fn file(&self, window: u32, path: &Path, kind: &str) -> Value {
        let _ = window;
        let start = MEDIA;
        let token = {
            let mut files = lock(&self.files);
            let known = files.iter().find(|it| it.1 == path).map(|it| it.0.clone());
            known.unwrap_or_else(|| {
                let token = new_id();
                files.insert(token.clone(), path.to_owned());
                token
            })
        };
        let mut preview = json!({
            "content": "", "isBinary": true, "mimeType": kind,
            "mediaUrl": format!("{start}{token}?revision={}", new_id()),
            "size": path.metadata().map(|it| it.len()).ok(),
        });
        if kind.starts_with("image/") || kind == "application/pdf" {
            preview["isImage"] = json!(true);
        }
        preview
    }

    fn path(&self, url: &str) -> Option<PathBuf> {
        let token = url
            .strip_prefix(MEDIA)
            .or_else(|| url.strip_prefix("/__media/"))?
            .split('?')
            .next()?;
        lock(&self.files).get(token).cloned()
    }
}

pub fn media_type(path: &Path) -> Option<&'static str> {
    let extension = path.extension()?.to_string_lossy().to_lowercase();
    Some(match extension.as_str() {
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "m4a" => "audio/mp4",
        "aac" => "audio/aac",
        "ogg" | "oga" | "opus" => "audio/ogg",
        "flac" => "audio/flac",
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        _ => return None,
    })
}

fn read(path: &Path, from: u64, length: u64) -> std::io::Result<Vec<u8>> {
    let mut file = std::fs::File::open(path)?;
    file.seek(SeekFrom::Start(from))?;
    let mut bytes = Vec::new();
    file.take(length).read_to_end(&mut bytes)?;
    Ok(bytes)
}

pub fn answer(backend: &Backend, call: &Call) -> Option<Reply> {
    let previews = &backend.previews;
    let first = call.arg(0);
    Some(match call.channel.as_str() {
        "fs:readPreviewRange" => {
            let path = previews.path(call.text("url"));
            let number = |name: &str| first[name].as_u64().unwrap_or(0);
            let (offset, length) = (number("offset"), number("length").min(PART));
            Reply::Later(Box::new(move || {
                let bytes = path.and_then(|path| read(&path, offset, length).ok());
                bytes
                    .map(|it| wire::bytes(&it))
                    .ok_or_else(|| "Preview is no longer available".into())
            }))
        }
        "linkPreview:get" => {
            let url = call.text("url").trim().to_owned();
            let clean = url.split('#').next().unwrap_or(&url).to_owned();
            let backend = backend.clone();
            Reply::Later(Box::new(move || Ok(fetch_web_preview(&backend, &clean))))
        }
        _ => return None,
    })
}

fn is_public_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            !v4.is_private()
                && !v4.is_loopback()
                && !v4.is_link_local()
                && !v4.is_broadcast()
                && !v4.is_documentation()
                && !v4.is_unspecified()
                && !v4.is_multicast()
                && !(v4.octets()[0] == 100 && (v4.octets()[1] & 0xc0) == 64)
        }
        std::net::IpAddr::V6(v6) => {
            !v6.is_loopback()
                && !v6.is_unspecified()
                && !v6.is_multicast()
                && (v6.segments()[0] & 0xfe00) != 0xfc00
                && (v6.segments()[0] & 0xffc0) != 0xfe80
        }
    }
}

fn host_is_public(url: &str) -> Option<String> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) if p.bytes().all(|b| b.is_ascii_digit()) => (h, p.parse::<u16>().ok()?),
        _ => (
            authority,
            if url.starts_with("https://") { 443 } else { 80 },
        ),
    };
    let lower = host.to_lowercase();
    if !lower.contains('.') || lower.starts_with('[') || lower.parse::<std::net::Ipv4Addr>().is_ok()
    {
        return None;
    }
    for blocked in [
        ".localhost",
        ".local",
        ".internal",
        ".lan",
        ".home.arpa",
        ".invalid",
    ] {
        if lower == blocked.trim_start_matches('.') || lower.ends_with(blocked) {
            return None;
        }
    }
    use std::net::ToSocketAddrs;
    let addrs: Vec<_> = (host, port).to_socket_addrs().ok()?.collect();
    if addrs.is_empty() || !addrs.iter().all(|a| is_public_ip(a.ip())) {
        return None;
    }
    Some(lower)
}

fn decode_html_entities(input: &str) -> String {
    input
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&#x27;", "'")
        .replace("&apos;", "'")
        .replace("&nbsp;", " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn parse_html_head_meta(html: &str) -> (String, String, String, String) {
    let lower = html.to_lowercase();
    let head_end = lower.find("</head>").unwrap_or(html.len().min(65_536));
    let head = &html[..head_end];
    let head_lower = &lower[..head_end];

    let mut title = String::new();
    if let Some(t0) = head_lower.find("<title") {
        if let Some(gt) = head_lower[t0..].find('>') {
            let start = t0 + gt + 1;
            if let Some(end) = head_lower[start..].find("</title>") {
                title = decode_html_entities(&head[start..start + end]);
            }
        }
    }
    let mut og_title = String::new();
    let mut description = String::new();
    let mut site_name = String::new();
    let mut image = String::new();

    let mut pos = 0;
    while let Some(rel) = head_lower[pos..].find("<meta") {
        let start = pos + rel;
        let Some(gt) = head[start..].find('>') else {
            break;
        };
        let tag = &head[start..start + gt + 1];
        let attr = |name: &str| -> Option<String> {
            let tag_l = tag.to_lowercase();
            for needle in [format!("{name}=\""), format!("{name}='")] {
                if let Some(i) = tag_l.find(&needle) {
                    let quote = needle.as_bytes()[needle.len() - 1] as char;
                    let val_start = i + needle.len();
                    if let Some(end) = tag[val_start..].find(quote) {
                        return Some(decode_html_entities(&tag[val_start..val_start + end]));
                    }
                }
            }
            None
        };
        if let Some(content) = attr("content").filter(|s| !s.is_empty()) {
            let prop = attr("property")
                .or_else(|| attr("name"))
                .unwrap_or_default()
                .to_lowercase();
            match prop.as_str() {
                "og:title" | "twitter:title" if og_title.is_empty() => og_title = content,
                "og:description" | "twitter:description" | "description"
                    if description.is_empty() =>
                {
                    description = content
                }
                "og:site_name" if site_name.is_empty() => site_name = content,
                "og:image" | "twitter:image" if image.is_empty() => image = content,
                _ => {}
            }
        }
        pos = start + gt + 1;
    }
    if !og_title.is_empty() {
        title = og_title;
    }
    (title, description, site_name, image)
}

fn fetch_web_preview(backend: &Backend, url: &str) -> Value {
    let now_ms = super::now();
    {
        let cache = lock(&backend.previews.web_cache);
        if let Some((val, ts)) = cache.get(url) {
            let ttl = if val["kind"] == "page" {
                600_000
            } else {
                60_000
            };
            if now_ms.saturating_sub(*ts) < ttl {
                return val.clone();
            }
        }
    }
    let unavailable = |retryable: bool| json!({ "kind": "unavailable", "retryable": retryable });
    let Some(host) = host_is_public(url) else {
        return unavailable(false);
    };
    let resp = super::web::Request::get(url)
        .within(5, 1 << 20)
        .header("Accept", "text/html,application/xhtml+xml")
        .header("User-Agent", "GuguGaga/1.0")
        .send();
    let result = match resp {
        Ok(resp) if resp.is_ok() => {
            let ct = resp
                .header("content-type")
                .unwrap_or_default()
                .to_lowercase();
            if !ct.contains("text/html") && !ct.contains("application/xhtml") {
                unavailable(false)
            } else {
                let html = String::from_utf8_lossy(&resp.body);
                let (title, description, site_name, _image_url) = parse_html_head_meta(&html);
                if title.is_empty() && description.is_empty() {
                    unavailable(false)
                } else {
                    json!({
                        "kind": "page",
                        "preview": {
                            "url": url,
                            "title": title,
                            "description": description,
                            "siteName": if site_name.is_empty() {
                                host.trim_start_matches("www.").to_owned()
                            } else {
                                site_name
                            },
                            "imageDataUrl": Value::Null,
                            "faviconDataUrl": Value::Null,
                        }
                    })
                }
            }
        }
        _ => unavailable(true),
    };
    let mut cache = lock(&backend.previews.web_cache);
    if cache.len() >= 300 {
        cache.clear();
    }
    cache.insert(url.to_owned(), (result.clone(), now_ms));
    result
}
