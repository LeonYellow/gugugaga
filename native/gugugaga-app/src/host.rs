//! Small things every part of the app uses.

use std::any::Any;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// A thread that panicked must not take the rest of the app with it.
pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Does some work that must not take its thread along when it goes wrong. The message then says what
/// happened, and [`keep_log`] has written down where.
pub fn caught<T>(work: impl FnOnce() -> T) -> Result<T, String> {
    let explain = |cause: &(dyn Any + Send)| {
        let text = cause
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| cause.downcast_ref::<&str>().copied());
        format!("Internal error: {}", text.unwrap_or("unknown"))
    };
    // What the system's own code throws would end the app right away if it came this far.
    let guarded = || gugugaga_kit::guard::guarded(work);
    match catch_unwind(AssertUnwindSafe(guarded)) {
        Ok(done) => done.map_err(|thrown| {
            eprintln!("[exception] {thrown}");
            format!("Internal error: {thrown}")
        }),
        Err(cause) => Err(explain(cause.as_ref())),
    }
}

/// How large a log may get before the next start puts it aside.
const LOG_LIMIT: u64 = 4 << 20;

/// Sends what the app complains about to a file, because an app opened from the GUI has nobody
/// who reads its standard error. Runs from a terminal or for a test keep theirs.
pub fn keep_log(home: &Path) {
    use std::io::{IsTerminal, Write};
    std::panic::set_hook(Box::new(|info| {
        let thread = std::thread::current();
        let name = thread.name().unwrap_or("a thread").to_owned();
        eprintln!("[panic] {} in {name}: {info}", crate::backend::now());
    }));
    let started_by_hand = std::io::stderr().is_terminal()
        || std::env::var_os("GUGUGAGA_TEST_CONTROL").is_some()
        || std::env::var_os("GUGUGAGA_DEV_USER_DATA_PATH").is_some();
    if started_by_hand {
        return;
    }
    let folder = crate::platform::log_dir(home);
    let file = folder.join("app.log");
    if file.metadata().is_ok_and(|it| it.len() > LOG_LIMIT) {
        let _ = std::fs::rename(&file, folder.join("app.1.log"));
    }
    let opened = std::fs::create_dir_all(&folder).and_then(|()| {
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&file)
    });
    if let Ok(mut file) = opened {
        let _ = writeln!(
            file,
            "[app] {} started, version {}",
            crate::backend::now(),
            crate::backend::VERSION
        );
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            // SAFETY: both descriptors are open; standard error then goes on as a copy of the file's.
            unsafe { libc::dup2(file.as_raw_fd(), libc::STDERR_FILENO) };
        }
        #[cfg(windows)]
        {
            use std::os::windows::io::IntoRawHandle;
            use windows_sys::Win32::System::Console::{SetStdHandle, STD_ERROR_HANDLE};
            let raw = file.into_raw_handle();
            // SAFETY: `raw` is an open file handle kept alive for process lifetime as stderr.
            unsafe { SetStdHandle(STD_ERROR_HANDLE, raw) };
        }
    }
}

/// The built resources folder (`interface`), inside the app or where a development run says.
pub fn interface_root() -> PathBuf {
    if let Some(root) = std::env::var_os("GUGUGAGA_INTERFACE_ROOT") {
        return root.into();
    }
    let program = crate::platform::strip_unc(
        std::env::current_exe()
            .and_then(|it| it.canonicalize())
            .unwrap_or_default(),
    );
    #[cfg(windows)]
    {
        if let Some(dir) = program.parent() {
            let direct = dir.join("resources").join("interface");
            if direct.exists() {
                return direct;
            }
            let flat = dir.join("interface");
            if flat.exists() {
                return flat;
            }
        }
    }
    let contents = program
        .parent()
        .and_then(Path::parent)
        .unwrap_or(Path::new("/"));
    contents.join("Resources/interface")
}

/// Guest scripts, offline vendor assets, and phone UI files, beside the bundled plugins.
pub fn host_root() -> PathBuf {
    interface_root().join("host")
}

/// The plugins that come with the app, beside its host assets.
pub fn plugins_root() -> PathBuf {
    interface_root().join("plugins")
}

pub fn percent_decode(path: &str) -> String {
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let code = path
            .get(index + 1..index + 3)
            .filter(|_| bytes[index] == b'%')
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        out.push(code.unwrap_or(bytes[index]));
        index += if code.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn survives_a_panic() {
        assert_eq!(caught(|| 1), Ok(1));
        let value = serde_json::json!("text");
        let failed = caught(move || {
            let mut value = value;
            value["name"] = 1.into();
        });
        assert!(failed
            .unwrap_err()
            .starts_with("Internal error: cannot access key"));
    }

    #[test]
    fn decodes_names_with_spaces_and_chinese() {
        assert_eq!(
            percent_decode("a%20b/%E6%96%87%E4%BB%B6.png"),
            "a b/文件.png"
        );
        assert_eq!(percent_decode("100%"), "100%");
    }
}
