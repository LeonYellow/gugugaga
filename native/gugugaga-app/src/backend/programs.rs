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
const SHELL_TIMEOUT: Duration = Duration::from_secs(5);
#[cfg(not(windows))]
const FAST_SHELL_TIMEOUT: Duration = Duration::from_secs(3);
const TOOLCHAIN_PROBE_TIMEOUT: Duration = Duration::from_millis(2000);
#[cfg(windows)]
const POWERSHELL_PROBE_TIMEOUT: Duration = Duration::from_millis(3500);
#[cfg(any(not(windows), test))]
const ENV_START_MARK: &str = "__GUGUGAGA_ENV_START__";
#[cfg(any(not(windows), test))]
const ENV_END_MARK: &str = "__GUGUGAGA_ENV_END__";
const MAX_PROBE_BYTES: usize = 4 * 1024 * 1024;

type Environment = Arc<HashMap<String, String>>;

static ENVIRONMENT: Mutex<Option<Environment>> = Mutex::new(None);
static HYDRATING: Mutex<()> = Mutex::new(());

/// The environment a login shell has. An app opened from the Dock starts with next to none of it.
pub fn environment() -> Environment {
    if let Some(env) = lock(&ENVIRONMENT).as_ref() {
        return Arc::clone(env);
    }
    let _hydrating = lock(&HYDRATING);
    if let Some(env) = lock(&ENVIRONMENT).as_ref() {
        return Arc::clone(env);
    }
    let fresh = Arc::new(read(false).0);
    *lock(&ENVIRONMENT) = Some(Arc::clone(&fresh));
    fresh
}

/// Asks the shell again, after the user installed something. False when it did not answer.
pub fn read_again() -> bool {
    let _hydrating = lock(&HYDRATING);
    let (environment, answered) = read(true);
    // Always store the freshly merged environment even if login shell timed out, so newly created
    // directories (like `~/.local/bin` or `%LOCALAPPDATA%\agy\bin`) are discovered immediately.
    *lock(&ENVIRONMENT) = Some(Arc::new(environment));
    answered
}

fn read(force_probes: bool) -> (HashMap<String, String>, bool) {
    let mut all: HashMap<String, String> = std::env::vars()
        // What this app was started with is its own business.
        .filter(|(name, _)| !name.starts_with("GUGUGAGA_"))
        .collect();
    let allow_subprocesses = force_probes || std::env::var_os("GUGUGAGA_TEST_CONTROL").is_none();
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
        // Normalize Windows `Path` key to `PATH` so all callers looking up `PATH` find it.
        let mut inherited_path = String::new();
        let path_keys: Vec<String> = all
            .keys()
            .filter(|k| k.eq_ignore_ascii_case("PATH"))
            .cloned()
            .collect();
        for k in path_keys {
            if let Some(v) = all.remove(&k) {
                if inherited_path.is_empty() {
                    inherited_path = v;
                }
            }
        }
        // Pull live Registry environment variables (`HKLM` then `HKCU`) so newly installed tools
        // that wrote `NVM_HOME`, `NVM_SYMLINK`, `FNM_DIR`, `PNPM_HOME`, `VOLTA_HOME`, `SCOOP`, etc.
        // are available for `%VAR%` expansion even when Explorer had a stale environment block.
        let hklm_vars = read_registry_env(
            HKEY_LOCAL_MACHINE,
            r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment",
        );
        let hkcu_vars = read_registry_env(HKEY_CURRENT_USER, "Environment");
        let mut hklm_raw_path = String::new();
        let mut hkcu_raw_path = String::new();
        let mut reg_inserted: Vec<String> = Vec::new();
        for (source, path_slot) in [
            (&hklm_vars, &mut hklm_raw_path),
            (&hkcu_vars, &mut hkcu_raw_path),
        ] {
            for (k, v) in source {
                if k.starts_with("GUGUGAGA_") {
                    continue;
                }
                if k.eq_ignore_ascii_case("PATH") {
                    path_slot.clone_from(v);
                    continue;
                }
                if let Some(existing) = all.keys().find(|ek| ek.eq_ignore_ascii_case(k)).cloned() {
                    // Prefer HKCU user variable updates only when inherited value was empty.
                    if all.get(&existing).is_some_and(String::is_empty) {
                        all.insert(existing.clone(), v.clone());
                        reg_inserted.push(existing);
                    }
                } else {
                    all.insert(k.clone(), v.clone());
                    reg_inserted.push(k.clone());
                }
            }
        }
        // Two expansion passes resolve nested `%VAR%` references (e.g. `PNPM_HOME=%LOCALAPPDATA%\pnpm`).
        for _ in 0..2 {
            let snap = all.clone();
            for k in &reg_inserted {
                if let Some(val) = all.get(k).cloned() {
                    if val.contains('%') {
                        all.insert(k.clone(), expand_windows_env_vars(&val, &snap));
                    }
                }
            }
        }
        let home = home_from_env(&all);
        let ps_path = if allow_subprocesses {
            probe_powershell_path(&home, &all).unwrap_or_default()
        } else {
            String::new()
        };
        let mut merged = merge_windows_path(
            &inherited_path,
            &hkcu_raw_path,
            &hklm_raw_path,
            &ps_path,
            &home,
            &all,
        );
        if allow_subprocesses {
            for extra in probe_toolchain_bin_dirs(&merged, &home, &all) {
                merged = append_windows_path_segment(&merged, &extra.to_string_lossy());
            }
        }
        all.insert("PATH".into(), merged);
        (all, true)
    }
    #[cfg(not(windows))]
    {
        let inherited_home = all.get("HOME").filter(|s| !s.is_empty()).cloned();
        let inherited_path = all.get("PATH").cloned().unwrap_or_default();
        let shell = login_shell();
        let answered = shell.is_some();
        if let Some(shell) = shell {
            all.extend(shell);
            if let Some(h) = inherited_home {
                all.insert("HOME".into(), h);
            }
        }
        let home = home_from_env(&all);
        if all.get("HOME").is_none_or(String::is_empty) && !home.as_os_str().is_empty() {
            all.insert("HOME".into(), home.to_string_lossy().into_owned());
        }
        let shell_path = all.get("PATH").map(String::as_str).unwrap_or_default();
        let combined_raw = if shell_path.is_empty() {
            inherited_path
        } else if inherited_path.is_empty() || shell_path == inherited_path {
            shell_path.to_owned()
        } else {
            format!("{shell_path}:{inherited_path}")
        };
        let mut merged = merge_unix_path(&combined_raw, &home, &all);
        if allow_subprocesses {
            for extra in probe_toolchain_bin_dirs(&merged, &home, &all) {
                merged = append_unix_path_segment(&merged, &extra, &home);
            }
        }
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

fn env_get_ci<'a>(env: &'a HashMap<String, String>, key: &str) -> Option<&'a str> {
    env.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v.as_str())
        .filter(|s| !s.trim().is_empty())
}

type SemverKey = (u64, u64, u64);

/// Parses a `vX.Y.Z` node version folder name so the newest installed version wins.
fn semver_key(name: &str) -> Option<SemverKey> {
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

fn expand_tilde_dir(raw: &str, home: &Path) -> PathBuf {
    if raw == "~" {
        return home.to_path_buf();
    }
    if let Some(rest) = raw.strip_prefix("~/") {
        return home.join(rest.trim_start_matches(['/', '\\']));
    }
    if let Some(rest) = raw.strip_prefix("~\\") {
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
    PathBuf::from(raw)
}

/// Extracts `key = value` from an `.npmrc` or pnpm `rc` config text.
fn parse_rc_value(text: &str, wanted_key: &str) -> Option<String> {
    let mut result = None;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        let Some((k, v)) = trimmed.split_once('=') else {
            continue;
        };
        if !k.trim().eq_ignore_ascii_case(wanted_key) {
            continue;
        }
        let mut val = v.trim();
        if (val.starts_with('"') && val.ends_with('"') && val.len() >= 2)
            || (val.starts_with('\'') && val.ends_with('\'') && val.len() >= 2)
        {
            val = &val[1..val.len() - 1];
        } else if let Some((before_comment, _)) = val.split_once(" #") {
            val = before_comment.trim();
        } else if let Some((before_comment, _)) = val.split_once(" ;") {
            val = before_comment.trim();
        }
        if !val.is_empty() {
            result = Some(val.to_owned());
        }
    }
    result
}

/// Expands `~`, `${HOME}`, `$HOME`, and `%VAR%` inside an `.npmrc` / pnpm `rc` directory value.
fn expand_rc_dir(raw: &str, home: &Path, env: &HashMap<String, String>) -> PathBuf {
    let home_s = home.to_string_lossy();
    let mut text = raw.replace("${HOME}", &home_s);
    if text == "$HOME" {
        text = home_s.into_owned();
    } else if let Some(rest) = text.strip_prefix("$HOME/") {
        text = format!("{home_s}/{rest}");
    } else if let Some(rest) = text.strip_prefix("$HOME\\") {
        text = format!("{home_s}\\{rest}");
    }
    if text.contains('%') {
        text = expand_windows_env_vars(&text, env);
    }
    expand_tilde_dir(&text, home)
}

/// Discovers custom global npm/pnpm bin directories configured via env vars or `.npmrc` / pnpm `rc`
/// files without spawning any child processes.
fn configured_pm_bin_dirs(
    home: &Path,
    env: &HashMap<String, String>,
    extra_npmrcs: &[PathBuf],
    windows: bool,
) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut push_npm_prefix = |prefix: PathBuf| {
        if windows {
            if prefix.is_dir() {
                dirs.push(prefix.clone());
            }
            let bin = prefix.join("bin");
            if bin.is_dir() {
                dirs.push(bin);
            }
        } else {
            let bin = prefix.join("bin");
            if bin.is_dir() {
                dirs.push(bin);
            }
        }
    };

    if let Some(env_prefix) = env_get_ci(env, "NPM_CONFIG_PREFIX") {
        push_npm_prefix(expand_rc_dir(env_prefix, home, env));
    }
    let mut npmrcs = Vec::new();
    if let Some(user_cfg) = env_get_ci(env, "NPM_CONFIG_USERCONFIG") {
        npmrcs.push(expand_rc_dir(user_cfg, home, env));
    }
    npmrcs.push(home.join(".npmrc"));
    if let Some(global_cfg) = env_get_ci(env, "NPM_CONFIG_GLOBALCONFIG") {
        npmrcs.push(expand_rc_dir(global_cfg, home, env));
    }
    npmrcs.extend_from_slice(extra_npmrcs);
    for rc in npmrcs {
        if let Ok(text) = std::fs::read_to_string(&rc) {
            if let Some(raw_prefix) = parse_rc_value(&text, "prefix") {
                push_npm_prefix(expand_rc_dir(&raw_prefix, home, env));
            }
        }
    }

    if let Some(pnpm_home) = env_get_ci(env, "PNPM_HOME") {
        let p = expand_rc_dir(pnpm_home, home, env);
        if p.is_dir() {
            dirs.push(p);
        }
    }
    let mut pnpm_rcs = vec![home.join(".config").join("pnpm").join("rc")];
    if windows {
        let local = env_get_ci(env, "LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData").join("Local"));
        pnpm_rcs.push(local.join("pnpm").join("config").join("rc"));
    } else {
        pnpm_rcs.push(home.join("Library/Preferences/pnpm/rc"));
    }
    for rc in pnpm_rcs {
        if let Ok(text) = std::fs::read_to_string(&rc) {
            if let Some(raw_bin) = parse_rc_value(&text, "global-bin-dir") {
                let p = expand_rc_dir(&raw_bin, home, env);
                if p.is_dir() {
                    dirs.push(p);
                }
            }
        }
    }
    dirs
}

/// Resolves multi-hop NVM alias files (e.g. `alias/default` -> `lts/*` -> `lts/jod` -> `v22.14.0`).
#[cfg(not(windows))]
fn resolve_nvm_default_alias(nvm_root: &Path) -> Option<String> {
    let alias_root = nvm_root.join("alias");
    let mut target = std::fs::read_to_string(alias_root.join("default"))
        .ok()?
        .trim()
        .to_owned();
    for _ in 0..6 {
        if target.is_empty() {
            return None;
        }
        let first_char = target.chars().next().unwrap_or_default();
        if first_char.is_ascii_digit()
            || (first_char == 'v' && target.chars().nth(1).is_some_and(|c| c.is_ascii_digit()))
        {
            return Some(target.trim_start_matches('v').to_owned());
        }
        if let Some(lts_name) = target.strip_prefix("lts/") {
            if lts_name == "*" {
                // Pick newest `alias/lts/*` entry alphabetically / by version target.
                let entries = std::fs::read_dir(alias_root.join("lts")).ok()?;
                let mut best: Option<(Option<SemverKey>, String)> = None;
                for entry in entries.flatten() {
                    if let Ok(val) = std::fs::read_to_string(entry.path()) {
                        let v = val.trim().to_owned();
                        if !v.is_empty() {
                            let key = semver_key(&v);
                            if best.as_ref().is_none_or(|(bk, bv)| (key, &v) > (*bk, bv)) {
                                best = Some((key, v));
                            }
                        }
                    }
                }
                target = best?.1;
                continue;
            }
            target = std::fs::read_to_string(alias_root.join("lts").join(lts_name))
                .ok()?
                .trim()
                .to_owned();
            continue;
        }
        let next = alias_root.join(&target);
        if let Ok(val) = std::fs::read_to_string(next) {
            target = val.trim().to_owned();
        } else {
            break;
        }
    }
    (!target.is_empty()).then(|| target.trim_start_matches('v').to_owned())
}

#[cfg(not(windows))]
fn nvm_bin_dirs(home: &Path, env: &HashMap<String, String>) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(nvm_dir) = env_get_ci(env, "NVM_DIR") {
        roots.push(expand_tilde_dir(nvm_dir, home));
    }
    roots.push(home.join(".nvm"));
    roots.push(home.join(".config/nvm"));

    let mut out = Vec::new();
    let mut seen_roots = Vec::new();
    for nvm_root in roots {
        if seen_roots.contains(&nvm_root) {
            continue;
        }
        seen_roots.push(nvm_root.clone());
        let versions_root = nvm_root.join("versions/node");
        let Ok(entries) = std::fs::read_dir(&versions_root) else {
            continue;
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
        if let Some(wanted) = resolve_nvm_default_alias(&nvm_root) {
            if let Some(pos) = found.iter().position(|(name, _)| {
                let n = name.trim_start_matches('v');
                n == wanted || n.starts_with(&format!("{wanted}."))
            }) {
                let picked = found.remove(pos);
                found.insert(0, picked);
            }
        }
        out.extend(found.into_iter().map(|(_, bin)| bin));
    }
    out
}

#[cfg(not(windows))]
fn fnm_bin_dirs(home: &Path, env: &HashMap<String, String>) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(fnm_dir) = env_get_ci(env, "FNM_DIR") {
        roots.push(expand_tilde_dir(fnm_dir, home));
    }
    if let Some(xdg) = env_get_ci(env, "XDG_DATA_HOME") {
        roots.push(expand_tilde_dir(xdg, home).join("fnm"));
    }
    roots.extend([
        home.join("Library/Application Support/fnm"),
        home.join(".local/share/fnm"),
        home.join(".fnm"),
    ]);
    let mut out = Vec::new();
    let mut seen = Vec::new();
    for base in roots {
        if seen.contains(&base) {
            continue;
        }
        seen.push(base.clone());
        let default_bin = base.join("aliases/default/bin");
        if default_bin.is_dir() {
            out.push(default_bin);
        }
        let Ok(entries) = std::fs::read_dir(base.join("node-versions")) else {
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

/// Reads `/etc/paths` and `/etc/paths.d/*` on macOS/Unix (matching `/usr/libexec/path_helper`)
/// so system and installer-registered paths (e.g. Homebrew, MacGPG, Cryptexes) are always present
/// even when login shell startup times out.
#[cfg(not(windows))]
fn unix_system_path_dirs() -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut read_file_lines = |file: &Path| {
        if let Ok(text) = std::fs::read_to_string(file) {
            for line in text.lines().map(str::trim).filter(|s| !s.is_empty()) {
                let p = PathBuf::from(line);
                if p.is_dir() {
                    out.push(p);
                }
            }
        }
    };
    read_file_lines(Path::new("/etc/paths"));
    if let Ok(entries) = std::fs::read_dir("/etc/paths.d") {
        let mut files: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        files.sort();
        for file in files {
            read_file_lines(&file);
        }
    }
    out
}

/// Companion app managed agent directories (`~/.mirasim/...`, `~/.zcode/...`) appended at the very
/// end of fallback PATH so users who installed agents inside those tools on other machines have them
/// detected automatically without shadowing native user/system installs.
fn companion_managed_bin_dirs(home: &Path, windows: bool) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mir = home.join(".mirasim");
    if mir.is_dir() {
        let bin = mir.join("bin");
        if bin.is_dir() {
            out.push(bin);
        }
        let npm_bin = if windows {
            mir.join("npm")
        } else {
            mir.join("npm/bin")
        };
        if npm_bin.is_dir() {
            out.push(npm_bin);
        }
        if let Ok(agents) = std::fs::read_dir(mir.join("agents")) {
            let mut entries: Vec<PathBuf> = agents.flatten().map(|e| e.path()).collect();
            entries.sort();
            for agent_dir in entries {
                let cur_bin = agent_dir.join("current").join("bin");
                if cur_bin.is_dir() {
                    out.push(cur_bin);
                }
                if windows {
                    let cur = agent_dir.join("current");
                    if cur.is_dir() {
                        out.push(cur);
                    }
                }
            }
        }
        if let Ok(nodes) = std::fs::read_dir(mir.join("runtime").join("node")) {
            let mut vers: Vec<(String, PathBuf)> = nodes
                .flatten()
                .filter_map(|e| {
                    let name = e.file_name().to_str()?.to_owned();
                    let p = if windows {
                        e.path()
                    } else {
                        e.path().join("bin")
                    };
                    p.is_dir().then_some((name, p))
                })
                .collect();
            vers.sort_by(|a, b| semver_key(&b.0).cmp(&semver_key(&a.0)).then(b.0.cmp(&a.0)));
            out.extend(vers.into_iter().map(|(_, p)| p));
        }
    }
    let zcode = home.join(".zcode");
    if zcode.is_dir() {
        for sub in [
            zcode
                .join("preinstalled-tools")
                .join("production")
                .join("bin"),
            zcode.join("bin"),
        ] {
            if sub.is_dir() {
                out.push(sub);
            }
        }
    }
    out
}

/// Standard user and package-manager bin directories appended after the login shell PATH on macOS/Unix
/// so Finder/Dock launches, slow `.zshrc` timeouts, or lazy-loaded version managers never hide CLIs.
#[cfg(not(windows))]
fn unix_extra_bin_dirs(home: &Path, env: &HashMap<String, String>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let push_if_dir = |dirs: &mut Vec<PathBuf>, p: PathBuf| {
        if p.is_dir() {
            dirs.push(p);
        }
    };
    for (var, sub) in [
        ("XDG_BIN_HOME", ""),
        ("VOLTA_HOME", "bin"),
        ("BUN_INSTALL", "bin"),
        ("CARGO_HOME", "bin"),
        ("KIMI_INSTALL_DIR", "bin"),
        ("GROK_BIN_DIR", ""),
        ("GROK_HOME", "bin"),
    ] {
        if let Some(val) = env_get_ci(env, var) {
            let base = expand_tilde_dir(val, home);
            push_if_dir(
                &mut dirs,
                if sub.is_empty() { base } else { base.join(sub) },
            );
        }
    }
    let extra_npmrcs = [
        PathBuf::from("/opt/homebrew/etc/npmrc"),
        PathBuf::from("/usr/local/etc/npmrc"),
    ];
    dirs.extend(configured_pm_bin_dirs(home, env, &extra_npmrcs, false));

    let static_rel = [
        ".local/bin",
        ".agy/bin",
        ".antigravity/bin",
        ".antigravity/antigravity/bin",
        ".gemini/antigravity-cli/bin",
        ".gemini/bin",
        "Library/Application Support/agy/bin",
        ".opencode/bin",
        ".claude/local/bin",
        ".claude/local/node_modules/.bin",
        ".claude/bin",
        ".claude/local",
        ".codex/bin",
        ".cursor/bin",
        ".qwen/bin",
        ".kimi-code/bin",
        ".kimi/bin",
        ".grok/bin",
        ".kilo/bin",
        ".kilocode/bin",
        ".mimocode/bin",
        ".minimax-code/bin",
        ".kiro/bin",
        ".hermes/bin",
        ".hermes/hermes-agent/venv/bin",
        ".amp/bin",
        ".goose/bin",
        ".droid/bin",
        ".factory/bin",
        ".vite-plus/bin",
        ".local/share/uv/tools/bin",
        ".bun/bin",
        ".cargo/bin",
        ".volta/bin",
        ".asdf/shims",
        ".asdf/bin",
        ".mise/shims",
        ".local/share/mise/shims",
        ".proto/shims",
        ".proto/bin",
        ".fnm/aliases/default/bin",
        "Library/Application Support/fnm/aliases/default/bin",
        ".local/share/fnm/aliases/default/bin",
        ".fnm/current/bin",
        ".npm-global/bin",
        ".npm-packages/bin",
        ".npm/bin",
        ".node_modules_global/bin",
        "Library/pnpm",
        ".local/share/pnpm",
        ".pnpm-global/bin",
        ".yarn/bin",
        ".config/yarn/global/node_modules/.bin",
        ".nix-profile/bin",
        "bin",
        ".bin",
    ];
    for rel in static_rel {
        push_if_dir(&mut dirs, home.join(rel));
    }
    // `uv tool install` individual tool virtualenvs (`~/.local/share/uv/tools/<tool>/bin`).
    for uv_root in [env_get_ci(env, "XDG_DATA_HOME")
        .map(|x| expand_tilde_dir(x, home).join("uv/tools"))
        .unwrap_or_else(|| home.join(".local/share/uv/tools"))]
    {
        if let Ok(entries) = std::fs::read_dir(&uv_root) {
            for e in entries.flatten() {
                push_if_dir(&mut dirs, e.path().join("bin"));
            }
        }
    }
    // `pip install --user` bin folders on macOS (`~/Library/Python/3.x/bin`).
    if let Ok(entries) = std::fs::read_dir(home.join("Library/Python")) {
        let mut py_bins: Vec<(String, PathBuf)> = entries
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_str()?.to_owned();
                let bin = e.path().join("bin");
                bin.is_dir().then_some((name, bin))
            })
            .collect();
        py_bins.sort_by(|a, b| b.0.cmp(&a.0));
        dirs.extend(py_bins.into_iter().map(|(_, p)| p));
    }
    dirs.extend(nvm_bin_dirs(home, env));
    dirs.extend(fnm_bin_dirs(home, env));
    // `mise` direct node installs fallback when shims weren't activated.
    if let Ok(entries) = std::fs::read_dir(home.join(".local/share/mise/installs/node")) {
        let mut vers: Vec<(String, PathBuf)> = entries
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_str()?.to_owned();
                let bin = e.path().join("bin");
                bin.is_dir().then_some((name, bin))
            })
            .collect();
        vers.sort_by(|a, b| semver_key(&b.0).cmp(&semver_key(&a.0)).then(b.0.cmp(&a.0)));
        dirs.extend(vers.into_iter().map(|(_, p)| p));
    }
    dirs.extend(unix_system_path_dirs());
    for sys in [
        "/opt/homebrew/bin",
        "/opt/homebrew/sbin",
        "/usr/local/bin",
        "/usr/local/sbin",
        "/opt/local/bin",
        "/nix/var/nix/profiles/default/bin",
        "/run/current-system/sw/bin",
        "/usr/bin",
        "/bin",
        "/usr/sbin",
        "/sbin",
    ] {
        dirs.push(PathBuf::from(sys));
    }
    // Official macOS Desktop App embedded CLI folders (`/Applications` & `~/Applications`) are
    // appended AFTER standalone/Homebrew/system CLI bins so user installs always take precedence
    // over bundled desktop-app copies (e.g. `Codex.app` / `ChatGPT.app`).
    for apps_root in [home.join("Applications"), PathBuf::from("/Applications")] {
        for sub in [
            "Antigravity.app/Contents/Resources/app/bin",
            "Codex.app/Contents/Resources/codex-cli/bin",
            "Codex.app/Contents/Resources",
            "ChatGPT.app/Contents/Resources/codex-cli/bin",
            "ChatGPT.app/Contents/Resources",
            "Cursor.app/Contents/Resources/app/bin",
            "Claude.app/Contents/Resources/app/bin",
            "Trae.app/Contents/Resources/app/bin",
            "Kiro.app/Contents/Resources/app/bin",
        ] {
            push_if_dir(&mut dirs, apps_root.join(sub));
        }
    }
    dirs.extend(companion_managed_bin_dirs(home, false));
    dirs
}

#[cfg(not(windows))]
fn normalize_unix_segment(dir: &Path) -> String {
    let s = dir.to_string_lossy().trim_end_matches('/').to_owned();
    if s.is_empty() {
        "/".to_owned()
    } else {
        s
    }
}

#[cfg(not(windows))]
fn append_unix_path_segment(current: &str, extra: &Path, home: &Path) -> String {
    let expanded = expand_tilde_dir(&extra.to_string_lossy(), home);
    let norm = normalize_unix_segment(&expanded);
    if current.split(':').any(|seg| seg == norm) {
        current.to_owned()
    } else if current.is_empty() {
        norm
    } else {
        format!("{current}:{norm}")
    }
}

#[cfg(not(windows))]
fn merge_unix_path(raw_path: &str, home: &Path, env: &HashMap<String, String>) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut push_unique = |dir: PathBuf| {
        let norm = normalize_unix_segment(&dir);
        if !out.iter().any(|existing| existing == &norm) {
            out.push(norm);
        }
    };
    for part in raw_path.split(':').map(str::trim).filter(|s| !s.is_empty()) {
        push_unique(expand_tilde_dir(part, home));
    }
    for extra in unix_extra_bin_dirs(home, env) {
        push_unique(extra);
    }
    out.join(":")
}

/// Expands `%VAR%` placeholders (as found in Windows Registry `REG_EXPAND_SZ` `Path` values)
/// case-insensitively against `env`, leaving unknown tokens and stray `%` characters intact.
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
        if key.is_empty() {
            out.push_str("%%");
            rest = &after[1..];
            continue;
        }
        // If `key` contains path separators or spaces, the opening `%` was a literal character
        // (e.g. `C:\my%20tools;%USERPROFILE%\bin`); advance past just the opening `%` so the next
        // `%VAR%` still has its opening `%`.
        let plausible_name = !key.contains([';', '\\', '/', ' ', '\t', '\r', '\n']);
        if !plausible_name {
            out.push('%');
            rest = after;
            continue;
        }
        if let Some((_, val)) = env.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)) {
            out.push_str(val);
        } else {
            out.push('%');
            out.push_str(key);
            out.push('%');
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

/// Enumerates all `REG_SZ` and `REG_EXPAND_SZ` values in a Windows Registry key.
#[cfg(windows)]
fn read_registry_env(
    hkey: windows_sys::Win32::System::Registry::HKEY,
    subkey: &str,
) -> Vec<(String, String)> {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegEnumValueW, RegOpenKeyExW, HKEY, KEY_READ, REG_EXPAND_SZ, REG_SZ,
    };
    let subkey_w: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
    let mut key: HKEY = std::ptr::null_mut();
    // SAFETY: read-only registry open with NUL-terminated UTF-16 subkey.
    if unsafe { RegOpenKeyExW(hkey, subkey_w.as_ptr(), 0, KEY_READ, &raw mut key) } != 0
        || key.is_null()
    {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut index = 0u32;
    let mut name_buf = vec![0u16; 512];
    let mut data_buf = vec![0u16; 16384];
    loop {
        let mut name_len = name_buf.len() as u32;
        let mut val_type = 0u32;
        let mut data_bytes = (data_buf.len() * 2) as u32;
        // SAFETY: `name_buf` and `data_buf` match the sizes passed in `name_len` and `data_bytes`.
        let rc = unsafe {
            RegEnumValueW(
                key,
                index,
                name_buf.as_mut_ptr(),
                &raw mut name_len,
                std::ptr::null(),
                &raw mut val_type,
                data_buf.as_mut_ptr().cast(),
                &raw mut data_bytes,
            )
        };
        if rc == 234 {
            // `ERROR_MORE_DATA`: grow buffers and retry the same index.
            if (name_len as usize) >= name_buf.len() && name_buf.len() < 16384 {
                name_buf.resize(name_buf.len() * 2, 0);
            }
            let needed_u16 = (data_bytes as usize) / 2 + 2;
            if needed_u16 > data_buf.len() && needed_u16 < 1024 * 1024 {
                data_buf.resize(needed_u16, 0);
            } else {
                index += 1;
            }
            continue;
        }
        if rc != 0 {
            break;
        }
        index += 1;
        if (val_type == REG_SZ || val_type == REG_EXPAND_SZ) && name_len > 0 && data_bytes > 0 {
            let name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
            let u16_count = (data_bytes as usize) / 2;
            let slice = &data_buf[..u16_count.min(data_buf.len())];
            let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
            let val = String::from_utf16_lossy(&slice[..end]);
            if !name.is_empty() {
                out.push((name, val));
            }
        }
    }
    // SAFETY: closing opened registry handle.
    unsafe {
        let _ = RegCloseKey(key);
    }
    out
}

/// Discovers MSIX-installed OpenAI Codex / ChatGPT Desktop embedded CLI directories via the
/// per-user AppModel package repository in HKCU (`C:\Program Files\WindowsApps` itself denies `read_dir`).
#[cfg(windows)]
fn windows_msix_codex_dirs() -> Vec<PathBuf> {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER,
        KEY_READ, REG_EXPAND_SZ, REG_SZ,
    };
    const REPO_KEY: &str = r"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\Repository\Packages";
    let repo_w: Vec<u16> = REPO_KEY.encode_utf16().chain(std::iter::once(0)).collect();
    let mut key: HKEY = std::ptr::null_mut();
    // SAFETY: opening AppModel Packages key read-only.
    if unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            repo_w.as_ptr(),
            0,
            KEY_READ,
            &raw mut key,
        )
    } != 0
        || key.is_null()
    {
        return Vec::new();
    }
    let mut dirs = Vec::new();
    let mut idx = 0u32;
    let mut name_buf = [0u16; 512];
    let root_value_w: Vec<u16> = "PackageRootFolder\0".encode_utf16().collect();
    loop {
        let mut name_len = name_buf.len() as u32;
        // SAFETY: `name_buf` is valid for `name_len` UTF-16 code units.
        let rc = unsafe {
            RegEnumKeyExW(
                key,
                idx,
                name_buf.as_mut_ptr(),
                &raw mut name_len,
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if rc != 0 {
            break;
        }
        idx += 1;
        let pkg_name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
        let low = pkg_name.to_ascii_lowercase();
        if !low.starts_with("openai.codex") && !low.starts_with("openai.chatgpt") {
            continue;
        }
        let pkg_w: Vec<u16> = pkg_name.encode_utf16().chain(std::iter::once(0)).collect();
        let mut sub: HKEY = std::ptr::null_mut();
        // SAFETY: opening package subkey read-only.
        if unsafe { RegOpenKeyExW(key, pkg_w.as_ptr(), 0, KEY_READ, &raw mut sub) } != 0
            || sub.is_null()
        {
            continue;
        }
        let mut val_type = 0u32;
        let mut bytes = 0u32;
        // SAFETY: querying `PackageRootFolder` byte length.
        let q = unsafe {
            RegQueryValueExW(
                sub,
                root_value_w.as_ptr(),
                std::ptr::null_mut(),
                &raw mut val_type,
                std::ptr::null_mut(),
                &raw mut bytes,
            )
        };
        if q == 0 && (val_type == REG_SZ || val_type == REG_EXPAND_SZ) && bytes > 0 {
            let mut buf = vec![0u16; (bytes as usize).div_ceil(2)];
            // SAFETY: `buf` is allocated to hold `bytes`.
            if unsafe {
                RegQueryValueExW(
                    sub,
                    root_value_w.as_ptr(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    buf.as_mut_ptr().cast(),
                    &raw mut bytes,
                )
            } == 0
            {
                let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                let pkg_root = PathBuf::from(String::from_utf16_lossy(&buf[..end]));
                for rel in [
                    r"app\resources\codex-cli\bin",
                    r"app\resources",
                    r"resources\codex-cli\bin",
                    r"resources",
                ] {
                    let cand = pkg_root.join(rel);
                    if cand.is_dir() {
                        dirs.push(cand);
                    }
                }
            }
        }
        // SAFETY: closing opened package subkey.
        unsafe {
            let _ = RegCloseKey(sub);
        }
    }
    // SAFETY: closing Packages root handle.
    unsafe {
        let _ = RegCloseKey(key);
    }
    dirs
}

/// Probes PowerShell `$PROFILE` for `$env:Path` additions (e.g. `fnm env`, `mise activate`, `conda`)
/// when the user has a PowerShell profile script on disk.
#[cfg(windows)]
fn probe_powershell_path(home: &Path, env: &HashMap<String, String>) -> Option<String> {
    let mut has_profile = false;
    let mut doc_roots = vec![home.join("Documents")];
    if let Some(one_drive) = env_get_ci(env, "OneDrive") {
        doc_roots.push(PathBuf::from(one_drive).join("Documents"));
    }
    for docs in doc_roots {
        for sub in [
            r"PowerShell\Microsoft.PowerShell_profile.ps1",
            r"PowerShell\profile.ps1",
            r"WindowsPowerShell\Microsoft.PowerShell_profile.ps1",
            r"WindowsPowerShell\profile.ps1",
        ] {
            if docs.join(sub).is_file() {
                has_profile = true;
                break;
            }
        }
    }
    if !has_profile {
        return None;
    }
    let prog_files = env_get_ci(env, "ProgramFiles")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));
    let sys_root = env_get_ci(env, "SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let pwsh7 = prog_files.join("PowerShell").join("7").join("pwsh.exe");
    let win_ps = sys_root
        .join("System32")
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe");
    let ps_bin = if pwsh7.is_file() {
        pwsh7
    } else if win_ps.is_file() {
        win_ps
    } else {
        return None;
    };
    let script = "[Console]::OutputEncoding=[System.Text.UTF8Encoding]::new($false); \
                  Write-Output ('__GUGUGAGA_' + 'PS_START__'); \
                  Write-Output $env:Path; \
                  Write-Output ('__GUGUGAGA_' + 'PS_END__')";
    let mut cmd = Command::new(ps_bin);
    cmd.args([
        "-NoLogo",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-Command",
        script,
    ])
    .env_clear()
    .envs(env.iter())
    .env("GUGUGAGA_READING_ENVIRONMENT", "1")
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null());
    crate::platform::own_group(&mut cmd);
    let child = cmd.spawn().ok()?;
    let started = Instant::now();
    let ended = finish::wait(child, MAX_PROBE_BYTES, |_| {
        started.elapsed() > POWERSHELL_PROBE_TIMEOUT
    })
    .ok()?;
    ended.status.filter(|s| s.success())?;
    let text = strip_ansi_codes(&String::from_utf8_lossy(&ended.stdout));
    let start = text.find("__GUGUGAGA_PS_START__")? + "__GUGUGAGA_PS_START__".len();
    let after = &text[start..];
    let end = after.find("__GUGUGAGA_PS_END__")?;
    let extracted = after[..end].trim();
    (!extracted.is_empty()).then(|| extracted.to_owned())
}

#[cfg(windows)]
fn windows_extra_bin_dirs(home: &Path, env: &HashMap<String, String>) -> Vec<PathBuf> {
    let get = |k: &str| env_get_ci(env, k).map(|v| expand_tilde_dir(v, home));
    let appdata = get("APPDATA").unwrap_or_else(|| home.join("AppData").join("Roaming"));
    let local = get("LOCALAPPDATA").unwrap_or_else(|| home.join("AppData").join("Local"));
    let prog_files = get("ProgramFiles").unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));
    let prog_files_x86 =
        get("ProgramFiles(x86)").unwrap_or_else(|| PathBuf::from(r"C:\Program Files (x86)"));
    let prog_data = get("ProgramData").unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));

    let mut dirs = Vec::new();
    let push_if_dir = |dirs: &mut Vec<PathBuf>, p: PathBuf| {
        if p.is_dir() {
            dirs.push(p);
        }
    };

    for (var, sub) in [
        ("VOLTA_HOME", "bin"),
        ("VOLTA_HOME", ""),
        ("BUN_INSTALL", "bin"),
        ("CARGO_HOME", "bin"),
        ("SCOOP", "shims"),
        ("SCOOP_GLOBAL", "shims"),
        ("KIMI_INSTALL_DIR", "bin"),
        ("GROK_BIN_DIR", ""),
        ("GROK_HOME", "bin"),
    ] {
        if let Some(base) = get(var) {
            push_if_dir(
                &mut dirs,
                if sub.is_empty() { base } else { base.join(sub) },
            );
        }
    }

    let extra_npmrcs = [
        appdata.join("npm").join("etc").join("npmrc"),
        prog_files.join("nodejs").join("etc").join("npmrc"),
        prog_files
            .join("nodejs")
            .join("node_modules")
            .join("npm")
            .join("npmrc"),
        local
            .join("Programs")
            .join("nodejs")
            .join("etc")
            .join("npmrc"),
    ];
    dirs.extend(configured_pm_bin_dirs(home, env, &extra_npmrcs, true));

    let candidates = [
        // Antigravity (`agy`) CLI & Desktop App locations
        local.join("agy").join("bin"),
        local.join("agy"),
        local
            .join("Programs")
            .join("Antigravity")
            .join("resources")
            .join("app")
            .join("bin"),
        local.join("Programs").join("Antigravity").join("bin"),
        local.join("Programs").join("Antigravity"),
        prog_files
            .join("Antigravity")
            .join("resources")
            .join("app")
            .join("bin"),
        prog_files.join("Antigravity").join("bin"),
        home.join(".local").join("bin"),
        home.join(".agy").join("bin"),
        home.join(".antigravity").join("bin"),
        home.join(".antigravity").join("antigravity").join("bin"),
        home.join(".gemini").join("antigravity-cli").join("bin"),
        home.join(".gemini").join("bin"),
        // OpenCode
        home.join(".opencode").join("bin"),
        local.join("opencode").join("bin"),
        local.join("Programs").join("opencode").join("bin"),
        // Claude Code & Claude Desktop
        home.join(".claude").join("local").join("bin"),
        home.join(".claude")
            .join("local")
            .join("node_modules")
            .join(".bin"),
        home.join(".claude").join("bin"),
        home.join(".claude").join("local"),
        local.join("Programs").join("claude-code").join("bin"),
        local
            .join("Programs")
            .join("Claude")
            .join("resources")
            .join("app")
            .join("bin"),
        local.join("Programs").join("Claude"),
        local.join("Claude").join("bin"),
        local.join("claude").join("bin"),
        local.join("AnthropicClaude"),
        // OpenAI Codex Desktop & CLI
        local
            .join("Programs")
            .join("OpenAI")
            .join("Codex")
            .join("bin"),
        local
            .join("Programs")
            .join("OpenAI")
            .join("Codex")
            .join("resources")
            .join("codex-cli")
            .join("bin"),
        local
            .join("Programs")
            .join("OpenAI")
            .join("Codex")
            .join("resources"),
        prog_files.join("OpenAI").join("Codex").join("bin"),
        local.join("codex").join("bin"),
        home.join(".codex").join("bin"),
        // Cursor, Qwen, Kimi, Grok, Kilo, MiMo, MiniMax, Kiro, Hermes, Trae
        home.join(".cursor").join("bin"),
        local
            .join("Programs")
            .join("cursor")
            .join("resources")
            .join("app")
            .join("bin"),
        prog_files
            .join("cursor")
            .join("resources")
            .join("app")
            .join("bin"),
        local.join("qwen-code").join("bin"),
        home.join(".qwen").join("bin"),
        home.join(".kimi-code").join("bin"),
        home.join(".kimi").join("bin"),
        local.join("kimi").join("bin"),
        home.join(".grok").join("bin"),
        home.join(".kilo").join("bin"),
        home.join(".kilocode").join("bin"),
        home.join(".mimocode").join("bin"),
        home.join(".minimax-code").join("bin"),
        home.join(".vite-plus").join("bin"),
        local.join("Kiro-Cli"),
        local
            .join("Programs")
            .join("Kiro")
            .join("resources")
            .join("app")
            .join("bin"),
        home.join(".kiro").join("bin"),
        home.join(".hermes").join("bin"),
        local
            .join("Programs")
            .join("Trae")
            .join("resources")
            .join("app")
            .join("bin"),
        // Package managers, shims & runtimes
        appdata.join("npm"),
        local.join("pnpm"),
        appdata.join("pnpm"),
        home.join(".yarn").join("bin"),
        local.join("Yarn").join("bin"),
        home.join(".bun").join("bin"),
        home.join(".cargo").join("bin"),
        home.join(".volta").join("bin"),
        local.join("Volta").join("bin"),
        prog_files.join("Volta"),
        local.join("mise").join("shims"),
        home.join(".local").join("share").join("mise").join("shims"),
        home.join("scoop").join("shims"),
        prog_data.join("scoop").join("shims"),
        home.join("scoop")
            .join("apps")
            .join("nodejs-lts")
            .join("current")
            .join("bin"),
        home.join("scoop")
            .join("apps")
            .join("nodejs-lts")
            .join("current"),
        home.join("scoop")
            .join("apps")
            .join("nodejs")
            .join("current")
            .join("bin"),
        home.join("scoop")
            .join("apps")
            .join("nodejs")
            .join("current"),
        home.join("scoop")
            .join("persist")
            .join("nodejs-lts")
            .join("bin"),
        home.join("scoop")
            .join("persist")
            .join("nodejs")
            .join("bin"),
        local.join("Microsoft").join("WinGet").join("Links"),
        prog_data.join("chocolatey").join("bin"),
        prog_files.join("nodejs"),
        prog_files_x86.join("nodejs"),
        local.join("Programs").join("nodejs"),
        prog_files.join("Git").join("cmd"),
        prog_files.join("Git").join("bin"),
        local.join("Programs").join("Git").join("cmd"),
        home.join("bin"),
    ];
    for cand in candidates {
        push_if_dir(&mut dirs, cand);
    }

    // MSIX OpenAI Codex / ChatGPT package directories (placed ahead of `Microsoft\WindowsApps`).
    dirs.extend(windows_msix_codex_dirs());
    push_if_dir(&mut dirs, local.join("Microsoft").join("WindowsApps"));

    // `uv` tool Scripts folders on Windows (`%APPDATA%\uv\tools\*\Scripts`).
    for uv_root in [
        appdata.join("uv").join("tools"),
        home.join(".local").join("share").join("uv").join("tools"),
    ] {
        if let Ok(entries) = std::fs::read_dir(&uv_root) {
            for e in entries.flatten() {
                push_if_dir(&mut dirs, e.path().join("Scripts"));
            }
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
    // `nvm-windows` (`NVM_SYMLINK`, `NVM_HOME`, `%APPDATA%\nvm`, `%LOCALAPPDATA%\nvm`, Scoop nvm)
    if let Some(sym) = get("NVM_SYMLINK").filter(|p| p.is_dir()) {
        dirs.push(sym);
    }
    let mut nvm_roots = Vec::new();
    if let Some(h) = get("NVM_HOME") {
        nvm_roots.push(h);
    }
    nvm_roots.extend([
        appdata.join("nvm"),
        local.join("nvm"),
        home.join("scoop")
            .join("apps")
            .join("nvm")
            .join("current")
            .join("nodejs"),
    ]);
    for nvm_root in nvm_roots {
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
    }
    // `fnm` on Windows (`aliases\default` directly holds `node.exe` & `*.cmd` without `\bin`!).
    let mut fnm_roots = Vec::new();
    if let Some(f) = get("FNM_DIR") {
        fnm_roots.push(f);
    }
    fnm_roots.extend([
        appdata.join("fnm"),
        local.join("fnm"),
        home.join(".fnm"),
        home.join(".local").join("share").join("fnm"),
        home.join("scoop").join("persist").join("fnm"),
    ]);
    for fnm_base in fnm_roots {
        push_if_dir(&mut dirs, fnm_base.join("aliases").join("default"));
        if let Ok(entries) = std::fs::read_dir(fnm_base.join("node-versions")) {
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
    // `mise` direct node installs on Windows
    if let Ok(entries) = std::fs::read_dir(local.join("mise").join("installs").join("node")) {
        let mut vers: Vec<(String, PathBuf)> = entries
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_str()?.to_owned();
                let p = e.path();
                p.is_dir().then_some((name, p))
            })
            .collect();
        vers.sort_by(|a, b| semver_key(&b.0).cmp(&semver_key(&a.0)).then(b.0.cmp(&a.0)));
        dirs.extend(vers.into_iter().map(|(_, p)| p));
    }
    dirs.extend(companion_managed_bin_dirs(home, true));
    dirs
}

#[cfg(windows)]
fn append_windows_path_segment(current: &str, raw: &str) -> String {
    let trimmed = raw.trim().trim_matches('"');
    if trimmed.is_empty() {
        return current.to_owned();
    }
    let norm = trimmed.trim_end_matches(['\\', '/']).to_ascii_lowercase();
    let exists = current.split(';').any(|seg| {
        seg.trim()
            .trim_matches('"')
            .trim_end_matches(['\\', '/'])
            .eq_ignore_ascii_case(&norm)
    });
    if exists {
        current.to_owned()
    } else if current.is_empty() {
        trimmed.to_owned()
    } else {
        format!("{current};{trimmed}")
    }
}

#[cfg(windows)]
fn merge_windows_path(
    process_path: &str,
    hkcu_raw: &str,
    hklm_raw: &str,
    ps_path: &str,
    home: &Path,
    env: &HashMap<String, String>,
) -> String {
    let proc_exp = expand_windows_env_vars(process_path, env);
    let hkcu = expand_windows_env_vars(hkcu_raw, env);
    let hklm = expand_windows_env_vars(hklm_raw, env);
    let ps_exp = expand_windows_env_vars(ps_path, env);
    let mut out: Vec<String> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    let mut push_unique = |raw: &str| {
        let trimmed = raw.trim().trim_matches('"');
        if trimmed.is_empty() {
            return;
        }
        let expanded = expand_tilde_dir(trimmed, home);
        let text = expanded.to_string_lossy();
        let norm = text.trim_end_matches(['\\', '/']).to_ascii_lowercase();
        if !norm.is_empty() && !seen.iter().any(|it| it == &norm) {
            seen.push(norm);
            out.push(text.into_owned());
        }
    };
    for source in [&proc_exp, &hkcu, &hklm, &ps_exp] {
        for seg in source.split(';') {
            push_unique(seg);
        }
    }
    for extra in windows_extra_bin_dirs(home, env) {
        push_unique(&extra.to_string_lossy());
    }
    out.join(";")
}

/// Runs `npm prefix -g` and `pnpm bin -g` with a tight timeout when those package managers are
/// available on `path_val`, catching non-standard global install roots (e.g. `D:\nodejs\node_global`).
fn probe_toolchain_bin_dirs(
    path_val: &str,
    home: &Path,
    env: &HashMap<String, String>,
) -> Vec<PathBuf> {
    let npm = find_in_path_str("npm", path_val, home);
    let pnpm = find_in_path_str("pnpm", path_val, home);
    if npm.is_none() && pnpm.is_none() {
        return Vec::new();
    }
    let run_probe = |bin: PathBuf, args: &[&str], append_unix_bin: bool| -> Option<PathBuf> {
        let mut cmd = build_raw_command(&bin, path_val, env);
        cmd.args(args)
            .env("NPM_CONFIG_UPDATE_NOTIFIER", "false")
            .env("NO_UPDATE_NOTIFIER", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        crate::platform::own_group(&mut cmd);
        let child = cmd.spawn().ok()?;
        let started = Instant::now();
        let ended = finish::wait(child, 64 * 1024, |_| {
            started.elapsed() > TOOLCHAIN_PROBE_TIMEOUT
        })
        .ok()?;
        ended.status.filter(|s| s.success())?;
        let raw = strip_ansi_codes(&String::from_utf8_lossy(&ended.stdout));
        let line = raw.lines().map(str::trim).rfind(|l| !l.is_empty())?;
        let base = expand_tilde_dir(line, home);
        let dir = if append_unix_bin && !cfg!(windows) {
            base.join("bin")
        } else {
            base
        };
        dir.is_dir().then_some(dir)
    };
    std::thread::scope(|scope| {
        let npm_job = npm.map(|b| scope.spawn(move || run_probe(b, &["prefix", "-g"], true)));
        let pnpm_job = pnpm.map(|b| scope.spawn(move || run_probe(b, &["bin", "-g"], false)));
        let mut out = Vec::new();
        if let Some(Some(dir)) = npm_job.and_then(|j| j.join().ok()) {
            out.push(dir);
        }
        if let Some(Some(dir)) = pnpm_job.and_then(|j| j.join().ok()) {
            out.push(dir);
        }
        out
    })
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
        std::env::var("SHELL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(crate::platform::user_login_shell)
            .unwrap_or_else(|| "/bin/zsh".into())
    }
}

/// Strips ANSI CSI (`\x1b[...`) and OSC (`\x1b]...`) escape sequences emitted by noisy shell prompts.
fn strip_ansi_codes(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0x1b {
            match bytes.get(i + 1).copied() {
                Some(b'[') => {
                    i += 2;
                    while i < bytes.len() {
                        let b = bytes[i];
                        i += 1;
                        if (0x40..=0x7e).contains(&b) {
                            break;
                        }
                    }
                    continue;
                }
                Some(b']') => {
                    i += 2;
                    while i < bytes.len() {
                        if bytes[i] == 0x07 {
                            i += 1;
                            break;
                        }
                        if bytes[i] == 0x1b && bytes.get(i + 1) == Some(&b'\\') {
                            i += 2;
                            break;
                        }
                        i += 1;
                    }
                    continue;
                }
                _ => {}
            }
        }
        if let Some(ch) = input[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

/// Parses `command env` output bounded by `ENV_START_MARK` and `ENV_END_MARK`, supporting multiline
/// values while ignoring `BASH_FUNC_*` exported shell functions and transient prompt variables.
#[cfg(any(not(windows), test))]
fn parse_shell_env_output(raw: &str) -> Option<HashMap<String, String>> {
    let cleaned = strip_ansi_codes(&raw.replace("\r\n", "\n"));
    let start_idx = cleaned.find(ENV_START_MARK)? + ENV_START_MARK.len();
    let after_start = &cleaned[start_idx..];
    let end_idx = after_start.find(ENV_END_MARK)?;
    let body = &after_start[..end_idx];

    let is_valid_env_name = |name: &str| {
        let mut chars = name.chars();
        chars
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
    };
    let is_ignored_key = |name: &str| {
        matches!(
            name,
            "_" | "PWD"
                | "OLDPWD"
                | "SHLVL"
                | "PS1"
                | "PS2"
                | "PROMPT"
                | "RPROMPT"
                | "TERM_SESSION_ID"
                | "GUGUGAGA_READING_ENVIRONMENT"
                | "DISABLE_AUTO_UPDATE"
                | "ZSH_TMUX_AUTOSTARTED"
                | "ZSH_TMUX_AUTOSTART"
        )
    };

    let mut found = HashMap::new();
    let mut current: Option<(String, String)> = None;
    let mut skip_multiline = false;
    let flush = |found: &mut HashMap<String, String>, cur: &mut Option<(String, String)>| {
        if let Some((k, v)) = cur.take() {
            if !is_ignored_key(&k) {
                found.insert(k, v);
            }
        }
    };

    for line in body.lines() {
        if skip_multiline {
            if line == "}" || line.ends_with(" }") {
                skip_multiline = false;
            }
            continue;
        }
        if let Some((lhs, rhs)) = line.split_once('=') {
            if is_valid_env_name(lhs) {
                flush(&mut found, &mut current);
                current = Some((lhs.to_owned(), rhs.to_owned()));
                continue;
            }
            if lhs.starts_with("BASH_FUNC_") && !lhs.contains(char::is_whitespace) {
                flush(&mut found, &mut current);
                skip_multiline = !rhs.trim_end().ends_with('}');
                continue;
            }
        }
        if let Some((_, val)) = &mut current {
            val.push('\n');
            val.push_str(line);
        }
    }
    flush(&mut found, &mut current);
    found.contains_key("PATH").then_some(found)
}

#[cfg(not(windows))]
fn probe_shell(shell_bin: &str, flags: &str, timeout: Duration) -> Option<HashMap<String, String>> {
    // Dynamic `%s` formatting ensures `set -x` trace lines never echo the literal marker string.
    // Uses POSIX `command env` instead of `/usr/bin/env -0` because BSD `env` on macOS 13–15
    // rejects `-0` (`env: illegal option -- 0`).
    let script = "printf '__GUGUGAGA_%s_START__\\n' ENV; command env; printf '\\n__GUGUGAGA_%s_END__\\n' ENV; exit 0";
    let shell_name = Path::new(shell_bin)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let mut cmd = Command::new(shell_bin);
    // Disable monitor mode (`+m`) for interactive zsh/bash probes so job control never attempts
    // `tcsetpgrp` and stops on `SIGTTOU` when invoked from a background process group.
    if matches!(shell_name, "zsh" | "bash") && flags.contains('i') {
        cmd.arg("+m");
    }
    cmd.args([flags, script])
        .env("GUGUGAGA_READING_ENVIRONMENT", "1")
        .env("DISABLE_AUTO_UPDATE", "true")
        .env("ZSH_TMUX_AUTOSTARTED", "true")
        .env("ZSH_TMUX_AUTOSTART", "false")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    crate::platform::detached_session(&mut cmd);
    let child = cmd.spawn().ok()?;
    let started = Instant::now();
    // A start-up file that waits for something must not keep the app waiting too.
    let late = |_: &Ended| started.elapsed() > timeout;
    let ended = finish::wait(child, MAX_PROBE_BYTES, late).ok()?;
    ended.status?;
    let text = String::from_utf8_lossy(&ended.stdout);
    parse_shell_env_output(&text)
}

#[cfg(not(windows))]
fn login_shell() -> Option<HashMap<String, String>> {
    let mut candidates: Vec<String> = Vec::new();
    let mut push_cand = |s: Option<String>| {
        if let Some(bin) = s.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty()) {
            if is_executable_file(Path::new(&bin)) && !candidates.contains(&bin) {
                candidates.push(bin);
            }
        }
    };
    push_cand(std::env::var("SHELL").ok());
    push_cand(crate::platform::user_login_shell());
    for fallback in ["/bin/zsh", "/bin/bash", "/bin/sh"] {
        push_cand(Some(fallback.into()));
    }

    for (idx, candidate) in candidates.iter().enumerate() {
        let name = Path::new(candidate)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        if idx == 0 {
            // 1. Primary user shell: try interactive login shell so `.zshrc`/`.bashrc` exports are
            // captured, then fall back to fast non-interactive login shell.
            if name != "sh" {
                if let Some(found) = probe_shell(candidate, "-ilc", SHELL_TIMEOUT) {
                    return Some(found);
                }
            }
            if let Some(found) = probe_shell(candidate, "-lc", FAST_SHELL_TIMEOUT) {
                return Some(found);
            }
        } else {
            // 2. Fallback shells (e.g. user's primary shell is Nushell/tcsh or broken): still
            // probe `/bin/zsh` interactively so standard macOS installer exports in `.zshrc` load.
            if name == "zsh" {
                if let Some(found) = probe_shell(candidate, "-ilc", FAST_SHELL_TIMEOUT) {
                    return Some(found);
                }
            }
            if let Some(found) = probe_shell(candidate, "-lc", Duration::from_secs(2)) {
                return Some(found);
            }
        }
    }
    None
}

#[cfg(windows)]
fn is_windows_apps_path(path: &Path) -> bool {
    let s = path.to_string_lossy().to_ascii_lowercase();
    s.contains(r"\microsoft\windowsapps\") || s.ends_with(r"\microsoft\windowsapps")
}

/// Checks whether a Windows `.exe` file has `IMAGE_SUBSYSTEM_WINDOWS_CUI` (3), filtering out GUI
/// apps and Microsoft Store stubs inside `WindowsApps`.
#[cfg(windows)]
fn is_windows_console_pe(path: &Path) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    let mut mz = [0u8; 64];
    if f.read_exact(&mut mz).is_err() || &mz[0..2] != b"MZ" {
        return false;
    }
    let pe_off = u32::from_le_bytes([mz[60], mz[61], mz[62], mz[63]]) as u64;
    if pe_off > 16 * 1024 * 1024 || f.seek(SeekFrom::Start(pe_off)).is_err() {
        return false;
    }
    let mut hdr = [0u8; 96];
    if f.read_exact(&mut hdr).is_err() || &hdr[0..4] != b"PE\0\0" {
        return false;
    }
    // Optional header starts at offset 24; `Subsystem` is at offset 68 within Optional Header (24 + 68 = 92).
    let magic = u16::from_le_bytes([hdr[24], hdr[25]]);
    if magic != 0x10b && magic != 0x20b {
        return false;
    }
    let subsystem = u16::from_le_bytes([hdr[92], hdr[93]]);
    subsystem == 3 // IMAGE_SUBSYSTEM_WINDOWS_CUI
}

/// Resolves a Windows `AppExecLink` (`IO_REPARSE_TAG_APPEXECLINK = 0x8000001B`) or symlink inside
/// `%LOCALAPPDATA%\Microsoft\WindowsApps` to its underlying target executable path.
#[cfg(windows)]
fn resolve_windows_app_alias(path: &Path) -> Option<PathBuf> {
    if let Ok(target) = std::fs::read_link(path) {
        return Some(target);
    }
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    #[link(name = "kernel32")]
    extern "system" {
        fn DeviceIoControl(
            hdevice: HANDLE,
            dwiocontrolcode: u32,
            lpinbuffer: *const core::ffi::c_void,
            ninbuffersize: u32,
            lpoutbuffer: *mut core::ffi::c_void,
            noutbuffersize: u32,
            lpbytesreturned: *mut u32,
            lpoverlapped: *mut core::ffi::c_void,
        ) -> i32;
    }
    const FSCTL_GET_REPARSE_POINT: u32 = 0x0009_00A8;
    const IO_REPARSE_TAG_APPEXECLINK: u32 = 0x8000_001B;

    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: opening reparse point with `dwDesiredAccess = 0` to query reparse buffer only.
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS,
            std::ptr::null_mut(),
        )
    };
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return None;
    }
    let mut buf = vec![0u8; 16384];
    let mut returned = 0u32;
    // SAFETY: `buf` is 16 KB writable memory and `handle` is an open reparse-point handle.
    let ok = unsafe {
        DeviceIoControl(
            handle,
            FSCTL_GET_REPARSE_POINT,
            std::ptr::null(),
            0,
            buf.as_mut_ptr().cast(),
            buf.len() as u32,
            &raw mut returned,
            std::ptr::null_mut(),
        )
    };
    // SAFETY: closing opened file handle.
    unsafe {
        let _ = CloseHandle(handle);
    }
    if ok == 0 || (returned as usize) < 16 {
        return None;
    }
    let tag = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
    if tag != IO_REPARSE_TAG_APPEXECLINK {
        return None;
    }
    let version = u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]);
    if version != 3 {
        return None;
    }
    // Payload after 12-byte header (`ReparseTag`, `ReparseDataLength`, `Reserved`, `Version`):
    // 3 NUL-terminated UTF-16LE strings: [PackageID, EntryPoint, TargetExePath].
    let payload = &buf[12..(returned as usize).min(buf.len())];
    let u16s: Vec<u16> = payload
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&c| u16::from_le_bytes(c))
        .collect();
    let mut strings = u16s.split(|&c| c == 0);
    let _pkg = strings.next()?;
    let _entry = strings.next()?;
    let target_u16 = strings.next().filter(|s| !s.is_empty())?;
    Some(PathBuf::from(String::from_utf16_lossy(target_u16)))
}

/// Whether `path` is an existing executable program on this platform (including valid Windows
/// Store CLI execution aliases while rejecting Store stub redirectors and non-executable shims).
pub fn is_executable_file(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .is_ok_and(|it| it.is_file() && it.permissions().mode() & 0o111 != 0)
    }
    #[cfg(windows)]
    {
        // Only extensions that Windows `CreateProcess` / our `.cmd` launcher can actually execute.
        // Never match `.ps1`/`.js`/`.vbs` or extensionless Unix bash shims (e.g. npm's `claude`
        // file next to `claude.cmd`), which would cause false positives and OS error 193 on launch.
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            return false;
        };
        let ext_low = ext.to_ascii_lowercase();
        if !matches!(ext_low.as_str(), "exe" | "cmd" | "bat" | "com") {
            return false;
        }
        if is_windows_apps_path(path) {
            if std::fs::symlink_metadata(path).is_err() {
                return false;
            }
            if let Some(target) = resolve_windows_app_alias(path) {
                let target_name = target
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                if target_name == "appinstallerpythonredirector.exe" {
                    return false;
                }
                if !target.is_file() {
                    return false;
                }
                return ext_low != "exe" || is_windows_console_pe(&target);
            }
            return path.is_file() && (ext_low != "exe" || is_windows_console_pe(path));
        }
        path.is_file()
    }
    #[cfg(not(any(unix, windows)))]
    {
        path.is_file()
    }
}

/// Whether `path` points to an embedded desktop-app CLI fallback (such as `ChatGPT.app` /
/// `Codex.app` on macOS or `WindowsApps\OpenAI.Codex...` on Windows).
pub fn is_desktop_app_cli(path: &Path) -> bool {
    let norm = path
        .to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase();
    norm.contains(".app/contents/resources/")
        || norm.contains("windowsapps/openai.codex")
        || norm.contains("windowsapps/openai.chatgpt")
}

/// Detects orphaned Unix shell shims (e.g. `/usr/local/bin/codex` created by `ChatGPT.app`) whose
/// sole `exec "/abs/path/..."` target no longer exists on disk, so PATH scanning continues to a
/// working installation instead of failing at spawn time with `ENOENT`.
#[cfg(unix)]
fn is_broken_shell_wrapper(path: &Path) -> bool {
    let Ok(meta) = path.metadata() else {
        return false;
    };
    if !meta.is_file() || meta.len() == 0 || meta.len() > 4096 {
        return false;
    }
    let Ok(bytes) = std::fs::read(path) else {
        return false;
    };
    if !bytes.starts_with(b"#!") {
        return false;
    }
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return false;
    };
    let mut exec_targets: Vec<&str> = Vec::new();
    for line in text.lines().skip(1) {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some(rest) = trimmed.strip_prefix("exec ") else {
            continue;
        };
        let rest = rest.trim_start();
        let target = if let Some(after) = rest.strip_prefix('"') {
            after.split('"').next().unwrap_or_default()
        } else if let Some(after) = rest.strip_prefix('\'') {
            after.split('\'').next().unwrap_or_default()
        } else {
            rest.split_whitespace().next().unwrap_or_default()
        };
        if target.starts_with('/') && !target.contains(['$', '`', '*', '?']) && !target.is_empty() {
            exec_targets.push(target);
        }
    }
    exec_targets.len() == 1 && !is_executable_file(Path::new(exec_targets[0]))
}

fn find_in_path_str(program: &str, path_val: &str, home: &Path) -> Option<PathBuf> {
    #[cfg(unix)]
    {
        if program.contains('/') || program.starts_with('~') {
            let direct = expand_tilde_dir(program, home);
            return (is_executable_file(&direct) && !is_broken_shell_wrapper(&direct))
                .then_some(direct);
        }
        path_val
            .split(':')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|folder| expand_tilde_dir(folder, home).join(program))
            .find(|file| is_executable_file(file) && !is_broken_shell_wrapper(file))
    }
    #[cfg(windows)]
    {
        const WIN_EXEC_EXTS: [&str; 4] = [".exe", ".cmd", ".bat", ".com"];
        let expanded = expand_tilde_dir(program, home);
        let p = expanded.as_path();
        if p.components().count() > 1 || program.contains(['/', '\\']) {
            if is_executable_file(p) {
                return Some(p.to_path_buf());
            }
            if p.extension().is_none() {
                for ext in ["exe", "cmd", "bat", "com"] {
                    let cand = p.with_extension(ext);
                    if is_executable_file(&cand) {
                        return Some(cand);
                    }
                }
            }
            return None;
        }
        let has_ext = p.extension().is_some();
        for folder in std::env::split_paths(path_val) {
            if folder.as_os_str().is_empty() {
                continue;
            }
            let folder = expand_tilde_dir(&folder.to_string_lossy(), home);
            if has_ext {
                let cand = folder.join(program);
                if is_executable_file(&cand) {
                    return Some(cand);
                }
            } else {
                // Prefer native `.exe` before `.cmd`/`.bat`/`.com` shims in each PATH folder.
                for ext in WIN_EXEC_EXTS {
                    let cand = folder.join(format!("{program}{ext}"));
                    if is_executable_file(&cand) {
                        return Some(cand);
                    }
                }
            }
        }
        None
    }
}

/// Where the user's shell would find `program`.
pub fn find(program: &str) -> Option<PathBuf> {
    let env = environment();
    let home = home_from_env(&env);
    let path_val = env.get("PATH").map(String::as_str)?;
    find_in_path_str(program, path_val, &home)
}

/// Extracts `(script_path, optional_node_path)` from an npm/pnpm/yarn/rebased `.cmd` wrapper text.
#[cfg(any(windows, test))]
fn parse_cmd_shim_text(text: &str, dir: &Path) -> Option<(PathBuf, Option<String>)> {
    let dir_str = dir.to_string_lossy();
    let mut vars: HashMap<String, String> = HashMap::new();
    let expand_dp0 = |raw: &str, vars: &HashMap<String, String>| -> String {
        let mut s = raw
            .replace("%~dp0\\", &format!("{dir_str}\\"))
            .replace("%~dp0/", &format!("{dir_str}/"))
            .replace("%~dp0", &dir_str)
            .replace("%dp0%\\", &format!("{dir_str}\\"))
            .replace("%dp0%/", &format!("{dir_str}/"))
            .replace("%dp0%", &dir_str);
        if s.contains('%') && !vars.is_empty() {
            s = expand_windows_env_vars(&s, vars);
        }
        s
    };

    for line in text.lines() {
        let mut t = line.trim();
        if let Some(rest) = t.strip_prefix('@') {
            t = rest.trim_start();
        }
        if t.get(..4).is_some_and(|p| p.eq_ignore_ascii_case("set ")) {
            let mut assign = t[4..].trim();
            if assign.starts_with('"') && assign.ends_with('"') && assign.len() >= 2 {
                assign = &assign[1..assign.len() - 1];
            }
            if let Some((k, v)) = assign.split_once('=') {
                let key = k.trim();
                let val = v.trim().trim_matches('"');
                if !key.is_empty() && !key.eq_ignore_ascii_case("dp0") {
                    let expanded = expand_dp0(val, &vars);
                    vars.insert(key.to_owned(), expanded);
                }
            }
        }
    }

    let node_path = vars
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("NODE_PATH"))
        .map(|(_, v)| v.clone())
        .filter(|v| !v.is_empty());

    let resolve_candidate = |token: &str| -> Option<PathBuf> {
        let cleaned = token.trim().trim_matches('"');
        if cleaned.is_empty() {
            return None;
        }
        let expanded = expand_dp0(cleaned, &vars);
        let low = expanded.to_ascii_lowercase();
        if !(low.ends_with(".js") || low.ends_with(".mjs") || low.ends_with(".cjs")) {
            return None;
        }
        let p = Path::new(&expanded);
        let cand = if p.is_absolute() || expanded.contains(':') || expanded.starts_with('/') {
            p.to_path_buf()
        } else {
            dir.join(p)
        };
        Some(cand)
    };

    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty()
            || trimmed.starts_with("::")
            || trimmed
                .get(..4)
                .is_some_and(|p| p.eq_ignore_ascii_case("rem "))
        {
            continue;
        }
        let parts: Vec<&str> = trimmed.split('"').collect();
        for (idx, tok) in parts.iter().enumerate() {
            // Odd indices are quoted strings `"..."`.
            if idx % 2 == 1 {
                if let Some(script) = resolve_candidate(tok) {
                    if script.is_file() {
                        return Some((script, node_path));
                    }
                }
            }
        }
        for tok in trimmed.split_whitespace() {
            if let Some(script) = resolve_candidate(tok) {
                if script.is_file() {
                    return Some((script, node_path));
                }
            }
        }
    }
    None
}

/// Resolves an npm/pnpm/yarn `.cmd` wrapper (e.g. `claude.cmd`, `codex.cmd`) to
/// `(node, script, optional_node_path)` so spawning bypasses `cmd.exe` quoting limits and flashing
/// console windows.
#[cfg(windows)]
fn resolve_npm_cmd(
    cmd_path: &Path,
    path_val: &str,
    home: &Path,
) -> Option<(PathBuf, PathBuf, Option<String>)> {
    let text = std::fs::read_to_string(cmd_path).ok()?;
    let dir = cmd_path.parent()?;
    let (script, node_path) = parse_cmd_shim_text(&text, dir)?;
    let node = dir
        .join("node.exe")
        .is_file()
        .then(|| dir.join("node.exe"))
        .or_else(|| {
            dir.parent()
                .map(|p| p.join("node.exe"))
                .filter(|p| p.is_file())
        })
        .or_else(|| find_in_path_str("node", path_val, home))?;
    Some((node, script, node_path))
}

fn is_system_bin_dir(dir: &Path) -> bool {
    #[cfg(windows)]
    {
        let low = dir
            .to_string_lossy()
            .trim_end_matches(['\\', '/'])
            .to_ascii_lowercase();
        matches!(
            low.as_str(),
            r"c:\windows\system32" | r"c:\windows" | r"c:\windows\syswow64"
        )
    }
    #[cfg(not(windows))]
    {
        matches!(
            dir.to_str(),
            Some("/usr/bin" | "/bin" | "/usr/sbin" | "/sbin")
        )
    }
}

/// Prepends `resolved`'s parent directory to `path_val` (unless it is a core OS system directory)
/// so scripts with `#!/usr/bin/env node` and companion tools always find their paired runtime.
fn path_with_sibling_dir(resolved: &Path, path_val: &str) -> Option<String> {
    let parent = resolved.parent().filter(|p| !p.as_os_str().is_empty())?;
    if !parent.is_absolute() || is_system_bin_dir(parent) {
        return None;
    }
    #[cfg(windows)]
    {
        let p_str = parent.to_string_lossy();
        let p_norm = p_str.trim_end_matches(['\\', '/']).to_ascii_lowercase();
        let first_matches = path_val.split(';').next().is_some_and(|first| {
            first
                .trim()
                .trim_matches('"')
                .trim_end_matches(['\\', '/'])
                .eq_ignore_ascii_case(&p_norm)
        });
        if first_matches {
            None
        } else if path_val.is_empty() {
            Some(p_str.into_owned())
        } else {
            Some(format!("{p_str};{path_val}"))
        }
    }
    #[cfg(not(windows))]
    {
        let norm = normalize_unix_segment(parent);
        if path_val.split(':').next() == Some(norm.as_str()) {
            None
        } else if path_val.is_empty() {
            Some(norm)
        } else {
            Some(format!("{norm}:{path_val}"))
        }
    }
}

fn build_raw_command(resolved: &Path, path_val: &str, env: &HashMap<String, String>) -> Command {
    #[cfg(windows)]
    let (mut command, extra_node_path) = {
        let home = home_from_env(env);
        let is_batch = resolved
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"));
        if is_batch {
            if let Some((node, script, node_path)) = resolve_npm_cmd(resolved, path_val, &home) {
                let mut c = Command::new(node);
                c.arg(script);
                (c, node_path)
            } else {
                (Command::new(resolved), None)
            }
        } else {
            (Command::new(resolved), None)
        }
    };
    #[cfg(not(windows))]
    let mut command = Command::new(resolved);
    command.env_clear().envs(env.iter()).stdin(Stdio::null());
    if let Some(paired_path) = path_with_sibling_dir(resolved, path_val) {
        command.env("PATH", paired_path);
    }
    #[cfg(windows)]
    if let Some(np) = extra_node_path {
        if !env.keys().any(|k| k.eq_ignore_ascii_case("NODE_PATH")) {
            command.env("NODE_PATH", np);
        }
    }
    crate::platform::hide_console(&mut command);
    command
}

pub fn command(program: &str) -> Command {
    let env = environment();
    let home = home_from_env(&env);
    let path_val = env.get("PATH").map(String::as_str).unwrap_or_default();
    let resolved = find_in_path_str(program, path_val, &home)
        .unwrap_or_else(|| expand_tilde_dir(program, &home));
    build_raw_command(&resolved, path_val, &env)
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

/// Returns a fast-path `git` command using inherited env + standard system `git` paths when the
/// login shell environment has not finished hydrating yet, avoiding startup blocking on read-only
/// git probes.
fn fast_local_git() -> Option<(Command, HashMap<String, String>)> {
    if lock(&ENVIRONMENT).is_some() {
        return None;
    }
    let inherited: HashMap<String, String> = std::env::vars()
        .filter(|(name, _)| !name.starts_with("GUGUGAGA_"))
        .collect();
    let home = home_from_env(&inherited);
    let path_val = env_get_ci(&inherited, "PATH").unwrap_or_default();
    let resolved = find_in_path_str("git", path_val, &home).or_else(|| {
        #[cfg(not(windows))]
        {
            [
                "/opt/homebrew/bin/git",
                "/usr/local/bin/git",
                "/usr/bin/git",
            ]
            .into_iter()
            .map(PathBuf::from)
            .find(|p| is_executable_file(p))
        }
        #[cfg(windows)]
        {
            None
        }
    })?;
    let cmd = build_raw_command(&resolved, path_val, &inherited);
    Some((cmd, inherited))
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
    let parsed_words = words(&args);
    let talks = parsed_words
        .first()
        .is_some_and(|it| NETWORK.contains(&it.as_str()));
    let is_read = reads || only_reads(&parsed_words);
    let (mut git, env_has_silence): (Command, Vec<(&str, &str)>) = if is_read && !talks {
        if let Some((cmd, env)) = fast_local_git() {
            let silence = SILENCE
                .iter()
                .filter(|it| !env.contains_key(it.0))
                .copied()
                .collect();
            (cmd, silence)
        } else {
            let own = environment();
            let silence = SILENCE
                .iter()
                .filter(|it| !own.contains_key(it.0))
                .copied()
                .collect();
            (command("git"), silence)
        }
    } else {
        let own = environment();
        let silence = SILENCE
            .iter()
            .filter(|it| !own.contains_key(it.0))
            .copied()
            .collect();
        (command("git"), silence)
    };
    git.current_dir(folder).envs(settings).envs(env_has_silence);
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
        env.insert("USERPROFILE".into(), r"C:\Users\Demo".into());
        env.insert("AppData".into(), r"C:\Users\Demo\AppData\Roaming".into());
        assert_eq!(
            expand_windows_env_vars(r"%userprofile%\.local\bin;%APPDATA%\npm;%UNKNOWN%", &env),
            r"C:\Users\Demo\.local\bin;C:\Users\Demo\AppData\Roaming\npm;%UNKNOWN%"
        );
        // An unmatched literal `%` earlier in PATH must not swallow the opening `%` of `%USERPROFILE%`.
        assert_eq!(
            expand_windows_env_vars(
                r"C:\my%20tools;%USERPROFILE%\.local\bin;%%;%APPDATA%\npm",
                &env
            ),
            r"C:\my%20tools;C:\Users\Demo\.local\bin;%%;C:\Users\Demo\AppData\Roaming\npm"
        );
    }

    #[test]
    fn parses_posix_shell_env_with_ansi_multiline_and_bash_func() {
        let raw = concat!(
            "\x1b[32mWelcome to zsh!\x1b[0m\r\n",
            "+printf '__GUGUGAGA_%s_START__\\n' ENV\r\n",
            "__GUGUGAGA_ENV_START__\n",
            "PATH=/opt/homebrew/bin:/usr/bin:/bin\n",
            "BASH_FUNC_myfn%%=() {  echo hi\n",
            "  echo bye\n",
            "}\n",
            "MULTI_LINE=first line\n",
            "second line\n",
            "NPM_CONFIG_PREFIX=/Users/demo/.npm-global\n",
            "PWD=/tmp\n",
            "__GUGUGAGA_ENV_END__\n"
        );
        let parsed = parse_shell_env_output(raw).unwrap();
        assert_eq!(parsed["PATH"], "/opt/homebrew/bin:/usr/bin:/bin");
        assert_eq!(parsed["MULTI_LINE"], "first line\nsecond line");
        assert_eq!(parsed["NPM_CONFIG_PREFIX"], "/Users/demo/.npm-global");
        assert!(!parsed.contains_key("PWD"));
        assert!(!parsed.keys().any(|k| k.starts_with("BASH_FUNC_")));
    }

    #[test]
    fn parses_npmrc_and_cmd_shims_across_package_managers() {
        let root =
            std::env::temp_dir().join(format!("gugugaga-shim-test-{}", super::super::new_id()));
        let npm_custom = root.join("node_global");
        std::fs::create_dir_all(npm_custom.join("bin")).unwrap();
        std::fs::write(
            root.join(".npmrc"),
            "# comment\nprefix = \"~/node_global\"\n",
        )
        .unwrap();
        let env = HashMap::new();
        let unix_pm = configured_pm_bin_dirs(&root, &env, &[], false);
        assert_eq!(unix_pm, vec![npm_custom.join("bin")]);
        let win_pm = configured_pm_bin_dirs(&root, &env, &[], true);
        assert!(win_pm.contains(&npm_custom));

        let script = root.join("node_modules/@anthropic-ai/claude-code/cli.js");
        std::fs::create_dir_all(script.parent().unwrap()).unwrap();
        std::fs::write(&script, "console.log('ok')\n").unwrap();
        let pnpm_cmd = concat!(
            "@SETLOCAL\r\n",
            "@SET \"NODE_PATH=%~dp0\\node_modules\\.pnpm\\node_modules\"\r\n",
            "\"%~dp0\\node.exe\"  \"%~dp0/node_modules/@anthropic-ai/claude-code/cli.js\" %*\r\n"
        );
        let (resolved_script, node_path) = parse_cmd_shim_text(pnpm_cmd, &root).unwrap();
        assert_eq!(resolved_script, script);
        assert!(node_path
            .unwrap()
            .ends_with("node_modules\\.pnpm\\node_modules"));

        let _ = std::fs::remove_dir_all(&root);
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
        std::fs::create_dir_all(root.join(".mirasim/bin")).unwrap();
        std::fs::create_dir_all(root.join(".nvm/versions/node/v20.10.0/bin")).unwrap();
        std::fs::create_dir_all(root.join(".nvm/versions/node/v24.1.0/bin")).unwrap();
        std::fs::create_dir_all(root.join(".nvm/alias/lts")).unwrap();
        // Multi-hop alias chain `default` -> `lts/*` -> `20` must still pick `v20.10.0` first!
        std::fs::write(root.join(".nvm/alias/default"), "lts/*\n").unwrap();
        std::fs::write(root.join(".nvm/alias/lts/iron"), "20\n").unwrap();

        let env = HashMap::new();
        let merged = merge_unix_path("~/custom/bin:/usr/bin:/usr/bin", &root, &env);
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
        assert!(parts.contains(&root.join(".mirasim/bin").to_string_lossy().as_ref()));
        // NVM default alias (v20 via `lts/*`) comes ahead of newer v24, and both are present.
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

    #[cfg(unix)]
    #[test]
    fn skips_broken_desktop_app_wrapper_shims_in_path() {
        use std::os::unix::fs::PermissionsExt;
        let root =
            std::env::temp_dir().join(format!("gugugaga-shim-skip-{}", super::super::new_id()));
        let first_dir = root.join("first");
        let second_dir = root.join("second");
        std::fs::create_dir_all(&first_dir).unwrap();
        std::fs::create_dir_all(&second_dir).unwrap();

        let broken_shim = first_dir.join("codex");
        std::fs::write(
            &broken_shim,
            "#!/bin/sh\nexec \"/Applications/ChatGPT.app/Contents/Resources/codex-cli/bin/codex-does-not-exist\" \"$@\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&broken_shim, std::fs::Permissions::from_mode(0o755)).unwrap();

        let working = second_dir.join("codex");
        std::fs::write(&working, "#!/bin/sh\necho ok\n").unwrap();
        std::fs::set_permissions(&working, std::fs::Permissions::from_mode(0o755)).unwrap();

        let path_val = format!("{}:{}", first_dir.display(), second_dir.display());
        assert_eq!(find_in_path_str("codex", &path_val, &root), Some(working));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(not(windows))]
    #[test]
    fn interactive_shell_probe_completes_without_sigttou_hang() {
        let shell = if Path::new("/bin/zsh").is_file() {
            "/bin/zsh"
        } else {
            "/bin/sh"
        };
        let flags = if shell.ends_with("zsh") {
            "-ilc"
        } else {
            "-lc"
        };
        let started = Instant::now();
        let env = probe_shell(shell, flags, Duration::from_secs(4));
        let elapsed = started.elapsed();
        assert!(
            env.is_some_and(|e| e.contains_key("PATH")),
            "probe_shell({shell}, {flags}) should return PATH (took {elapsed:?})"
        );
        assert!(
            elapsed < Duration::from_secs(3),
            "probe_shell hung too long: {elapsed:?}"
        );
    }
}
