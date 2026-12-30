//! Runs other programs the way the user's own shell would find them.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::finish::{self, Ended};
use crate::host::lock;

#[cfg(not(windows))]
const SHELL_TIMEOUT: Duration = Duration::from_secs(8);
#[cfg(not(windows))]
const FAST_SHELL_TIMEOUT: Duration = Duration::from_secs(3);
#[cfg(not(windows))]
const MARK: &str = "__GUGUGAGA_ENV__";

type Environment = Arc<HashMap<String, String>>;

static ENVIRONMENT: Mutex<Option<Environment>> = Mutex::new(None);

/// The environment a login shell has. An app opened from the Dock starts with next to none of it.
pub fn environment() -> Environment {
    let mut known = lock(&ENVIRONMENT);
    Arc::clone(known.get_or_insert_with(|| Arc::new(read().0)))
}

/// Asks the shell again, after the user installed something. False when it did not answer.
pub fn read_again() -> bool {
    let (environment, answered) = read();
    // Always store the freshly merged environment even if login shell timed out, so newly created
    // directories (like `~/.local/bin` or `%LOCALAPPDATA%\agy\bin`) are discovered immediately.
    *lock(&ENVIRONMENT) = Some(Arc::new(environment));
    answered
}

fn read() -> (HashMap<String, String>, bool) {
    let mut all: HashMap<String, String> = std::env::vars()
        // What this app was started with is its own business.
        .filter(|(name, _)| !name.starts_with("GUGUGAGA_"))
        .collect();
    #[cfg(windows)]
    {
        // Normalize Windows `Path` key to `PATH` so all callers looking up `PATH` find it.
        if !all.contains_key("PATH") {
            let path_key = all.keys().find(|k| k.eq_ignore_ascii_case("PATH")).cloned();
            if let Some(k) = path_key {
                if let Some(v) = all.remove(&k) {
                    all.insert("PATH".into(), v);
                }
            }
        }
        let home = home_from_env(&all);
        let merged = merge_windows_path(
            all.get("PATH").map(String::as_str).unwrap_or_default(),
            &home,
            &all,
        );
        all.insert("PATH".into(), merged);
        return (all, true);
    }
    #[cfg(not(windows))]
    {
        let shell = login_shell();
        let answered = shell.is_some();
        if let Some(shell) = shell {
            all.extend(shell);
        }
        let home = home_from_env(&all);
        let raw_path = all.get("PATH").map(String::as_str).unwrap_or_default();
        let merged = merge_unix_path(raw_path, &home);
        all.insert("PATH".into(), merged);
        (all, answered)
    }
}

fn home_from_env(env: &HashMap<String, String>) -> PathBuf {
    #[cfg(windows)]
    {
        let get_ci = |key: &str| {
            env.iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(key))
                .map(|(_, v)| v.as_str())
                .filter(|s| !s.is_empty())
        };
        get_ci("USERPROFILE")
            .or_else(|| get_ci("HOME"))
            .map(PathBuf::from)
            .unwrap_or_else(crate::platform::home_dir)
    }
    #[cfg(not(windows))]
    {
        env.get("HOME")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(crate::platform::home_dir)
    }
}

/// Parses a `vX.Y.Z` node version folder name so the newest installed version wins.
fn semver_key(name: &str) -> Option<(u64, u64, u64)> {
    let trimmed = name.trim_start_matches('v');
    let mut parts = trimmed.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let patch = parts
        .next()
        .and_then(|s| s.split('-').next()?.parse().ok())
        .unwrap_or(0);
    Some((major, minor, patch))
}

#[cfg(not(windows))]
fn expand_tilde_dir(raw: &str, home: &Path) -> PathBuf {
    if raw == "~" {
        return home.to_path_buf();
    }
    if let Some(rest) = raw.strip_prefix("~/") {
        return home.join(rest);
    }
    PathBuf::from(raw)
}

#[cfg(not(windows))]
fn nvm_bin_dirs(home: &Path) -> Vec<PathBuf> {
    let versions_root = home.join(".nvm/versions/node");
    let Ok(entries) = std::fs::read_dir(&versions_root) else {
        return Vec::new();
    };
    let mut found: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_str()?.to_owned();
            let bin = e.path().join("bin");
            bin.is_dir().then_some((name, bin))
        })
        .collect();
    found.sort_by(|a, b| semver_key(&b.0).cmp(&semver_key(&a.0)).then(b.0.cmp(&a.0)));
    // Put `.nvm/alias/default` match first when present.
    if let Ok(default_raw) = std::fs::read_to_string(home.join(".nvm/alias/default")) {
        let wanted = default_raw.trim().trim_start_matches('v');
        if !wanted.is_empty() {
            if let Some(pos) = found.iter().position(|(name, _)| {
                let n = name.trim_start_matches('v');
                n == wanted || n.starts_with(&format!("{wanted}."))
            }) {
                let picked = found.remove(pos);
                found.insert(0, picked);
            }
        }
    }
    found.into_iter().map(|(_, bin)| bin).collect()
}

#[cfg(not(windows))]
fn fnm_bin_dirs(home: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for root in [
        home.join("Library/Application Support/fnm/node-versions"),
        home.join(".local/share/fnm/node-versions"),
        home.join(".fnm/node-versions"),
    ] {
        let Ok(entries) = std::fs::read_dir(&root) else {
            continue;
        };
        let mut vers: Vec<(String, PathBuf)> = entries
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_str()?.to_owned();
                let bin = e.path().join("installation/bin");
                bin.is_dir().then_some((name, bin))
            })
            .collect();
        vers.sort_by(|a, b| semver_key(&b.0).cmp(&semver_key(&a.0)).then(b.0.cmp(&a.0)));
        out.extend(vers.into_iter().map(|(_, bin)| bin));
    }
    out
}

/// Standard user and package-manager bin directories appended after the login shell PATH on macOS/Unix
/// so Finder/Dock launches, slow `.zshrc` timeouts, or lazy-loaded version managers never hide CLIs.
#[cfg(not(windows))]
fn unix_extra_bin_dirs(home: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let static_rel = [
        ".local/bin",
        ".agy/bin",
        ".antigravity/bin",
        ".antigravity/antigravity/bin",
        ".gemini/antigravity-cli/bin",
        "Library/Application Support/agy/bin",
        ".opencode/bin",
        ".claude/local/bin",
        ".claude/bin",
        ".claude/local",
        ".cursor/bin",
        ".local/share/uv/tools/bin",
        ".bun/bin",
        ".cargo/bin",
        ".volta/bin",
        ".asdf/shims",
        ".mise/shims",
        ".local/share/mise/shims",
        ".fnm/aliases/default/bin",
        "Library/Application Support/fnm/aliases/default/bin",
        ".local/share/fnm/aliases/default/bin",
        ".npm-global/bin",
        ".npm/bin",
        "Library/pnpm",
        ".local/share/pnpm",
        ".yarn/bin",
        "bin",
        ".bin",
    ];
    for rel in static_rel {
        let cand = home.join(rel);
        if cand.is_dir() {
            dirs.push(cand);
        }
    }
    dirs.extend(nvm_bin_dirs(home));
    dirs.extend(fnm_bin_dirs(home));
    for sys in [
        "/opt/homebrew/bin",
        "/opt/homebrew/sbin",
        "/usr/local/bin",
        "/opt/local/bin",
        "/usr/bin",
        "/bin",
    ] {
        dirs.push(PathBuf::from(sys));
    }
    dirs
}

#[cfg(not(windows))]
fn merge_unix_path(raw_path: &str, home: &Path) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut push_unique = |dir: PathBuf| {
        let s = dir.to_string_lossy().trim_end_matches('/').to_owned();
        let norm = if s.is_empty() { "/".to_owned() } else { s };
        if !out.iter().any(|existing| existing == &norm) {
            out.push(norm);
        }
    };
    for part in raw_path.split(':').map(str::trim).filter(|s| !s.is_empty()) {
        push_unique(expand_tilde_dir(part, home));
    }
    for extra in unix_extra_bin_dirs(home) {
        push_unique(extra);
    }
    out.join(":")
}

/// Expands `%VAR%` placeholders (as found in Windows Registry `REG_EXPAND_SZ` `Path` values)
/// case-insensitively against `env`, leaving unknown tokens intact.
#[cfg(any(windows, test))]
fn expand_windows_env_vars(raw: &str, env: &HashMap<String, String>) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('%') else {
            out.push('%');
            out.push_str(after);
            return out;
        };
        let key = &after[..end];
        if !key.is_empty() {
            if let Some((_, val)) = env.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)) {
                out.push_str(val);
            } else {
                out.push('%');
                out.push_str(key);
                out.push('%');
            }
        } else {
            out.push_str("%%");
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

#[cfg(windows)]
fn read_registry_path(
    hkey: windows_sys::Win32::System::Registry::HKEY,
    subkey: &str,
    env: &HashMap<String, String>,
) -> Option<String> {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, KEY_READ,
    };
    let subkey_w: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
    let value_w: Vec<u16> = "Path".encode_utf16().chain(std::iter::once(0)).collect();
    let mut key: HKEY = std::ptr::null_mut();
    // SAFETY: valid registry open for read-only Path lookup.
    if unsafe { RegOpenKeyExW(hkey, subkey_w.as_ptr(), 0, KEY_READ, &raw mut key) } != 0
        || key.is_null()
    {
        return None;
    }
    let mut bytes = 0u32;
    // SAFETY: querying byte size of Path value.
    let q = unsafe {
        RegQueryValueExW(
            key,
            value_w.as_ptr(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &raw mut bytes,
        )
    };
    let mut raw = None;
    if q == 0 && bytes > 0 {
        let mut buf = vec![0u16; (bytes as usize + 1) / 2];
        // SAFETY: `buf` has sufficient space for `bytes`.
        let r = unsafe {
            RegQueryValueExW(
                key,
                value_w.as_ptr(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &raw mut bytes,
            )
        };
        if r == 0 {
            let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            let text = String::from_utf16_lossy(&buf[..len]);
            raw = Some(expand_windows_env_vars(&text, env));
        }
    }
    // SAFETY: closing opened registry handle.
    unsafe {
        let _ = RegCloseKey(key);
    }
    raw
}

#[cfg(windows)]
fn windows_extra_bin_dirs(home: &Path, env: &HashMap<String, String>) -> Vec<PathBuf> {
    let get = |k: &str| {
        env.iter()
            .find(|(ek, _)| ek.eq_ignore_ascii_case(k))
            .map(|(_, v)| PathBuf::from(v))
    };
    let appdata = get("APPDATA").unwrap_or_else(|| home.join("AppData").join("Roaming"));
    let local = get("LOCALAPPDATA").unwrap_or_else(|| home.join("AppData").join("Local"));
    let prog_files = get("ProgramFiles").unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));
    let mut dirs = Vec::new();
    let candidates = [
        // Official Antigravity CLI (`agy`) Windows installer defaults to `%LOCALAPPDATA%\agy\bin`.
        local.join("agy").join("bin"),
        local.join("agy"),
        home.join(".local").join("bin"),
        home.join(".agy").join("bin"),
        home.join(".antigravity").join("bin"),
        home.join(".antigravity").join("antigravity").join("bin"),
        home.join(".gemini").join("antigravity-cli").join("bin"),
        home.join(".opencode").join("bin"),
        local.join("opencode").join("bin"),
        home.join(".claude").join("local").join("bin"),
        home.join(".claude").join("bin"),
        home.join(".claude").join("local"),
        local.join("claude").join("bin"),
        local.join("AnthropicClaude"),
        local.join("codex").join("bin"),
        home.join(".cursor").join("bin"),
        local
            .join("Programs")
            .join("cursor")
            .join("resources")
            .join("app")
            .join("bin"),
        appdata.join("npm"),
        local.join("pnpm"),
        home.join(".yarn").join("bin"),
        local.join("Yarn").join("bin"),
        home.join(".bun").join("bin"),
        home.join(".cargo").join("bin"),
        home.join(".volta").join("bin"),
        local.join("mise").join("shims"),
        home.join(".local").join("share").join("mise").join("shims"),
        home.join("scoop").join("shims"),
        local.join("Microsoft").join("WinGet").join("Links"),
        local.join("Microsoft").join("WindowsApps"),
        get("ProgramData")
            .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"))
            .join("chocolatey")
            .join("bin"),
        prog_files.join("nodejs"),
        local.join("Programs").join("nodejs"),
        local.join("Programs").join("Claude"),
        local.join("Programs").join("Antigravity").join("bin"),
        local.join("Programs").join("Antigravity"),
        home.join("bin"),
    ];
    for cand in candidates {
        if cand.is_dir() {
            dirs.push(cand);
        }
    }
    // Python user Scripts folders (`kimi`, `aider`, `uv`, etc.).
    for py_root in [
        appdata.join("Python"),
        local.join("Programs").join("Python"),
    ] {
        if let Ok(entries) = std::fs::read_dir(&py_root) {
            let mut scripts: Vec<(String, PathBuf)> = entries
                .flatten()
                .filter_map(|e| {
                    let name = e.file_name().to_str()?.to_owned();
                    let s = e.path().join("Scripts");
                    s.is_dir().then_some((name, s))
                })
                .collect();
            scripts.sort_by(|a, b| b.0.cmp(&a.0));
            dirs.extend(scripts.into_iter().map(|(_, p)| p));
        }
    }
    if let Some(sym) = get("NVM_SYMLINK").filter(|p| p.is_dir()) {
        dirs.push(sym);
    }
    let nvm_root = get("NVM_HOME").unwrap_or_else(|| appdata.join("nvm"));
    if let Ok(entries) = std::fs::read_dir(&nvm_root) {
        let mut vers: Vec<(String, PathBuf)> = entries
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_str()?.to_owned();
                let p = e.path();
                (p.is_dir() && semver_key(&name).is_some()).then_some((name, p))
            })
            .collect();
        vers.sort_by(|a, b| semver_key(&b.0).cmp(&semver_key(&a.0)).then(b.0.cmp(&a.0)));
        dirs.extend(vers.into_iter().map(|(_, p)| p));
    }
    for fnm_root in [
        appdata.join("fnm").join("node-versions"),
        local.join("fnm").join("node-versions"),
    ] {
        if let Ok(entries) = std::fs::read_dir(&fnm_root) {
            let mut vers: Vec<(String, PathBuf)> = entries
                .flatten()
                .filter_map(|e| {
                    let name = e.file_name().to_str()?.to_owned();
                    let p = e.path().join("installation");
                    p.is_dir().then_some((name, p))
                })
                .collect();
            vers.sort_by(|a, b| semver_key(&b.0).cmp(&semver_key(&a.0)).then(b.0.cmp(&a.0)));
            dirs.extend(vers.into_iter().map(|(_, p)| p));
        }
    }
    dirs
}

#[cfg(windows)]
fn merge_windows_path(process_path: &str, home: &Path, env: &HashMap<String, String>) -> String {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    let hkcu = read_registry_path(HKEY_CURRENT_USER, "Environment", env).unwrap_or_default();
    let hklm = read_registry_path(
        HKEY_LOCAL_MACHINE,
        r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment",
        env,
    )
    .unwrap_or_default();
    let mut out: Vec<String> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    let mut push_unique = |raw: &str| {
        let trimmed = raw.trim().trim_matches('"');
        if trimmed.is_empty() {
            return;
        }
        let norm = trimmed.trim_end_matches(['\\', '/']).to_ascii_lowercase();
        if !norm.is_empty() && !seen.iter().any(|it| it == &norm) {
            seen.push(norm);
            out.push(trimmed.to_owned());
        }
    };
    for source in [process_path, &hkcu, &hklm] {
        for seg in source.split(';') {
            push_unique(seg);
        }
    }
    for extra in windows_extra_bin_dirs(home, env) {
        push_unique(&extra.to_string_lossy());
    }
    out.join(";")
}

pub fn shell() -> String {
    #[cfg(windows)]
    {
        if let Some(pwsh) = find("pwsh") {
            return pwsh.to_string_lossy().into_owned();
        }
        if let Some(ps) = find("powershell") {
            return ps.to_string_lossy().into_owned();
        }
        std::env::var("COMSPEC").unwrap_or_else(|_| r"C:\Windows\System32\cmd.exe".into())
    }
    #[cfg(not(windows))]
    {
        std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into())
    }
}

#[cfg(not(windows))]
fn probe_shell(shell_bin: &str, flags: &str, timeout: Duration) -> Option<HashMap<String, String>> {
    let child = Command::new(shell_bin)
        .args([
            flags,
            &format!("printf {MARK}; /usr/bin/env -0; printf {MARK}"),
        ])
        .env("GUGUGAGA_READING_ENVIRONMENT", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let started = Instant::now();
    // A start-up file that waits for something must not keep the app waiting too.
    let late = |_: &Ended| started.elapsed() > timeout;
    let ended = finish::wait(child, usize::MAX, late).ok()?;
    ended.status?;
    let text = String::from_utf8_lossy(&ended.stdout);
    let inside = text.split(MARK).nth(1)?;
    let found: HashMap<String, String> = inside
        .split('\0')
        .filter_map(|entry| entry.split_once('='))
        .filter(|(name, _)| {
            !matches!(
                *name,
                "_" | "PWD" | "OLDPWD" | "SHLVL" | "GUGUGAGA_READING_ENVIRONMENT"
            )
        })
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect();
    found.contains_key("PATH").then_some(found)
}

#[cfg(not(windows))]
fn login_shell() -> Option<HashMap<String, String>> {
    let user_shell = shell();
    // 1. Try interactive login shell so `.zshrc` / `.bashrc` PATH exports are captured.
    if let Some(found) = probe_shell(&user_shell, "-ilc", SHELL_TIMEOUT) {
        return Some(found);
    }
    // 2. If interactive rc timed out (e.g. slow nvm/conda/p10k) or failed, fall back to a fast
    // non-interactive login shell to still pick up `.zprofile` / `.bash_profile` / `/etc/paths`.
    if let Some(found) = probe_shell(&user_shell, "-lc", FAST_SHELL_TIMEOUT) {
        return Some(found);
    }
    if user_shell != "/bin/zsh" && Path::new("/bin/zsh").is_file() {
        return probe_shell("/bin/zsh", "-lc", FAST_SHELL_TIMEOUT);
    }
    None
}

/// Where the user's shell would find `program`.
pub fn find(program: &str) -> Option<PathBuf> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let runs = |file: &Path| {
            file.metadata()
                .is_ok_and(|it| it.is_file() && it.permissions().mode() & 0o111 != 0)
        };
        if program.contains('/') {
            let env = environment();
            let home = home_from_env(&env);
            let direct = expand_tilde_dir(program, &home);
            return runs(&direct).then_some(direct);
        }
        let env = environment();
        let home = home_from_env(&env);
        env.get("PATH")?
            .split(':')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|folder| expand_tilde_dir(folder, &home).join(program))
            .find(|file| runs(file))
    }
    #[cfg(windows)]
    {
        // Only extensions that Windows `CreateProcess` / our `.cmd` launcher can actually execute.
        // Never match `.ps1`/`.js`/`.vbs` or extensionless Unix bash shims (e.g. npm's `claude`
        // file next to `claude.cmd`), which would cause false positives and OS error 193 on launch.
        const WIN_EXEC_EXTS: [&str; 4] = [".exe", ".cmd", ".bat", ".com"];
        let is_runnable = |file: &Path| {
            file.is_file()
                && file.extension().and_then(|e| e.to_str()).is_some_and(|e| {
                    matches!(
                        e.to_ascii_lowercase().as_str(),
                        "exe" | "cmd" | "bat" | "com"
                    )
                })
        };
        let p = Path::new(program);
        if p.components().count() > 1 {
            if is_runnable(p) {
                return Some(p.to_path_buf());
            }
            if p.extension().is_none() {
                for ext in ["exe", "cmd", "bat", "com"] {
                    let cand = p.with_extension(ext);
                    if cand.is_file() {
                        return Some(cand);
                    }
                }
            }
            return None;
        }
        let env = environment();
        let path_val = env.get("PATH")?;
        let has_ext = p.extension().is_some();
        for folder in std::env::split_paths(path_val) {
            if has_ext {
                let cand = folder.join(program);
                if is_runnable(&cand) {
                    return Some(cand);
                }
            } else {
                // Prefer native `.exe` before `.cmd`/`.bat`/`.com` shims in each PATH folder.
                for ext in WIN_EXEC_EXTS {
                    let cand = folder.join(format!("{program}{ext}"));
                    if cand.is_file() {
                        return Some(cand);
                    }
                }
            }
        }
        None
    }
}

/// Resolves an npm-generated `.cmd` wrapper (e.g. `claude.cmd`, `codex.cmd`) to `(node, script)`
/// so spawning bypasses `cmd.exe` quoting limits and flashing console windows.
#[cfg(windows)]
fn resolve_npm_cmd(cmd_path: &Path) -> Option<(PathBuf, PathBuf)> {
    let text = std::fs::read_to_string(cmd_path).ok()?;
    let dir = cmd_path.parent()?;
    for line in text.lines() {
        let trimmed = line.trim();
        if !trimmed.contains("%dp0%") && !trimmed.contains("%~dp0") {
            continue;
        }
        for token in trimmed.split('"') {
            if let Some(rel) = token
                .strip_prefix("%dp0%\\")
                .or_else(|| token.strip_prefix("%~dp0\\"))
            {
                let low = rel.to_ascii_lowercase();
                if low.ends_with(".js") || low.ends_with(".mjs") || low.ends_with(".cjs") {
                    let script = dir.join(rel);
                    if script.is_file() {
                        let node = dir
                            .join("node.exe")
                            .is_file()
                            .then(|| dir.join("node.exe"))
                            .or_else(|| find("node"))?;
                        return Some((node, script));
                    }
                }
            }
        }
    }
    None
}

pub fn command(program: &str) -> Command {
    let resolved = find(program).unwrap_or_else(|| program.into());
    #[cfg(windows)]
    let mut command = {
        let is_batch = resolved
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"));
        if is_batch {
            if let Some((node, script)) = resolve_npm_cmd(&resolved) {
                let mut c = Command::new(node);
                c.arg(script);
                c
            } else {
                Command::new(&resolved)
            }
        } else {
            Command::new(&resolved)
        }
    };
    #[cfg(not(windows))]
    let mut command = Command::new(resolved);
    command
        .env_clear()
        .envs(environment().iter())
        .stdin(Stdio::null());
    crate::platform::hide_console(&mut command);
    command
}

// ---- git ----

#[derive(Debug)]
pub struct GitError {
    pub code: Option<i32>,
    pub message: String,
    /// What it printed besides.
    pub printed: String,
}

impl From<GitError> for String {
    fn from(error: GitError) -> Self {
        error.message
    }
}

/// Commands that change nothing, whatever follows them.
const READS: [&str; 21] = [
    "blame",
    "cat-file",
    "check-attr",
    "check-ignore",
    "check-ref-format",
    "cherry",
    "describe",
    "diff",
    "diff-tree",
    "for-each-ref",
    "log",
    "ls-files",
    "ls-tree",
    "merge-base",
    "merge-tree",
    "name-rev",
    "rev-list",
    "rev-parse",
    "show",
    "show-ref",
    "status",
];
/// Commands that talk to a server.
const NETWORK: [&str; 5] = ["clone", "fetch", "ls-remote", "pull", "push"];
/// How long one that only reads may take. A disk that is gone would keep it for good.
const READING: Duration = Duration::from_secs(120);
/// A server that sends nothing for two minutes is gone. git keeps slow ones talking by itself.
const SILENCE: [(&str, &str); 2] = [
    ("GIT_HTTP_LOW_SPEED_LIMIT", "1"),
    ("GIT_HTTP_LOW_SPEED_TIME", "120"),
];
/// The same for ssh, which would not notice for hours.
const SSH: &str = "ssh -o ConnectTimeout=20 -o ServerAliveInterval=15 -o ServerAliveCountMax=4";

/// The command and what follows it, without the settings before it.
fn words<S: AsRef<OsStr>>(args: &[S]) -> Vec<String> {
    let mut words = args.iter().map(|it| it.as_ref().to_string_lossy());
    let mut found = Vec::new();
    while let Some(word) = words.next() {
        if matches!(&*word, "-c" | "-C") {
            words.next();
        } else if !word.starts_with('-') {
            found.push(word.into_owned());
            break;
        }
    }
    found.extend(words.map(std::borrow::Cow::into_owned));
    found
}

fn only_reads(words: &[String]) -> bool {
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    match words[..] {
        ["worktree", "list", ..] | ["remote"] | ["remote", "-v" | "get-url", ..] => true,
        ["config", "--get" | "--get-all" | "--get-regexp" | "--list", ..] => true,
        ["symbolic-ref", ref rest @ ..] => {
            let changes = |it: &&str| matches!(*it, "-d" | "--delete" | "-m");
            // A second name would be what the first one is set to.
            !rest.iter().any(changes) && rest.iter().filter(|it| !it.starts_with('-')).count() < 2
        }
        [command, ..] => READS.contains(&command),
        [] => false,
    }
}

/// Whether the user says themselves how git reaches servers over ssh.
fn has_own_ssh(folder: &Path) -> bool {
    let environment = environment();
    let named = ["GIT_SSH_COMMAND", "GIT_SSH"];
    named.iter().any(|it| environment.contains_key(*it))
        || git(folder, ["config", "--get", "core.sshCommand"]).is_ok()
}

/// git in a folder, which may be on another computer. Nobody is there to answer a prompt, and messages
/// are read by us.
pub fn git_command<S: AsRef<OsStr>>(
    folder: &Path,
    args: impl IntoIterator<Item = S>,
    reads: bool,
) -> Command {
    let args: Vec<S> = args.into_iter().collect();
    let mut settings = vec![
        ("GIT_TERMINAL_PROMPT", "0"),
        ("LC_ALL", "C.UTF-8"),
        ("LANGUAGE", "en"),
    ];
    if reads {
        // Without the index lock it never gets in the way of the user's own git.
        settings.push(("GIT_OPTIONAL_LOCKS", "0"));
    }
    let mut git = command("git");
    let own = environment();
    let silence = SILENCE.iter().filter(|it| !own.contains_key(it.0));
    git.current_dir(folder)
        .envs(settings)
        .envs(silence.copied());
    let talks = words(&args)
        .first()
        .is_some_and(|it| NETWORK.contains(&it.as_str()));
    if talks && !has_own_ssh(folder) {
        git.env("GIT_SSH_COMMAND", SSH);
    }
    git.args(args);
    git
}

/// Runs git to its end, or to the end of its time when it only reads.
fn run<S: AsRef<OsStr>>(
    folder: &Path,
    args: impl IntoIterator<Item = S>,
    reads: bool,
    input: Option<&[u8]>,
) -> Result<Vec<u8>, GitError> {
    let args: Vec<S> = args.into_iter().collect();
    let limited = reads || only_reads(&words(&args));
    let failed = |error: std::io::Error| GitError {
        code: None,
        message: format!("git could not be started: {error}"),
        printed: String::new(),
    };
    let mut git = git_command(folder, &args, reads);
    if input.is_some() {
        git.stdin(Stdio::piped());
    }
    git.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = git.spawn().map_err(failed)?;
    if let (Some(input), Some(mut stdin)) = (input, child.stdin.take()) {
        use std::io::Write;
        let input = input.to_owned();
        std::thread::spawn(move || stdin.write_all(&input));
    }
    let began = Instant::now();
    let late = |_: &Ended| limited && began.elapsed() > READING;
    let ended = finish::wait(child, usize::MAX, late);
    let ended = ended.map_err(failed)?;
    let Some(status) = ended.status else {
        return Err(GitError {
            code: None,
            message: "git timed out.".into(),
            printed: String::new(),
        });
    };
    if status.success() {
        return Ok(ended.stdout);
    }
    let error = String::from_utf8_lossy(&ended.stderr).trim().to_owned();
    let said = String::from_utf8_lossy(&ended.stdout).trim().to_owned();
    Err(GitError {
        code: status.code(),
        message: if error.is_empty() {
            said.clone()
        } else {
            error
        },
        printed: said,
    })
}

/// Runs git for its exact output.
pub fn git_bytes<S: AsRef<OsStr>>(
    folder: &Path,
    args: impl IntoIterator<Item = S>,
) -> Result<Vec<u8>, GitError> {
    run(folder, args, false, None)
}

/// Runs git for one trimmed text.
pub fn git<S: AsRef<OsStr>>(
    folder: &Path,
    args: impl IntoIterator<Item = S>,
) -> Result<String, GitError> {
    git_bytes(folder, args).map(|out| String::from_utf8_lossy(&out).trim().to_owned())
}

/// Reads without taking the index lock, so it never gets in the way of the user's own git.
pub fn git_read<S: AsRef<OsStr>>(
    folder: &Path,
    args: impl IntoIterator<Item = S>,
) -> Result<Vec<u8>, GitError> {
    run(folder, args, true, None)
}

pub fn git_with_input<S: AsRef<OsStr>>(
    folder: &Path,
    args: impl IntoIterator<Item = S>,
    input: &[u8],
) -> Result<Vec<u8>, GitError> {
    run(folder, args, false, Some(input))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Stopping one of these halfway could cost the user something.
    #[test]
    fn never_takes_a_change_for_reading() {
        let reads = |line: &str| only_reads(&words(&line.split(' ').collect::<Vec<_>>()));
        for line in [
            "commit -m status",
            "-c a.b=log commit",
            "worktree remove list",
            "remote add origin x",
            "config user.name --get",
            "symbolic-ref HEAD refs/heads/a",
            "symbolic-ref -d HEAD",
            "branch -d diff",
            "fetch --prune",
        ] {
            assert!(!reads(line), "{line}");
        }
        for line in ["-c a.b=c log -1", "worktree list", "symbolic-ref -q HEAD"] {
            assert!(reads(line), "{line}");
        }
    }

    #[test]
    fn expands_windows_registry_env_placeholders() {
        let mut env = HashMap::new();
        env.insert("USERPROFILE".into(), r"C:\Users\Leon".into());
        env.insert("AppData".into(), r"C:\Users\Leon\AppData\Roaming".into());
        assert_eq!(
            expand_windows_env_vars(r"%userprofile%\.local\bin;%APPDATA%\npm;%UNKNOWN%", &env),
            r"C:\Users\Leon\.local\bin;C:\Users\Leon\AppData\Roaming\npm;%UNKNOWN%"
        );
    }

    #[test]
    fn semver_orders_node_versions_newest_first() {
        assert!(semver_key("v24.13.1") > semver_key("v22.9.0"));
        assert!(semver_key("v22.9.0") > semver_key("v22.2.0"));
        assert!(semver_key("v20.0.0") > semver_key("v18.20.4-rc1"));
        assert_eq!(semver_key("not-a-version"), None);
    }

    #[cfg(not(windows))]
    #[test]
    fn merges_unix_path_with_tilde_expansion_user_bins_and_nvm_default() {
        let root =
            std::env::temp_dir().join(format!("gugugaga-path-test-{}", super::super::new_id()));
        std::fs::create_dir_all(root.join(".local/bin")).unwrap();
        std::fs::create_dir_all(root.join(".opencode/bin")).unwrap();
        std::fs::create_dir_all(root.join(".gemini/antigravity-cli/bin")).unwrap();
        std::fs::create_dir_all(root.join(".nvm/versions/node/v20.10.0/bin")).unwrap();
        std::fs::create_dir_all(root.join(".nvm/versions/node/v24.1.0/bin")).unwrap();
        std::fs::create_dir_all(root.join(".nvm/alias")).unwrap();
        std::fs::write(root.join(".nvm/alias/default"), "20\n").unwrap();

        let merged = merge_unix_path("~/custom/bin:/usr/bin:/usr/bin", &root);
        let parts: Vec<&str> = merged.split(':').collect();
        // Existing PATH entries stay first and expand `~`.
        assert_eq!(parts[0], root.join("custom/bin").to_string_lossy());
        assert_eq!(parts[1], "/usr/bin");
        // No duplicates.
        assert_eq!(parts.iter().filter(|&&p| p == "/usr/bin").count(), 1);
        // Standard user CLI bins discovered even when absent from raw PATH.
        assert!(parts.contains(&root.join(".local/bin").to_string_lossy().as_ref()));
        assert!(parts.contains(&root.join(".opencode/bin").to_string_lossy().as_ref()));
        assert!(parts.contains(
            &root
                .join(".gemini/antigravity-cli/bin")
                .to_string_lossy()
                .as_ref()
        ));
        // NVM default alias (v20) comes ahead of newer v24, and both are present.
        let p20 = parts
            .iter()
            .position(|&p| {
                p == root
                    .join(".nvm/versions/node/v20.10.0/bin")
                    .to_string_lossy()
            })
            .unwrap();
        let p24 = parts
            .iter()
            .position(|&p| {
                p == root
                    .join(".nvm/versions/node/v24.1.0/bin")
                    .to_string_lossy()
            })
            .unwrap();
        assert!(p20 < p24);

        let _ = std::fs::remove_dir_all(&root);
    }
}
