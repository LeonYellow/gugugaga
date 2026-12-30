//! Process-tree CPU & memory monitor for GuguGaga, its terminal host, agents, and children.

use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::path::Path;
#[cfg(unix)]
use std::process::{Command, Stdio};
#[cfg(unix)]
use std::time::{Duration, Instant};

#[cfg(unix)]
use super::finish;
use super::{now, Answer, Backend, Call, Reply};

#[cfg(unix)]
const PS_TIMEOUT: Duration = Duration::from_secs(5);
#[cfg(unix)]
const PS_CAP: usize = 4 << 20;

/// Known agent CLI binary names / tokens used to group active agent subprocesses.
const AGENT_NAMES: &[&str] = &[
    "claude",
    "codex",
    "gemini",
    "kimi",
    "opencode",
    "cursor-agent",
    "amp",
    "droid",
    "aider",
    "cline",
    "copilot",
    "qwen",
    "antigravity",
];

#[derive(Clone, Debug, PartialEq)]
struct ProcRow {
    pid: u32,
    ppid: u32,
    cpu: f64,
    rss_kb: u64,
    args: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Bucket {
    App,
    TerminalHost,
    Agents,
    Children,
}

impl Bucket {
    fn id(self) -> &'static str {
        match self {
            Self::App => "app",
            Self::TerminalHost => "terminal-host",
            Self::Agents => "agents",
            Self::Children => "children",
        }
    }

    fn killable(self) -> bool {
        matches!(self, Self::Agents | Self::Children)
    }
}

#[derive(Clone, Debug)]
struct ProcEntry {
    pid: u32,
    ppid: u32,
    name: String,
    command: String,
    cpu: f64,
    rss_kb: u64,
    bucket: Bucket,
}

pub fn answer(backend: &Backend, call: &Call) -> Option<Reply> {
    match call.channel.as_str() {
        "resources:snapshot" => {
            let own = backend.clone();
            Reply::later(move || snapshot(&own))
        }
        "resources:kill" => {
            let pid = call.arg(0)["pid"].as_u64().unwrap_or(0) as u32;
            let own = backend.clone();
            Reply::later(move || kill_child(&own, pid))
        }
        _ => None,
    }
}

#[cfg(unix)]
fn read_ps_output() -> Result<String, String> {
    let mut cmd = Command::new("/bin/ps");
    cmd.args(["-axo", "pid=,ppid=,pcpu=,rss=,args="])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // SAFETY: `setpgid(0, 0)` is async-signal-safe and isolates the ps child in its own group.
    unsafe {
        cmd.pre_exec(|| {
            libc::setpgid(0, 0);
            Ok(())
        });
    }
    let child = cmd.spawn().map_err(|e| format!("ps spawn failed: {e}"))?;
    let started = Instant::now();
    let ended = finish::wait(child, PS_CAP, |_| started.elapsed() > PS_TIMEOUT)
        .map_err(|e| format!("ps wait failed: {e}"))?;
    if ended.status.is_none() {
        return Err("ps timed out".into());
    }
    Ok(String::from_utf8_lossy(&ended.stdout).into_owned())
}

#[cfg(any(unix, test))]
fn parse_ps_output(text: &str) -> Vec<ProcRow> {
    let mut rows = Vec::new();
    for raw in text.lines() {
        let line = raw.trim_start();
        if line.is_empty() {
            continue;
        }
        let mut rest = line;
        let Some((pid_s, after)) = split_token(rest) else {
            continue;
        };
        rest = after;
        let Some((ppid_s, after)) = split_token(rest) else {
            continue;
        };
        rest = after;
        let Some((cpu_s, after)) = split_token(rest) else {
            continue;
        };
        rest = after;
        let Some((rss_s, after)) = split_token(rest) else {
            continue;
        };
        let args = after.trim().to_owned();
        let (Ok(pid), Ok(ppid), Ok(cpu), Ok(rss_kb)) = (
            pid_s.parse::<u32>(),
            ppid_s.parse::<u32>(),
            cpu_s.parse::<f64>(),
            rss_s.parse::<u64>(),
        ) else {
            continue;
        };
        rows.push(ProcRow {
            pid,
            ppid,
            cpu: if cpu.is_finite() && cpu >= 0.0 {
                cpu
            } else {
                0.0
            },
            rss_kb,
            args,
        });
    }
    rows
}

#[cfg(any(unix, test))]
fn split_token(text: &str) -> Option<(&str, &str)> {
    let trimmed = text.trim_start();
    if trimmed.is_empty() {
        return None;
    }
    match trimmed.find(char::is_whitespace) {
        Some(idx) => Some((&trimmed[..idx], trimmed[idx..].trim_start())),
        None => Some((trimmed, "")),
    }
}

/// Extracts a concise executable display name from a full `ps` `args` string.
fn short_command_name(args: &str) -> String {
    let trimmed = args.trim();
    if trimmed.is_empty() {
        return "process".into();
    }
    // macOS app bundle executable path often contains spaces (e.g. "/Applications/Foo Bar.app/Contents/MacOS/Foo").
    if let Some(pos) = trimmed.find(".app/Contents/MacOS/") {
        let after = &trimmed[pos + ".app/Contents/MacOS/".len()..];
        let name = after.split_whitespace().next().unwrap_or(after);
        if !name.is_empty() {
            return name.to_owned();
        }
    }
    let first = trimmed.split_whitespace().next().unwrap_or(trimmed);
    let base = Path::new(first)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(first)
        .trim_start_matches('-');
    if base.is_empty() {
        trimmed.to_owned()
    } else {
        base.to_owned()
    }
}

fn looks_like_agent(name: &str, args: &str) -> bool {
    let lower_name = name.to_ascii_lowercase();
    if AGENT_NAMES
        .iter()
        .any(|agent| lower_name == *agent || lower_name.starts_with(&format!("{agent}-")))
    {
        return true;
    }
    let lower_args = args.to_ascii_lowercase();
    for token in lower_args.split_whitespace().take(4) {
        let base = Path::new(token)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(token);
        if AGENT_NAMES
            .iter()
            .any(|agent| base == *agent || base == format!("@{agent}/cli"))
        {
            return true;
        }
    }
    false
}

fn build_tree(rows: &[ProcRow], app_pid: u32, terminal_socket: &str) -> Vec<ProcEntry> {
    let by_pid: HashMap<u32, &ProcRow> = rows.iter().map(|r| (r.pid, r)).collect();
    let mut children_map: HashMap<u32, Vec<u32>> = HashMap::new();
    for row in rows {
        if row.pid != row.ppid {
            children_map.entry(row.ppid).or_default().push(row.pid);
        }
    }

    // Locate our own independent terminal host process (`--terminals <socket>`).
    let terminal_hosts: Vec<u32> = rows
        .iter()
        .filter(|r| {
            r.pid != app_pid
                && r.args.contains(crate::terminals::ARGUMENT)
                && !terminal_socket.is_empty()
                && r.args.contains(terminal_socket)
        })
        .map(|r| r.pid)
        .collect();

    let mut visited: HashSet<u32> = HashSet::new();
    let mut entries = Vec::new();
    let mut queue: VecDeque<(u32, Option<Bucket>)> = VecDeque::new();

    if by_pid.contains_key(&app_pid) {
        queue.push_back((app_pid, Some(Bucket::App)));
        visited.insert(app_pid);
    }
    for host_pid in terminal_hosts {
        if visited.insert(host_pid) {
            queue.push_back((host_pid, Some(Bucket::TerminalHost)));
        }
    }

    while let Some((pid, forced_bucket)) = queue.pop_front() {
        let Some(row) = by_pid.get(&pid) else {
            continue;
        };
        let name = short_command_name(&row.args);
        // Skip our own transient `ps` invocation if it appeared in its own snapshot.
        if forced_bucket.is_none() && name == "ps" && row.args.contains("pid=,ppid=,pcpu=,rss=") {
            continue;
        }
        let bucket = forced_bucket.unwrap_or_else(|| {
            if looks_like_agent(&name, &row.args) {
                Bucket::Agents
            } else {
                Bucket::Children
            }
        });
        entries.push(ProcEntry {
            pid: row.pid,
            ppid: row.ppid,
            name,
            command: row.args.clone(),
            cpu: (row.cpu * 10.0).round() / 10.0,
            rss_kb: row.rss_kb,
            bucket,
        });
        if let Some(kids) = children_map.get(&pid) {
            for &kid in kids {
                if visited.insert(kid) {
                    queue.push_back((kid, None));
                }
            }
        }
    }

    entries
}

fn snapshot_from_entries(entries: &[ProcEntry]) -> Value {
    let total_rss_kb: u64 = entries.iter().map(|e| e.rss_kb).sum();
    let total_cpu: f64 = (entries.iter().map(|e| e.cpu).sum::<f64>() * 10.0).round() / 10.0;

    let buckets = [
        Bucket::App,
        Bucket::TerminalHost,
        Bucket::Agents,
        Bucket::Children,
    ];
    let groups: Vec<Value> = buckets
        .iter()
        .map(|&bucket| {
            let mut items: Vec<&ProcEntry> =
                entries.iter().filter(|e| e.bucket == bucket).collect();
            items.sort_by(|a, b| b.rss_kb.cmp(&a.rss_kb).then_with(|| a.pid.cmp(&b.pid)));
            let group_rss_kb: u64 = items.iter().map(|e| e.rss_kb).sum();
            let group_cpu: f64 = (items.iter().map(|e| e.cpu).sum::<f64>() * 10.0).round() / 10.0;
            let procs: Vec<Value> = items
                .into_iter()
                .map(|e| {
                    json!({
                        "pid": e.pid,
                        "ppid": e.ppid,
                        "name": e.name,
                        "command": e.command,
                        "cpu": e.cpu,
                        "rssKb": e.rss_kb,
                        "rssMb": ((e.rss_kb as f64 / 1024.0) * 10.0).round() / 10.0,
                        "killable": e.bucket.killable(),
                    })
                })
                .collect();
            json!({
                "id": bucket.id(),
                "count": procs.len(),
                "cpu": group_cpu,
                "rssKb": group_rss_kb,
                "rssMb": ((group_rss_kb as f64 / 1024.0) * 10.0).round() / 10.0,
                "processes": procs,
            })
        })
        .collect();

    json!({
        "at": now(),
        "totalProcesses": entries.len(),
        "totalCpu": total_cpu,
        "totalRssKb": total_rss_kb,
        "totalRssMb": ((total_rss_kb as f64 / 1024.0) * 10.0).round() / 10.0,
        "groups": groups,
    })
}

#[cfg(windows)]
fn read_windows_rows(app_pid: u32) -> Result<Vec<ProcRow>, String> {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    #[repr(C)]
    struct UnicodeString {
        length: u16,
        maximum_length: u16,
        buffer: *const u16,
    }

    #[link(name = "ntdll")]
    extern "system" {
        fn NtQueryInformationProcess(
            process_handle: HANDLE,
            process_information_class: u32,
            process_information: *mut u8,
            process_information_length: u32,
            return_length: *mut u32,
        ) -> i32;
    }

    fn query_cmdline(handle: HANDLE) -> Option<String> {
        const PROCESS_COMMAND_LINE_INFORMATION: u32 = 60;
        let mut needed: u32 = 0;
        let mut buf = vec![0u8; 4096];
        // SAFETY: `buf` is a writable buffer of `buf.len()` bytes for `NtQueryInformationProcess`.
        let status = unsafe {
            NtQueryInformationProcess(
                handle,
                PROCESS_COMMAND_LINE_INFORMATION,
                buf.as_mut_ptr(),
                buf.len() as u32,
                &raw mut needed,
            )
        };
        let status = if status != 0 && (needed as usize) > buf.len() && needed <= 65_536 {
            buf.resize(needed as usize, 0);
            // SAFETY: `buf` has been resized to `needed` bytes.
            unsafe {
                NtQueryInformationProcess(
                    handle,
                    PROCESS_COMMAND_LINE_INFORMATION,
                    buf.as_mut_ptr(),
                    buf.len() as u32,
                    &raw mut needed,
                )
            }
        } else {
            status
        };
        if status != 0 || buf.len() < std::mem::size_of::<UnicodeString>() {
            return None;
        }
        // SAFETY: `NtQueryInformationProcess` populates a `UNICODE_STRING` at the start of `buf`.
        let us = unsafe { &*(buf.as_ptr().cast::<UnicodeString>()) };
        if us.buffer.is_null() || us.length == 0 {
            return None;
        }
        let words = (us.length / 2) as usize;
        // SAFETY: `us.buffer` points inside `buf` with `words` UTF-16 code units.
        let slice = unsafe { std::slice::from_raw_parts(us.buffer, words) };
        Some(String::from_utf16_lossy(slice))
    }

    // SAFETY: `CreateToolhelp32Snapshot` returns a snapshot handle or `INVALID_HANDLE_VALUE`.
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snap == INVALID_HANDLE_VALUE {
        return Err("CreateToolhelp32Snapshot failed".into());
    }

    let mut raw: Vec<(u32, u32, String)> = Vec::new();
    // SAFETY: `PROCESSENTRY32W` is a plain Win32 C struct zero-initialized before setting `dwSize`.
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    // SAFETY: `entry.dwSize` is initialized and `snap` is valid.
    let mut ok = unsafe { Process32FirstW(snap, &raw mut entry) };
    while ok != 0 {
        let len = entry
            .szExeFile
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(entry.szExeFile.len());
        let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
        raw.push((entry.th32ProcessID, entry.th32ParentProcessID, name));
        // SAFETY: iterating valid snapshot handle.
        ok = unsafe { Process32NextW(snap, &raw mut entry) };
    }
    // SAFETY: closing valid snapshot handle.
    unsafe {
        CloseHandle(snap);
    }

    let own_exe = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|s| s.to_string_lossy().into_owned()))
        .unwrap_or_default()
        .to_ascii_lowercase();

    let mut children_map: HashMap<u32, Vec<u32>> = HashMap::new();
    for &(pid, ppid, _) in &raw {
        if pid != ppid {
            children_map.entry(ppid).or_default().push(pid);
        }
    }
    let mut relevant: HashSet<u32> = HashSet::new();
    let mut queue: VecDeque<u32> = VecDeque::new();
    queue.push_back(app_pid);
    relevant.insert(app_pid);
    for &(pid, _, ref name) in &raw {
        if !own_exe.is_empty() && name.eq_ignore_ascii_case(&own_exe) && relevant.insert(pid) {
            queue.push_back(pid);
        }
    }
    while let Some(pid) = queue.pop_front() {
        if let Some(kids) = children_map.get(&pid) {
            for &kid in kids {
                if relevant.insert(kid) {
                    queue.push_back(kid);
                }
            }
        }
    }

    let mut rows = Vec::with_capacity(relevant.len());
    for (pid, ppid, exe_name) in raw {
        if !relevant.contains(&pid) {
            continue;
        }
        let mut rss_kb = 0u64;
        let mut args = exe_name;
        // SAFETY: opening process handle for limited read-only queries and closing it immediately.
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if !handle.is_null() {
            // SAFETY: `PROCESS_MEMORY_COUNTERS` is a plain Win32 C struct zero-initialized before setting `cb`.
            let mut counters: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
            counters.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
            // SAFETY: `handle` is valid and `counters.cb` is set.
            if unsafe { K32GetProcessMemoryInfo(handle, &raw mut counters, counters.cb) } != 0 {
                rss_kb = (counters.WorkingSetSize as u64) / 1024;
            }
            if let Some(cmdline) = query_cmdline(handle).filter(|s| !s.trim().is_empty()) {
                args = cmdline;
            } else {
                let mut img = [0u16; 1024];
                let mut len = img.len() as u32;
                // SAFETY: `img` buffer holds `len` UTF-16 code units.
                if unsafe { QueryFullProcessImageNameW(handle, 0, img.as_mut_ptr(), &raw mut len) }
                    != 0
                    && len > 0
                {
                    args = String::from_utf16_lossy(&img[..len as usize]);
                }
            }
            // SAFETY: closing valid process handle.
            unsafe {
                CloseHandle(handle);
            }
        }
        rows.push(ProcRow {
            pid,
            ppid,
            cpu: 0.0,
            rss_kb,
            args,
        });
    }
    Ok(rows)
}

fn current_entries(backend: &Backend) -> Result<Vec<ProcEntry>, String> {
    let app_pid = std::process::id();
    #[cfg(unix)]
    let rows = {
        let raw = read_ps_output()?;
        parse_ps_output(&raw)
    };
    #[cfg(windows)]
    let rows = read_windows_rows(app_pid)?;
    #[cfg(not(any(unix, windows)))]
    let rows = Vec::new();
    let socket = crate::terminals::link::socket_path(&backend.data);
    let socket_str = socket.to_string_lossy();
    Ok(build_tree(&rows, app_pid, &socket_str))
}

fn snapshot(backend: &Backend) -> Answer {
    let entries = current_entries(backend)?;
    Ok(snapshot_from_entries(&entries))
}

fn validate_killable(entries: &[ProcEntry], pid: u32) -> Result<(), String> {
    if pid == 0 {
        return Err("invalid pid".into());
    }
    let Some(entry) = entries.iter().find(|e| e.pid == pid) else {
        return Err(format!("process {pid} is not a child of GuguGaga"));
    };
    if !entry.bucket.killable() {
        return Err(format!(
            "cannot terminate protected process {pid} ({})",
            entry.name
        ));
    }
    Ok(())
}

fn kill_child(backend: &Backend, pid: u32) -> Answer {
    let entries = current_entries(backend)?;
    validate_killable(&entries, pid)?;
    #[cfg(unix)]
    {
        // SAFETY: `pid` is verified to be a positive child PID belonging to GuguGaga's process tree.
        let rc = unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
        if rc != 0 {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() != Some(libc::ESRCH) {
                return Err(format!("failed to terminate PID {pid}: {err}"));
            }
        }
    }
    #[cfg(windows)]
    {
        crate::platform::kill_tree(pid, false);
    }
    Ok(json!({ "ok": true, "pid": pid }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ps_lines_with_spaces_in_paths() {
        let sample = "\
  100     1   2.5 102400 /Applications/GuguGaga.app/Contents/MacOS/gugugaga-app
  200   100   0.0  20480 /usr/local/bin/node /Users/me/My Project/mcp-server.js --stdio
  bad   row   here
";
        let rows = parse_ps_output(sample);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].pid, 100);
        assert_eq!(rows[0].ppid, 1);
        assert_eq!(rows[0].cpu, 2.5);
        assert_eq!(rows[0].rss_kb, 102400);
        assert_eq!(short_command_name(&rows[0].args), "gugugaga-app");
        assert_eq!(short_command_name(&rows[1].args), "node");
        assert!(rows[1].args.contains("My Project/mcp-server.js"));
    }

    #[test]
    fn walks_app_and_terminal_host_trees_and_classifies_groups() {
        let sock = "/tmp/gugugaga-a/terminals-1.sock";
        let rows = vec![
            ProcRow {
                pid: 100,
                ppid: 1,
                cpu: 4.2,
                rss_kb: 81_920,
                args: "/Applications/GuguGaga.app/Contents/MacOS/gugugaga-app".into(),
            },
            ProcRow {
                pid: 110,
                ppid: 100,
                cpu: 12.3,
                rss_kb: 40_960,
                args: "/opt/homebrew/bin/claude --print".into(),
            },
            ProcRow {
                pid: 120,
                ppid: 100,
                cpu: 1.1,
                rss_kb: 10_240,
                args: "node /path/to/mcp-server.js".into(),
            },
            ProcRow {
                pid: 200,
                ppid: 1,
                cpu: 0.4,
                rss_kb: 15_360,
                args: format!("/path/gugugaga-app --terminals {sock}"),
            },
            ProcRow {
                pid: 210,
                ppid: 200,
                cpu: 0.2,
                rss_kb: 5_120,
                args: "-zsh".into(),
            },
            ProcRow {
                pid: 220,
                ppid: 210,
                cpu: 8.5,
                rss_kb: 30_720,
                args: "/opt/homebrew/bin/codex app-server".into(),
            },
            // Unrelated process and another instance's terminal host must be ignored.
            ProcRow {
                pid: 999,
                ppid: 1,
                cpu: 50.0,
                rss_kb: 500_000,
                args: "/path/gugugaga-app --terminals /tmp/other/terminals-1.sock".into(),
            },
            ProcRow {
                pid: 1000,
                ppid: 999,
                cpu: 10.0,
                rss_kb: 50_000,
                args: "claude".into(),
            },
        ];

        let entries = build_tree(&rows, 100, sock);
        let pids: HashSet<u32> = entries.iter().map(|e| e.pid).collect();
        assert_eq!(pids, HashSet::from([100, 110, 120, 200, 210, 220]));

        let bucket_of = |pid: u32| entries.iter().find(|e| e.pid == pid).unwrap().bucket;
        assert_eq!(bucket_of(100), Bucket::App);
        assert_eq!(bucket_of(200), Bucket::TerminalHost);
        assert_eq!(bucket_of(110), Bucket::Agents);
        assert_eq!(bucket_of(220), Bucket::Agents);
        assert_eq!(bucket_of(120), Bucket::Children);
        assert_eq!(bucket_of(210), Bucket::Children);

        // Safety checks for kill_child.
        assert!(validate_killable(&entries, 100).is_err());
        assert!(validate_killable(&entries, 200).is_err());
        assert!(validate_killable(&entries, 999).is_err());
        assert!(validate_killable(&entries, 110).is_ok());
        assert!(validate_killable(&entries, 120).is_ok());
        assert!(validate_killable(&entries, 220).is_ok());

        let snap = snapshot_from_entries(&entries);
        assert_eq!(snap["totalProcesses"], 6);
        assert_eq!(snap["totalRssKb"], 184_320);
        assert_eq!(snap["totalRssMb"], 180.0);
    }
}
