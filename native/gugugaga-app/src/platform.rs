//! Cross-platform OS primitives shared across `gugugaga-app` (`backend`, `terminals`, `cli`, `host`).
//!
//! Keeps macOS behavior untouched while providing native Windows equivalents for paths, random
//! bytes, streaming SHA-256, local wall-clock time, local IPC sockets, child process hiding &
//! tree termination, and symlinks.

use std::path::{Path, PathBuf};
use std::process::Command;

#[cfg(target_os = "macos")]
pub const PLATFORM: &str = "darwin";
#[cfg(target_os = "windows")]
pub const PLATFORM: &str = "win32";
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub const PLATFORM: &str = "linux";

#[cfg(unix)]
pub use std::os::unix::net::{UnixListener as LocalListener, UnixStream as LocalStream};
#[cfg(windows)]
pub use uds_windows::{UnixListener as LocalListener, UnixStream as LocalStream};

#[cfg(unix)]
fn unix_passwd_info() -> Option<(PathBuf, String)> {
    use std::ffi::{CStr, OsStr};
    use std::os::unix::ffi::OsStrExt;
    // SAFETY: `getuid` has no preconditions and returns the real user ID of the calling process.
    let uid = unsafe { libc::getuid() };
    let mut pwd = std::mem::MaybeUninit::<libc::passwd>::zeroed();
    let mut result: *mut libc::passwd = std::ptr::null_mut();
    let mut buf = vec![0u8; 4096];
    loop {
        // SAFETY: `pwd`, `buf`, and `result` are valid writable allocations for `getpwuid_r`.
        let rc = unsafe {
            libc::getpwuid_r(
                uid,
                pwd.as_mut_ptr(),
                buf.as_mut_ptr().cast::<libc::c_char>(),
                buf.len(),
                &raw mut result,
            )
        };
        if rc == 0 {
            if result.is_null() {
                return None;
            }
            // SAFETY: `getpwuid_r` succeeded and `result` is non-null, so `pwd` is initialized and
            // its C-string pointers point into `buf`.
            let pwd_ref = unsafe { pwd.assume_init_ref() };
            let dir = if pwd_ref.pw_dir.is_null() {
                PathBuf::new()
            } else {
                // SAFETY: `pw_dir` is a NUL-terminated C string stored in `buf`.
                let bytes = unsafe { CStr::from_ptr(pwd_ref.pw_dir) }.to_bytes();
                PathBuf::from(OsStr::from_bytes(bytes))
            };
            let shell = if pwd_ref.pw_shell.is_null() {
                String::new()
            } else {
                // SAFETY: `pw_shell` is a NUL-terminated C string stored in `buf`.
                unsafe { CStr::from_ptr(pwd_ref.pw_shell) }
                    .to_string_lossy()
                    .into_owned()
            };
            return Some((dir, shell));
        }
        if rc == libc::ERANGE && buf.len() < 1024 * 1024 {
            buf.resize(buf.len() * 2, 0);
            continue;
        }
        return None;
    }
}

/// Returns the user's login shell from the OS account database on Unix.
#[cfg(unix)]
pub fn user_login_shell() -> Option<String> {
    unix_passwd_info()
        .map(|(_, shell)| shell)
        .filter(|s| !s.trim().is_empty())
}

/// Returns the user's home directory across platforms.
pub fn home_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(h) = std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()) {
            return PathBuf::from(h);
        }
        if let (Some(d), Some(p)) = (std::env::var_os("HOMEDRIVE"), std::env::var_os("HOMEPATH")) {
            let mut s = d;
            s.push(p);
            if !s.is_empty() {
                return PathBuf::from(s);
            }
        }
        if let Some(h) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(h);
        }
        std::env::temp_dir()
    }
    #[cfg(not(windows))]
    {
        if let Some(h) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(h);
        }
        #[cfg(unix)]
        if let Some((dir, _)) = unix_passwd_info() {
            if !dir.as_os_str().is_empty() {
                return dir;
            }
        }
        std::env::temp_dir()
    }
}

/// Returns the default persistent user-data directory for GuguGaga.
pub fn default_data_dir(home: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(app_data) = std::env::var_os("APPDATA").filter(|v| !v.is_empty()) {
            return PathBuf::from(app_data).join("GuguGaga");
        }
        home.join("AppData").join("Roaming").join("GuguGaga")
    }
    #[cfg(not(windows))]
    {
        home.join("Library/Application Support/GuguGaga")
    }
}

/// Returns the default log directory for GuguGaga.
pub fn log_dir(home: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
            return PathBuf::from(local).join("GuguGaga").join("Logs");
        }
        home.join("AppData")
            .join("Local")
            .join("GuguGaga")
            .join("Logs")
    }
    #[cfg(not(windows))]
    {
        home.join("Library/Logs/GuguGaga")
    }
}

/// Fills `buf` with cryptographically secure random bytes.
pub fn fill_random(buf: &mut [u8]) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Security::Cryptography::{
            BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        };
        // SAFETY: `buf` is a valid writable slice of `buf.len()` bytes.
        let status = unsafe {
            BCryptGenRandom(
                std::ptr::null_mut(),
                buf.as_mut_ptr(),
                buf.len() as u32,
                BCRYPT_USE_SYSTEM_PREFERRED_RNG,
            )
        };
        if status != 0 {
            std::process::abort();
        }
    }
    #[cfg(unix)]
    {
        use std::io::Read;
        let Ok(mut random) = std::fs::File::open("/dev/urandom") else {
            std::process::abort();
        };
        if random.read_exact(buf).is_err() {
            std::process::abort();
        }
    }
}

/// Configures a child `Command` to suppress flashing console windows on Windows.
pub fn hide_console(command: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

/// Configures a child `Command` to start in its own process group (and hide console on Windows).
pub fn own_group(command: &mut Command) -> &mut Command {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    }
    command
}

/// Configures a child `Command` to start in a new detached session without a controlling terminal,
/// avoiding `SIGTTOU`/`SIGTTIN` stops when probing interactive Unix login shells.
#[cfg(not(windows))]
pub fn detached_session(command: &mut Command) -> &mut Command {
    use std::os::unix::process::CommandExt;
    // SAFETY: `setsid()` is async-signal-safe; it detaches any controlling terminal and makes
    // the child the leader of a new process group (`pgid == pid`) so `kill_tree` still works.
    unsafe {
        command.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    command
}

/// Terminates a process and its entire descendant tree.
pub fn kill_tree(pid: u32, force: bool) {
    #[cfg(unix)]
    {
        let sig = if force { libc::SIGKILL } else { libc::SIGTERM };
        // SAFETY: sending a signal to a process group id.
        unsafe {
            libc::kill(-(pid as i32), sig);
        }
    }
    #[cfg(windows)]
    {
        if force {
            let mut cmd = Command::new("taskkill");
            cmd.args(["/F", "/T", "/PID", &pid.to_string()]);
            hide_console(&mut cmd);
            let _ = cmd
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        } else {
            // Try direct termination via Win32 TerminateProcess if polite shutdown fails.
            use windows_sys::Win32::Foundation::CloseHandle;
            use windows_sys::Win32::System::Threading::{
                OpenProcess, TerminateProcess, PROCESS_TERMINATE,
            };
            // SAFETY: Valid Win32 API sequence for opening and terminating a PID.
            unsafe {
                let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
                if !h.is_null() {
                    let _ = TerminateProcess(h, 1);
                    let _ = CloseHandle(h);
                }
            }
        }
    }
}

/// Expands a leading `~`, `~/`, or `~\` against `home` cleanly on both macOS and Windows.
pub fn expand_tilde(path: &str, home: &Path) -> PathBuf {
    if path == "~" {
        return home.to_path_buf();
    }
    if let Some(rest) = path.strip_prefix("~/") {
        return home.join(rest.trim_start_matches(['/', '\\']));
    }
    if let Some(rest) = path.strip_prefix("~\\") {
        let trimmed = rest.trim_start_matches(['/', '\\']);
        #[cfg(not(windows))]
        {
            return home.join(trimmed.replace('\\', "/"));
        }
        #[cfg(windows)]
        {
            return home.join(trimmed);
        }
    }
    PathBuf::from(path)
}

/// Expands a leading `~`, `~/`, or `~\` against the current user's home directory as a string.
pub fn expand_tilde_str(raw: &str) -> String {
    if raw == "~" || raw.starts_with("~/") || raw.starts_with("~\\") {
        let home = home_dir();
        if !home.as_os_str().is_empty() {
            return expand_tilde(raw, &home).to_string_lossy().into_owned();
        }
    }
    raw.to_owned()
}

/// Strips Windows extended-length verbatim path prefixes (`\\?\` / `\\?\UNC\`) so external tools
/// such as `git` and `cmd` accept canonicalized paths cleanly.
pub fn strip_unc(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(s) = path.to_str() {
            if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
                return PathBuf::from(format!(r"\\{rest}"));
            }
            if let Some(rest) = s.strip_prefix(r"\\?\") {
                return PathBuf::from(rest);
            }
        }
    }
    path
}

/// Cross-platform symlink creator (handles files and directories on Windows, with copy fallback).
pub fn symlink(source: &Path, target: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(source, target)
    }
    #[cfg(windows)]
    {
        let is_dir = source.is_dir()
            || target
                .parent()
                .map(|p| p.join(source).is_dir())
                .unwrap_or(false);
        let res = if is_dir {
            std::os::windows::fs::symlink_dir(source, target)
        } else {
            std::os::windows::fs::symlink_file(source, target)
        };
        if res.is_ok() {
            return Ok(());
        }
        // Without Developer Mode on Windows, symlinks return ERROR_PRIVILEGE_NOT_HELD (1314).
        // For directories try NTFS junction via `mklink /J`.
        if is_dir {
            let abs = if source.is_absolute() {
                source.to_path_buf()
            } else {
                target
                    .parent()
                    .unwrap_or_else(|| Path::new("."))
                    .join(source)
            };
            let abs = strip_unc(std::fs::canonicalize(&abs).unwrap_or(abs));
            let abs_str = abs.to_string_lossy().replace('/', "\\");
            let target_str = target.to_string_lossy().replace('/', "\\");
            let mut cmd = Command::new("cmd");
            cmd.args(["/C", "mklink", "/J", &target_str, &abs_str])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            hide_console(&mut cmd);
            if cmd.status().is_ok_and(|s| s.success()) {
                return Ok(());
            }
        }
        res
    }
}

pub use gugugaga_core::util::{sha256_hex, Sha256};

/// Cross-platform wall-clock broken-down local time with the same field names as `libc::tm`.
#[derive(Clone, Copy, Debug, Default)]
pub struct LocalTime {
    pub tm_sec: i32,
    pub tm_min: i32,
    pub tm_hour: i32,
    pub tm_mday: i32,
    pub tm_mon: i32,
    pub tm_year: i32,
    pub tm_wday: i32,
    pub tm_yday: i32,
}

#[cfg(unix)]
pub fn local_time(seconds: i64) -> LocalTime {
    let raw = seconds as libc::time_t;
    // SAFETY: zero-initialized `libc::tm` populated by `localtime_r`.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: `raw` and `tm` are valid pointers.
    unsafe { libc::localtime_r(&raw const raw, &raw mut tm) };
    LocalTime {
        tm_sec: tm.tm_sec,
        tm_min: tm.tm_min,
        tm_hour: tm.tm_hour,
        tm_mday: tm.tm_mday,
        tm_mon: tm.tm_mon,
        tm_year: tm.tm_year,
        tm_wday: tm.tm_wday,
        tm_yday: tm.tm_yday,
    }
}

#[cfg(windows)]
#[repr(C)]
struct CrtTm {
    tm_sec: i32,
    tm_min: i32,
    tm_hour: i32,
    tm_mday: i32,
    tm_mon: i32,
    tm_year: i32,
    tm_wday: i32,
    tm_yday: i32,
    tm_isdst: i32,
}

#[cfg(windows)]
extern "C" {
    fn _localtime64_s(tm: *mut CrtTm, time: *const i64) -> i32;
}

#[cfg(windows)]
pub fn local_time(seconds: i64) -> LocalTime {
    let mut loc = CrtTm {
        tm_sec: 0,
        tm_min: 0,
        tm_hour: 0,
        tm_mday: 1,
        tm_mon: 0,
        tm_year: 70,
        tm_wday: 4,
        tm_yday: 0,
        tm_isdst: 0,
    };
    // SAFETY: `_localtime64_s` writes into a valid stack struct.
    let ok = unsafe { _localtime64_s(&raw mut loc, &raw const seconds) == 0 };
    if !ok {
        return LocalTime::default();
    }
    LocalTime {
        tm_sec: loc.tm_sec,
        tm_min: loc.tm_min,
        tm_hour: loc.tm_hour,
        tm_mday: loc.tm_mday,
        tm_mon: loc.tm_mon,
        tm_year: loc.tm_year,
        tm_wday: loc.tm_wday,
        tm_yday: loc.tm_yday,
    }
}
