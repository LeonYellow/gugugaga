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
pub fn detached_session(command: &mut Command) -> &mut Command {
    #[cfg(unix)]
    {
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
    #[cfg(windows)]
    {
        own_group(command)
    }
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

/// Pure-Rust streaming FIPS 180-4 SHA-256 (eliminates macOS CommonCrypto `CC_SHA256*` FFI).
#[derive(Clone)]
pub struct Sha256 {
    h: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_len: u64,
}

impl Default for Sha256 {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha256 {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    pub fn new() -> Self {
        Self {
            h: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            buf: [0; 64],
            buf_len: 0,
            total_len: 0,
        }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                self.compress(&block);
                self.buf_len = 0;
            }
        }
        while data.len() >= 64 {
            let block: [u8; 64] = data[..64].try_into().unwrap_or([0; 64]);
            self.compress(&block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    pub fn finalize(mut self) -> [u8; 32] {
        let bits = self.total_len.wrapping_mul(8);
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 56 {
            self.buf[self.buf_len..64].fill(0);
            let block = self.buf;
            self.compress(&block);
            self.buf_len = 0;
        }
        self.buf[self.buf_len..56].fill(0);
        self.buf[56..64].copy_from_slice(&bits.to_be_bytes());
        let block = self.buf;
        self.compress(&block);
        let mut out = [0u8; 32];
        for (i, word) in self.h.iter().enumerate() {
            out[i * 4..(i + 1) * 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }

    pub fn finalize_hex(self) -> String {
        let digest = self.finalize();
        let mut s = String::with_capacity(64);
        for b in digest {
            use std::fmt::Write;
            let _ = write!(&mut s, "{b:02x}");
        }
        s
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.h;
        for (&k, &wi) in Self::K.iter().zip(w.iter()) {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(k)
                .wrapping_add(wi);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (dst, add) in self.h.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *dst = dst.wrapping_add(add);
        }
    }
}

pub fn sha256_hex(data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(data);
    h.finalize_hex()
}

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
