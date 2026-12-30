//! JSON kept in a file. Changes are written shortly after they are made, whole and at once.

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

const DELAY: Duration = Duration::from_millis(300);

#[derive(Clone)]
pub struct Document(Arc<Inner>);

struct Inner {
    path: PathBuf,
    value: Mutex<Value>,
    /// Held while writing, so an older state never lands on top of a newer one.
    writing: Mutex<()>,
    pending: AtomicBool,
}

impl Document {
    /// Reads the file, or starts from `initial`. A file that cannot be read is set aside, not lost.
    pub fn open(folder: &Path, name: &str, initial: impl FnOnce() -> Value) -> Self {
        let path = folder.join(name).with_extension("json");
        let value = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|error| {
                eprintln!("[backend] {} is damaged: {error}", path.display());
                let _ = std::fs::rename(&path, path.with_extension("damaged.json"));
                initial()
            }),
            Err(_) => initial(),
        };
        Self(Arc::new(Inner {
            path,
            value: Mutex::new(value),
            writing: Mutex::default(),
            pending: AtomicBool::new(false),
        }))
    }

    pub fn read(&self) -> MutexGuard<'_, Value> {
        lock(&self.0.value)
    }

    /// Changes the value and saves it soon.
    pub fn change<T>(&self, change: impl FnOnce(&mut Value) -> T) -> T {
        let result = change(&mut lock(&self.0.value));
        if !self.0.pending.swap(true, Ordering::AcqRel) {
            let document = self.clone();
            std::thread::spawn(move || {
                std::thread::sleep(DELAY);
                document.flush();
            });
        }
        result
    }

    pub fn flush(&self) {
        let _writing = lock(&self.0.writing);
        if !self.0.pending.swap(false, Ordering::AcqRel) {
            return;
        }
        let text = lock(&self.0.value).to_string();
        if let Err(error) = write_whole(&self.0.path, text.as_bytes()) {
            eprintln!(
                "[backend] could not save {}: {error}",
                self.0.path.display()
            );
        }
    }
}

/// Replaces a file in one step, so a crash leaves either the old or the new content.
pub fn write_whole(path: &Path, content: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    // Two threads may write the same file at once, and each needs a place of its own for that.
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut name = path.file_name().unwrap_or_default().to_owned();
    let own = NEXT.fetch_add(1, Ordering::Relaxed);
    name.push(format!(".{}-{own}.tmp", std::process::id()));
    let staged = path.with_file_name(name);
    let written = std::fs::File::create(&staged).and_then(|mut file| {
        file.write_all(content)?;
        file.sync_data()
    });
    let done = written.and_then(|()| {
        #[cfg(windows)]
        {
            let mut last_err = None;
            for attempt in 0..8 {
                match std::fs::rename(&staged, path) {
                    Ok(()) => return Ok(()),
                    Err(err)
                        if err.kind() == std::io::ErrorKind::PermissionDenied && attempt < 7 =>
                    {
                        last_err = Some(err);
                        std::thread::sleep(Duration::from_millis(5 * (attempt + 1)));
                    }
                    Err(err) => return Err(err),
                }
            }
            Err(last_err.unwrap_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::PermissionDenied, "rename failed")
            }))
        }
        #[cfg(not(windows))]
        {
            std::fs::rename(&staged, path)
        }
    });
    if done.is_err() {
        let _ = std::fs::remove_file(&staged);
    }
    done
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn folder(name: &str) -> PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let folder = std::env::temp_dir().join(format!(
            "gugugaga-core-test-{name}-{}-{id}",
            std::process::id()
        ));
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    fn writes_one_file_from_many_threads() {
        let path = folder("threads").join("same.txt");
        std::thread::scope(|all| {
            for at in 0..8_u8 {
                let path = &path;
                all.spawn(move || {
                    let text = vec![b'a' + at; 20_000];
                    for _ in 0..20 {
                        write_whole(path, &text).unwrap();
                    }
                });
            }
        });
        let text = std::fs::read(&path).unwrap();
        assert!(text.len() == 20_000 && text.iter().all(|it| *it == text[0]));
        let left = std::fs::read_dir(path.parent().unwrap()).unwrap().count();
        assert_eq!(left, 1);
    }

    #[test]
    fn keeps_changes() {
        let folder = folder("document");
        let document = Document::open(&folder, "a", || json!({ "n": 1 }));
        document.change(|value| value["n"] = json!(2));
        document.flush();
        assert_eq!(
            *Document::open(&folder, "a", || json!({})).read(),
            json!({ "n": 2 })
        );
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn sets_a_damaged_file_aside() {
        let folder = folder("damaged");
        std::fs::write(folder.join("a.json"), "{").unwrap();
        assert_eq!(*Document::open(&folder, "a", || json!(7)).read(), json!(7));
        assert_eq!(
            std::fs::read_to_string(folder.join("a.damaged.json")).unwrap(),
            "{"
        );
        std::fs::remove_dir_all(folder).unwrap();
    }
}
