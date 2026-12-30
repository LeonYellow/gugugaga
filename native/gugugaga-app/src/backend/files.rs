//! Files and folders as the explorer and the editor use them.

use base64::{engine::general_purpose::STANDARD, Engine};
#[cfg(target_os = "macos")]
use objc2_foundation::{NSFileManager, NSString, NSURL};
use serde_json::{json, Value};
use std::io::{Error, ErrorKind, Read, Seek, SeekFrom};
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use super::document::write_whole;
use super::{search, wire, Answer, Backend, Call, Reply};

/// Larger text would freeze the editor.
const LARGEST_TEXT: u64 = 50 << 20;
const LARGEST_IMAGE: u64 = 100 << 20;
/// As far as a file is looked at to tell whether it is text.
const SAMPLE: usize = 8192;

/// Errors read as Node words them, which the interface looks for.
pub fn explain(error: &Error, path: &Path) -> String {
    let reason = match error.kind() {
        ErrorKind::NotFound => "ENOENT: no such file or directory",
        ErrorKind::PermissionDenied => "EACCES: permission denied",
        ErrorKind::AlreadyExists => "EEXIST: file already exists",
        ErrorKind::NotADirectory => "ENOTDIR: not a directory",
        ErrorKind::IsADirectory => "EISDIR: illegal operation on a directory",
        ErrorKind::DirectoryNotEmpty => "ENOTEMPTY: directory not empty",
        _ => return format!("{error}: '{}'", path.display()),
    };
    format!("{reason}, open '{}'", path.display())
}

pub fn image_type(path: &Path) -> Option<&'static str> {
    let extension = path.extension()?.to_string_lossy().to_lowercase();
    Some(match extension.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "avif" => "image/avif",
        "pdf" => "application/pdf",
        _ => return None,
    })
}

fn is_binary(bytes: &[u8]) -> bool {
    let sample = &bytes[..bytes.len().min(SAMPLE)];
    let wide = matches!(sample, [0xff, 0xfe, ..] | [0xfe, 0xff, ..]);
    !wide && sample.contains(&0)
}

/// Text in UTF-8 or marked UTF-16.
pub fn decode_text(bytes: &[u8]) -> String {
    let wide = |rest: &[u8], big: bool| {
        let units: Vec<u16> = rest
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&pair| {
                if big {
                    u16::from_be_bytes(pair)
                } else {
                    u16::from_le_bytes(pair)
                }
            })
            .collect();
        String::from_utf16_lossy(&units)
    };
    match bytes {
        [0xff, 0xfe, rest @ ..] => wide(rest, false),
        [0xfe, 0xff, rest @ ..] => wide(rest, true),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

fn read_file(path: &Path) -> Answer {
    let failed = |error: Error| explain(&error, path);
    let about = path.metadata().map_err(failed)?;
    if about.is_dir() {
        return Err(explain(&ErrorKind::IsADirectory.into(), path));
    }
    if image_type(path).is_some_and(|it| it != "image/svg+xml") {
        if about.len() > LARGEST_IMAGE {
            return Err("File too large".into());
        }
        return Ok(content(path, &std::fs::read(path).map_err(failed)?));
    }
    if about.len() > LARGEST_TEXT {
        return Err("File too large".into());
    }
    Ok(content(path, &std::fs::read(path).map_err(failed)?))
}

/// What a file holds, in the words of the interface.
pub fn content(path: &Path, bytes: &[u8]) -> Value {
    // An SVG is a picture that is also edited as text.
    if let Some(kind) = image_type(path).filter(|it| *it != "image/svg+xml") {
        return json!({
            "content": STANDARD.encode(bytes), "isBinary": true, "isImage": kind.starts_with("image/"),
            "mimeType": kind, "size": bytes.len(),
        });
    }
    if is_binary(bytes) {
        return json!({ "content": "", "isBinary": true, "size": bytes.len() });
    }
    json!({ "content": decode_text(bytes), "isBinary": false })
}

/// How the interface remembers what it read. Its `disk-baseline-signature.ts` makes the same.
pub fn signature(text: &str) -> String {
    let (mut a, mut b, mut length) = (2_166_136_261_u32, 84_696_351_u32, 0_u64);
    for unit in text.encode_utf16() {
        a = (a ^ u32::from(unit)).wrapping_mul(16_777_619);
        b = (b ^ u32::from(unit)).wrapping_mul(1_099_511_627);
        length += 1;
    }
    format!("{a:x}-{b:x}-{length:x}")
}

/// Writes unless the file is no longer what the editor last saw.
fn write_file(path: &Path, content: &[u8], expected: &Value) -> Answer {
    let current = match std::fs::read(path) {
        Ok(bytes) => Some(bytes),
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        Err(error) => return Err(explain(&error, path)),
    };
    write_checked(current, content, expected, || save(path, content))
}

pub fn write_checked(
    current: Option<Vec<u8>>,
    content: &[u8],
    expected: &Value,
    write: impl FnOnce() -> Result<(), String>,
) -> Answer {
    let conflict = |kind: &str| Ok(json!({ "ok": false, "diskConflict": kind }));
    if expected.is_object() {
        match &current {
            None if expected["allowMissing"] != true => return conflict("missing"),
            Some(bytes) if bytes == content => return Ok(json!({ "ok": true, "unchanged": true })),
            Some(bytes) => {
                if expected["expectedSignature"] != signature(&decode_text(bytes)).as_str() {
                    return conflict("changed");
                }
                if expected["requireLosslessUtf8"] == true && std::str::from_utf8(bytes).is_err() {
                    return conflict("not-utf8");
                }
            }
            None => {}
        }
    }
    write()?;
    Ok(json!({ "ok": true }))
}

/// Replaces the content and keeps everything else about the file.
fn save(path: &Path, content: &[u8]) -> Result<(), String> {
    // A link stays a link: what it points at is written.
    let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let failed = |error: Error| explain(&error, path);
    let about = target.metadata().ok();
    #[cfg(unix)]
    let direct = about
        .as_ref()
        .is_some_and(|it| it.nlink() > 1 || !it.is_file());
    #[cfg(not(unix))]
    let direct = about.as_ref().is_some_and(|it| !it.is_file());
    if direct {
        return std::fs::write(&target, content).map_err(failed);
    }
    write_whole(&target, content).map_err(failed)?;
    if let Some(about) = about {
        let _ = std::fs::set_permissions(&target, about.permissions());
    }
    Ok(())
}

fn read_folder(path: &Path, follow: bool) -> Answer {
    let failed = |error: Error| explain(&error, path);
    let mut all = Vec::new();
    for entry in std::fs::read_dir(path).map_err(failed)?.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let link = kind.is_symlink();
        let folder = kind.is_dir() || (link && follow && entry.path().is_dir());
        let name = entry.file_name().to_string_lossy().into_owned();
        all.push((!folder, name.to_lowercase(), name, link));
    }
    all.sort_unstable();
    Ok(all
        .into_iter()
        .map(|(file, _, name, link)| json!({ "name": name, "isDirectory": !file, "isSymlink": link }))
        .collect())
}

fn copy(from: &Path, to: &Path) -> Result<(), Error> {
    copy_without(from, to, &mut None)
}

#[cfg(unix)]
type DirTag = (u64, u64);
#[cfg(not(unix))]
type DirTag = PathBuf;

/// A folder can be copied into itself. `new` is what is made there, which has no part in it.
fn copy_without(from: &Path, to: &Path, new: &mut Option<DirTag>) -> Result<(), Error> {
    let about = from.symlink_metadata()?;
    #[cfg(unix)]
    if *new == Some((about.dev(), about.ino())) {
        return Ok(());
    }
    #[cfg(not(unix))]
    if new.as_ref().is_some_and(|created| {
        std::fs::canonicalize(from)
            .ok()
            .as_ref()
            .is_some_and(|cur| cur == created)
    }) {
        return Ok(());
    }
    if about.is_symlink() {
        return crate::platform::symlink(&std::fs::read_link(from)?, to);
    }
    if !about.is_dir() {
        // On APFS this shares the content instead of writing it again.
        return std::fs::copy(from, to).map(|_| ());
    }
    std::fs::create_dir(to)?;
    if new.is_none() {
        #[cfg(unix)]
        {
            let own = to.metadata()?;
            *new = Some((own.dev(), own.ino()));
        }
        #[cfg(not(unix))]
        {
            *new = Some(std::fs::canonicalize(to).unwrap_or_else(|_| to.to_path_buf()));
        }
    }
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        copy_without(&entry.path(), &to.join(entry.file_name()), new)?;
    }
    Ok(())
}

/// Moves something to the Trash, and says where it is there, if the system does.
#[cfg(target_os = "macos")]
fn throw_away(path: &Path) -> Result<Option<String>, String> {
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    let mut there = None;
    NSFileManager::defaultManager()
        .trashItemAtURL_resultingItemURL_error(&url, Some(&mut there))
        .map_err(|error| error.localizedDescription().to_string())?;
    Ok(there.and_then(|it| Some(it.path()?.to_string())))
}

/// Moves a file or folder to the Windows Recycle Bin using `SHFileOperationW`.
#[cfg(windows)]
fn throw_away(path: &Path) -> Result<Option<String>, String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::{
        SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FO_DELETE,
        SHFILEOPSTRUCTW,
    };
    let raw = path.to_string_lossy();
    let stripped = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    let mut wide: Vec<u16> = std::ffi::OsStr::new(stripped).encode_wide().collect();
    wide.push(0);
    wide.push(0);
    let mut op = SHFILEOPSTRUCTW {
        hwnd: std::ptr::null_mut(),
        wFunc: FO_DELETE,
        pFrom: wide.as_ptr(),
        pTo: std::ptr::null(),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT) as u16,
        fAnyOperationsAborted: 0,
        hNameMappings: std::ptr::null_mut(),
        lpszProgressTitle: std::ptr::null(),
    };
    // SAFETY: `wide` is double-NUL-terminated UTF-16 and lives across `SHFileOperationW`.
    let code = unsafe { SHFileOperationW(&raw mut op) };
    if code == 0 {
        Ok(None)
    } else {
        Err(format!(
            "Failed to move '{}' to Recycle Bin (error {code})",
            path.display()
        ))
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn throw_away(path: &Path) -> Result<Option<String>, String> {
    Err(format!("Trash is not supported for '{}'", path.display()))
}

fn put_away(path: &Path, trash: &Path) -> Result<Option<String>, String> {
    let folder = trash.join(super::new_id());
    std::fs::create_dir_all(&folder).map_err(|error| explain(&error, &folder))?;
    let there = folder.join(path.file_name().unwrap_or_default());
    std::fs::rename(path, &there).map_err(|error| explain(&error, path))?;
    Ok(Some(there.to_string_lossy().into_owned()))
}

fn erase(path: &Path) -> Result<(), String> {
    let removed = match path.symlink_metadata() {
        Ok(about) if about.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
        Err(error) => Err(error),
    };
    removed.map_err(|error| explain(&error, path))
}

/// A name that is still free next to `wanted`: `a.txt`, `a 2.txt`, and so on.
fn free_name(wanted: &Path) -> PathBuf {
    if wanted.symlink_metadata().is_err() {
        return wanted.to_owned();
    }
    let stem = wanted.file_stem().unwrap_or_default().to_string_lossy();
    let extension = wanted
        .extension()
        .map(|it| format!(".{}", it.to_string_lossy()))
        .unwrap_or_default();
    (2..)
        .map(|count| wanted.with_file_name(format!("{stem} {count}{extension}")))
        .find(|path| path.symlink_metadata().is_err())
        .unwrap_or_else(|| wanted.to_owned())
}

fn import(args: &Value) -> Answer {
    let folder = PathBuf::from(args["destDir"].as_str().unwrap_or_default());
    if args["ensureDir"] == true {
        std::fs::create_dir_all(&folder).map_err(|error| explain(&error, &folder))?;
    }
    let sources = args["sourcePaths"].as_array().into_iter().flatten();
    let results: Value = sources
        .filter_map(Value::as_str)
        .map(|source| {
            let from = Path::new(source);
            let Ok(about) = from.symlink_metadata() else {
                return json!({ "sourcePath": source, "status": "skipped", "reason": "missing" });
            };
            let wanted = folder.join(from.file_name().unwrap_or_default());
            let to = free_name(&wanted);
            match copy(from, &to) {
                Ok(()) => json!({
                    "sourcePath": source,
                    "status": "imported",
                    "destPath": to,
                    "kind": if about.is_dir() { "directory" } else { "file" },
                    "renamed": to != wanted,
                }),
                Err(error) => {
                    json!({ "sourcePath": source, "status": "failed", "reason": explain(&error, from) })
                }
            }
        })
        .collect();
    Ok(json!({ "results": results }))
}

fn about(path: &Path) -> Answer {
    let about = path.metadata().map_err(|error| explain(&error, path))?;
    #[cfg(unix)]
    let (mtime, mode, identity) = (
        about.mtime() * 1000 + about.mtime_nsec() / 1_000_000,
        about.permissions().mode() & 0o777,
        format!("{}:{}", about.dev(), about.ino()),
    );
    #[cfg(not(unix))]
    let (mtime, mode, identity) = {
        let mtime = about
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0i64, |d| d.as_millis() as i64);
        let mode = if about.permissions().readonly() {
            0o444u32
        } else {
            0o644u32
        };
        let canon = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        (mtime, mode, canon.to_string_lossy().to_lowercase())
    };
    Ok(json!({
        "size": about.len(),
        "isDirectory": about.is_dir(),
        "mtime": mtime,
        "mode": mode,
        "fileIdentity": identity,
    }))
}

fn read_part(args: &Value) -> Answer {
    let path = PathBuf::from(args["filePath"].as_str().unwrap_or_default());
    let failed = |error: Error| explain(&error, &path);
    let mut file = std::fs::File::open(&path).map_err(failed)?;
    let size = file.metadata().map_err(failed)?.len();
    let offset = args["offset"].as_u64().unwrap_or(0);
    file.seek(SeekFrom::Start(offset)).map_err(failed)?;
    let mut bytes = Vec::new();
    let length = args["length"].as_u64().unwrap_or(1 << 18).min(1 << 24);
    file.take(length).read_to_end(&mut bytes).map_err(failed)?;
    let read = bytes.len() as u64;
    Ok(json!({
        "contentBase64": STANDARD.encode(&bytes),
        "bytesRead": read,
        "size": size,
        "eof": offset + read >= size,
    }))
}

/// The first or the deepest link on the way from a folder to a path in it.
fn link_below(args: &Value) -> Value {
    let root = Path::new(args["rootPath"].as_str().unwrap_or_default());
    let path = Path::new(args["path"].as_str().unwrap_or_default());
    let Ok(inside) = path.strip_prefix(root) else {
        return Value::Null;
    };
    let mut at = root.to_owned();
    let links: Vec<PathBuf> = inside
        .components()
        .filter_map(|part| {
            at.push(part);
            at.is_symlink().then(|| at.clone())
        })
        .collect();
    let found = if args["which"] == "deepest" {
        links.last()
    } else {
        links.first()
    };
    json!(found)
}

pub fn answer(backend: &Backend, call: &Call) -> Option<Reply> {
    let args = call.arg(0).clone();
    let path = |name: &str| PathBuf::from(args[name].as_str().unwrap_or_default());
    let file = path("filePath");
    let done = |result: Result<(), String>| result.map(|()| wire::undefined());
    match call.channel.as_str() {
        "fs:readDir" => {
            let (folder, follow) = (path("dirPath"), args["followSymlinks"] == true);
            Reply::later(move || read_folder(&folder, follow))
        }
        "fs:readFile" => {
            // Players and viewers read by address, which spares a copy of the whole file.
            let kind = super::previews::media_type(&file).or_else(|| {
                image_type(&file)
                    .filter(|it| args["rangePreview"] == true && *it != "image/svg+xml")
            });
            if let Some(kind) = kind.filter(|_| file.is_file()) {
                return Reply::ok(backend.previews.file(call.window, &file, kind));
            }
            Reply::later(move || read_file(&file))
        }
        "fs:readFileChunk" => Reply::later(move || read_part(&args)),
        "fs:writeFile" => Reply::later(move || {
            let content = args["content"].as_str().unwrap_or_default();
            write_file(&file, content.as_bytes(), &args["diskPrecondition"])
        }),
        "fs:writeFileBytes" => Reply::later(move || {
            let bytes = wire::as_bytes(&args["bytes"]).ok_or("No content")?;
            save(&file, &bytes)?;
            Ok(json!({ "ok": true }))
        }),
        "fs:createFile" => Reply::later(move || {
            if let Some(folder) = file.parent() {
                std::fs::create_dir_all(folder).map_err(|error| explain(&error, folder))?;
            }
            let made = std::fs::File::create_new(&file);
            done(made.map(|_| ()).map_err(|error| explain(&error, &file)))
        }),
        "fs:createDir" => {
            let folder = path("dirPath");
            Reply::later(move || {
                if folder.symlink_metadata().is_ok() {
                    return Err(explain(&ErrorKind::AlreadyExists.into(), &folder));
                }
                done(std::fs::create_dir_all(&folder).map_err(|error| explain(&error, &folder)))
            })
        }
        "fs:rename" => {
            let (from, to) = (path("oldPath"), path("newPath"));
            Reply::later(move || {
                // Only a change of case may name what is already there.
                let same = std::fs::canonicalize(&from).ok() == std::fs::canonicalize(&to).ok();
                if to.symlink_metadata().is_ok() && !same {
                    let name = to.file_name().unwrap_or_default().to_string_lossy();
                    let message = format!("A file or folder named \"{name}\" already exists here.");
                    return Ok(json!({ "ok": false, "message": message }));
                }
                done(std::fs::rename(&from, &to).map_err(|error| explain(&error, &from)))
            })
        }
        "fs:copy" => {
            let (from, to) = (path("sourcePath"), path("destinationPath"));
            Reply::later(move || done(copy(&from, &to).map_err(|error| explain(&error, &from))))
        }
        "fs:deletePath" => {
            let (target, permanent) = (path("targetPath"), args["permanent"] == true);
            // Tests may not fill the user's Trash, and have one of their own.
            let own = backend.background.then(|| backend.data.join("trash"));
            Reply::later(move || {
                if permanent {
                    return done(erase(&target));
                }
                let trash = match own {
                    Some(own) => put_away(&target, &own),
                    None => throw_away(&target),
                };
                Ok(json!({ "trashedTo": trash? }))
            })
        }
        "fs:stat" => Reply::later(move || about(&file)),
        "fs:pathExists" => Reply::ok(json!(file.exists())),
        "fs:pathsExist" => Reply::ok(
            args["filePaths"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|it| json!({ "exists": Path::new(it.as_str().unwrap_or_default()).exists() }))
                .collect(),
        ),
        "fs:findSymlinkBelowRoot" => Reply::later(move || Ok(link_below(&args))),
        "fs:resolveSymlinkedFiles" => Reply::later(move || {
            let root = Path::new(args["rootPath"].as_str().unwrap_or_default());
            let real_root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_owned());
            let files = args["filePaths"].as_array().cloned().unwrap_or_default();
            Ok(files
                .iter()
                .map(|file| {
                    let file = Path::new(file.as_str().unwrap_or_default());
                    let inside = file.strip_prefix(root).ok()?;
                    let real = std::fs::canonicalize(file).ok()?;
                    let points = real.strip_prefix(&real_root).ok()?;
                    (points != inside).then(|| root.join(points))
                })
                .map(|target| json!(target))
                .collect())
        }),
        "fs:importExternalPaths" => Reply::later(move || import(&args)),
        "fs:resolveDroppedPathsForAgent" => {
            Reply::ok(json!({ "resolvedPaths": args["paths"], "skipped": [], "failed": [] }))
        }
        "fs:listFiles" => Reply::later(move || Ok(search::files(&args))),
        "fs:search" => Reply::later(move || search::text(&args)),
        "fs:listMarkdownDocuments" => Reply::later(move || Ok(search::markdown(&args))),
        "fs:cancelListFiles" | "fs:cancelSearch" => {
            search::cancel(args["requestToken"].as_str().unwrap_or_default());
            Reply::done()
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder() -> PathBuf {
        let folder = std::env::temp_dir().join(format!("gugugaga-test-{}", super::super::new_id()));
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    fn signs_as_the_interface_does() {
        assert_eq!(signature("export const a = 1\n"), "3640cae7-8abae009-13");
    }

    #[test]
    fn never_overwrites_what_changed_on_disk() {
        let folder = folder();
        let file = folder.join("a.txt");
        std::fs::write(&file, "one").unwrap();
        let seen = |text: &str| json!({ "expectedSignature": signature(text) });
        assert_eq!(write_file(&file, b"two", &seen("one")).unwrap()["ok"], true);
        assert_eq!(
            write_file(&file, b"three", &seen("one")).unwrap()["diskConflict"],
            "changed"
        );
        assert_eq!(
            write_file(&file, b"two", &seen("one")).unwrap()["unchanged"],
            true
        );
        std::fs::remove_file(&file).unwrap();
        assert_eq!(
            write_file(&file, b"x", &seen("two")).unwrap()["diskConflict"],
            "missing"
        );
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn keeps_links_and_permissions() {
        let folder = folder();
        let (file, link) = (folder.join("run.sh"), folder.join("link"));
        std::fs::write(&file, "a").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::os::unix::fs::symlink("run.sh", &link).unwrap();
        save(&link, b"b").unwrap();
        assert!(link.is_symlink());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "b");
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o755);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn tells_text_from_binary() {
        assert!(is_binary(b"\x7fELF\0\0"));
        assert!(!is_binary("中文".as_bytes()));
        assert_eq!(decode_text(&[0xff, 0xfe, 0x2d, 0x4e]), "中");
    }

    #[test]
    fn copies_a_folder_into_itself_once() {
        let folder = folder();
        std::fs::create_dir_all(folder.join("src/deep")).unwrap();
        std::fs::write(folder.join("src/a.txt"), "a").unwrap();
        for (to, inner) in [
            ("src/src", "src/src/deep"),
            ("src/deep/src", "src/deep/src/deep"),
        ] {
            copy(&folder.join("src"), &folder.join(to)).unwrap();
            assert!(folder.join(to).join("a.txt").exists());
            assert!(!folder.join(inner).join("src").exists());
        }
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn finds_free_names() {
        let folder = folder();
        std::fs::write(folder.join("a.txt"), "").unwrap();
        assert_eq!(free_name(&folder.join("a.txt")), folder.join("a 2.txt"));
        assert_eq!(free_name(&folder.join("b.txt")), folder.join("b.txt"));
        std::fs::remove_dir_all(folder).unwrap();
    }
}
