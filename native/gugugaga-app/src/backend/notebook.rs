//! Jupyter notebook kernel bridge and Python environment management RPC handlers.

use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::{finish, Backend, Call, Reply};
use crate::host::lock;

const BRIDGE_SCRIPT: &str = include_str!("kernel-bridge.py");
const KERNEL_OUTPUT_TYPES: &[&str] = &[
    "stream",
    "display_data",
    "execute_result",
    "update_display_data",
    "clear_output",
    "error",
];
const STDERR_TAIL_BYTES: usize = 4000;

struct KernelHandle {
    stdin: Mutex<Option<ChildStdin>>,
    child: Mutex<Child>,
    stopping: Mutex<bool>,
}

impl KernelHandle {
    fn send(&self, cmd: &Value) {
        if let Some(stdin) = lock(&self.stdin).as_mut() {
            let _ = writeln!(stdin, "{cmd}");
            let _ = stdin.flush();
        }
    }

    fn shutdown(&self) {
        *lock(&self.stopping) = true;
        drop(lock(&self.stdin).take());
        if let Ok(mut child) = self.child.try_lock() {
            let start = Instant::now();
            while matches!(child.try_wait(), Ok(None))
                && start.elapsed() < Duration::from_millis(800)
            {
                std::thread::sleep(Duration::from_millis(20));
            }
            if matches!(child.try_wait(), Ok(None)) {
                crate::platform::kill_tree(child.id(), false);
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}

#[derive(Default)]
pub struct Notebooks {
    kernels: Mutex<HashMap<(u32, String), Arc<KernelHandle>>>,
}

impl Notebooks {
    pub fn close_window(&self, window: u32) {
        let doomed: Vec<Arc<KernelHandle>> = {
            let mut map = lock(&self.kernels);
            let keys: Vec<_> = map.keys().filter(|(w, _)| *w == window).cloned().collect();
            keys.into_iter().filter_map(|k| map.remove(&k)).collect()
        };
        for handle in doomed {
            handle.shutdown();
        }
    }
}

fn materialize_bridge(data_dir: &Path) -> Result<PathBuf, String> {
    let dir = data_dir.join("notebook");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join("kernel-bridge.py");
    let current = std::fs::read_to_string(&path).ok();
    if current.as_deref() != Some(BRIDGE_SCRIPT) {
        std::fs::write(&path, BRIDGE_SCRIPT).map_err(|e| e.to_string())?;
    }
    Ok(path)
}

fn parse_bridge_frame(line: &str) -> Option<Value> {
    let val: Value = serde_json::from_str(line.trim()).ok()?;
    let kind = val["type"].as_str()?;
    match kind {
        "ready" => Some(json!({ "type": "ready" })),
        "missing" => Some(json!({
            "type": "missing",
            "externallyManaged": val["externallyManaged"] == true,
        })),
        "done" => Some(json!({
            "type": "done",
            "status": val["status"].as_str().unwrap_or("ok"),
            "execution_count": val["execution_count"],
        })),
        other if KERNEL_OUTPUT_TYPES.contains(&other) && val["content"].is_object() => {
            Some(json!({ "type": other, "content": val["content"] }))
        }
        _ => None,
    }
}

fn probe_python(path: &Path, source: &str) -> Option<Value> {
    if !path.is_file() {
        return None;
    }
    let script = r#"import json, sys, sysconfig, os
ext = (sys.prefix == getattr(sys, 'base_prefix', sys.prefix)) and os.path.isfile(os.path.join(sysconfig.get_path('stdlib') or '', 'EXTERNALLY-MANAGED'))
try:
    import ipykernel, jupyter_client
    has_ip = True
except Exception:
    has_ip = False
print(json.dumps({"version": f"{sys.version_info.major}.{sys.version_info.minor}.{sys.version_info.micro}", "hasIpykernel": has_ip, "externallyManaged": ext}))"#;
    let mut cmd = Command::new(path);
    cmd.args(["-c", script])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::platform::own_group(&mut cmd);
    let child = cmd.spawn().ok()?;
    let started = Instant::now();
    let ended = finish::wait(child, 8192, |_| started.elapsed() > Duration::from_secs(4)).ok()?;
    if !ended.status.is_some_and(|s| s.success()) {
        return None;
    }
    let text = String::from_utf8_lossy(&ended.stdout);
    let info: Value = serde_json::from_str(text.trim()).ok()?;
    let display = path.to_string_lossy().into_owned();
    let version = info["version"].as_str().unwrap_or_default();
    let label = format!("Python {version} ({source})");
    Some(json!({
        "path": display,
        "version": version,
        "label": label,
        "source": source,
        "hasIpykernel": info["hasIpykernel"] == true,
        "externallyManaged": info["externallyManaged"] == true,
    }))
}

fn candidate_pythons(file_path: &str, root_path: Option<&str>) -> Vec<(PathBuf, &'static str)> {
    let mut out = Vec::new();
    let mut add = |p: PathBuf, src: &'static str| {
        if p.is_file() {
            out.push((p, src));
        }
    };
    let mut search_roots = Vec::new();
    if let Some(parent) = Path::new(file_path).parent() {
        search_roots.push(parent.to_path_buf());
    }
    if let Some(root) = root_path.filter(|s| !s.is_empty()) {
        search_roots.push(PathBuf::from(root));
    }
    for root in search_roots {
        for venv in [".venv", "venv"] {
            #[cfg(windows)]
            {
                add(root.join(venv).join("Scripts").join("python.exe"), "venv");
            }
            #[cfg(not(windows))]
            {
                add(root.join(venv).join("bin/python"), "venv");
                add(root.join(venv).join("bin/python3"), "venv");
            }
        }
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            #[cfg(windows)]
            {
                add(dir.join("python.exe"), "PATH");
                add(dir.join("python3.exe"), "PATH");
            }
            #[cfg(not(windows))]
            {
                add(dir.join("python3"), "PATH");
                add(dir.join("python"), "PATH");
            }
        }
    }
    #[cfg(not(windows))]
    {
        add(PathBuf::from("/opt/homebrew/bin/python3"), "Homebrew");
        add(PathBuf::from("/usr/local/bin/python3"), "local");
        add(PathBuf::from("/usr/bin/python3"), "system");
        if let Ok(entries) = std::fs::read_dir("/Library/Frameworks/Python.framework/Versions") {
            for entry in entries.flatten() {
                add(entry.path().join("bin/python3"), "framework");
            }
        }
        if let Some(home) = std::env::var_os("HOME") {
            add(PathBuf::from(home).join(".pyenv/shims/python3"), "pyenv");
        }
    }
    #[cfg(windows)]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let py_root = PathBuf::from(local).join("Programs").join("Python");
            if let Ok(entries) = std::fs::read_dir(py_root) {
                for entry in entries.flatten() {
                    add(entry.path().join("python.exe"), "system");
                }
            }
        }
        let home = crate::platform::home_dir();
        add(home.join(".pyenv\\pyenv-win\\shims\\python.exe"), "pyenv");
    }
    out
}

fn list_python_environments(file_path: &str, root_path: Option<&str>) -> Value {
    let mut seen = HashSet::new();
    let mut envs = Vec::new();
    for (candidate, source) in candidate_pythons(file_path, root_path) {
        let key = std::fs::canonicalize(&candidate).unwrap_or_else(|_| candidate.clone());
        if !seen.insert(key) {
            continue;
        }
        if let Some(info) = probe_python(&candidate, source) {
            envs.push(info);
        }
    }
    json!({ "environments": envs })
}

fn install_ipykernel(python: &str) -> Result<Value, String> {
    let mut cmd = Command::new(python);
    cmd.args(["-m", "pip", "install", "ipykernel"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::platform::own_group(&mut cmd);
    let child = cmd.spawn().map_err(|e| e.to_string())?;
    let started = Instant::now();
    let ended = finish::wait(child, 64 << 10, |_| {
        started.elapsed() > Duration::from_secs(120)
    })
    .map_err(|e| e.to_string())?;
    let ok = ended.status.is_some_and(|s| s.success());
    let detail = if ok {
        String::from_utf8_lossy(&ended.stdout).trim().to_owned()
    } else {
        let err = String::from_utf8_lossy(&ended.stderr).trim().to_owned();
        if err.is_empty() {
            "pip install ipykernel failed".into()
        } else {
            err
        }
    };
    Ok(json!({ "ok": ok, "detail": detail }))
}

fn create_venv(file_path: &str, root_path: Option<&str>, python: &str) -> Result<Value, String> {
    let parent = root_path
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| Path::new(file_path).parent().map(Path::to_path_buf))
        .ok_or("Could not determine folder for .venv")?;
    let venv_dir = parent.join(".venv");
    let mut cmd = Command::new(python);
    cmd.args(["-m", "venv", &venv_dir.to_string_lossy()])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::platform::own_group(&mut cmd);
    let child = cmd.spawn().map_err(|e| e.to_string())?;
    let started = Instant::now();
    let ended = finish::wait(child, 64 << 10, |_| {
        started.elapsed() > Duration::from_secs(90)
    })
    .map_err(|e| e.to_string())?;
    if !ended.status.is_some_and(|s| s.success()) {
        let detail = String::from_utf8_lossy(&ended.stderr).trim().to_owned();
        return Ok(json!({ "ok": false, "detail": detail }));
    }
    let venv_py = if cfg!(windows) {
        venv_dir.join("Scripts").join("python.exe")
    } else {
        venv_dir.join("bin/python")
    };
    let install = install_ipykernel(&venv_py.to_string_lossy())?;
    Ok(json!({
        "ok": install["ok"] == true,
        "python": venv_py.to_string_lossy(),
        "detail": install["detail"],
    }))
}

fn start_kernel(
    backend: &Backend,
    window: u32,
    file_path: &str,
    python: &str,
) -> Result<Value, String> {
    let bridge = materialize_bridge(&backend.data)?;
    let real = std::fs::canonicalize(file_path).map_err(|e| e.to_string())?;
    let cwd = real.parent().ok_or("Notebook has no parent folder")?;
    let key = (window, file_path.to_owned());
    if let Some(prev) = lock(&backend.notebooks.kernels).remove(&key) {
        prev.shutdown();
    }

    let mut cmd = Command::new(python);
    cmd.arg(&bridge)
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::platform::own_group(&mut cmd);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return Ok(json!({ "status": "failed", "detail": e.to_string() })),
    };
    let stdin = child.stdin.take();
    let stdout = child.stdout.take().ok_or("Kernel stdout unavailable")?;
    let stderr = child.stderr.take();
    let handle = Arc::new(KernelHandle {
        stdin: Mutex::new(stdin),
        child: Mutex::new(child),
        stopping: Mutex::new(false),
    });
    lock(&backend.notebooks.kernels).insert(key.clone(), Arc::clone(&handle));

    let tail = Arc::new(Mutex::new(String::new()));
    if let Some(mut err_pipe) = stderr {
        let tail_err = Arc::clone(&tail);
        std::thread::spawn(move || {
            let mut buf = [0u8; 2048];
            while let Ok(n) = err_pipe.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let mut t = lock(&tail_err);
                t.push_str(&String::from_utf8_lossy(&buf[..n]));
                if t.len() > STDERR_TAIL_BYTES {
                    let mut cut = t.len() - STDERR_TAIL_BYTES;
                    while !t.is_char_boundary(cut) {
                        cut += 1;
                    }
                    t.drain(..cut);
                }
            }
        });
    }

    let (ready_tx, ready_rx) = channel::<Value>();
    let backend_read = backend.clone();
    let file_owned = file_path.to_owned();
    let handle_read = Arc::clone(&handle);
    let tail_read = Arc::clone(&tail);
    std::thread::spawn(move || {
        let mut ready_tx = Some(ready_tx);
        let mut started = false;
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            let Some(frame) = parse_bridge_frame(&line) else {
                continue;
            };
            match frame["type"].as_str().unwrap_or_default() {
                "ready" => {
                    started = true;
                    lock(&tail_read).clear();
                    if let Some(tx) = ready_tx.take() {
                        let _ = tx.send(json!({ "status": "ready" }));
                    }
                }
                "missing" => {
                    if let Some(tx) = ready_tx.take() {
                        let _ = tx.send(json!({
                            "status": "missing-ipykernel",
                            "externallyManaged": frame["externallyManaged"] == true,
                        }));
                    }
                }
                _ => {
                    if !*lock(&handle_read.stopping) {
                        backend_read.emit(
                            window,
                            "notebook:kernelFrame",
                            &json!([{ "filePath": file_owned, "frame": frame }]),
                        );
                    }
                }
            }
        }
        let detail = lock(&tail_read).trim().to_owned();
        let exit_code = lock(&handle_read.child).wait().ok().and_then(|s| s.code());
        let is_current = {
            let mut map = lock(&backend_read.notebooks.kernels);
            let same = map
                .get(&key)
                .is_some_and(|it| Arc::ptr_eq(it, &handle_read));
            if same {
                map.remove(&key);
            }
            same
        };
        if let Some(tx) = ready_tx.take() {
            let msg = if detail.is_empty() {
                format!("Python exited with code {}", exit_code.unwrap_or(-1))
            } else {
                detail.clone()
            };
            let _ = tx.send(json!({ "status": "failed", "detail": msg }));
        } else if started && is_current && !*lock(&handle_read.stopping) {
            backend_read.emit(
                window,
                "notebook:kernelFrame",
                &json!([{ "filePath": file_owned, "frame": { "type": "exit", "detail": detail } }]),
            );
        }
    });

    Ok(ready_rx
        .recv_timeout(Duration::from_secs(65))
        .unwrap_or_else(|_| json!({ "status": "failed", "detail": "Kernel start timed out" })))
}

pub fn answer(backend: &Backend, call: &Call) -> Option<Reply> {
    let args = call.arg(0).clone();
    let window = if call.window == 0 {
        super::MAIN
    } else {
        call.window
    };
    match call.channel.as_str() {
        "notebook:listPythonEnvironments" => {
            let file_path = args["filePath"].as_str().unwrap_or_default().to_owned();
            let root_path = args["rootPath"].as_str().map(str::to_owned);
            Reply::later(move || Ok(list_python_environments(&file_path, root_path.as_deref())))
        }
        "notebook:describePython" => {
            let path = args["path"].as_str().unwrap_or_default().to_owned();
            Reply::later(move || {
                Ok(probe_python(&PathBuf::from(path), "custom").unwrap_or(Value::Null))
            })
        }
        "notebook:startKernel" => {
            let file_path = args["filePath"].as_str().unwrap_or_default().to_owned();
            let default_py = if cfg!(windows) { "python" } else { "python3" };
            let python = args["python"].as_str().unwrap_or(default_py).to_owned();
            let backend = backend.clone();
            Reply::later(move || start_kernel(&backend, window, &file_path, &python))
        }
        "notebook:execute" => {
            let file_path = args["filePath"].as_str().unwrap_or_default().to_owned();
            let code = args["code"].as_str().unwrap_or_default().to_owned();
            if let Some(handle) = lock(&backend.notebooks.kernels)
                .get(&(window, file_path))
                .cloned()
            {
                handle.send(&json!({ "op": "execute", "code": code }));
            }
            Reply::done()
        }
        "notebook:interrupt" => {
            let file_path = args["filePath"].as_str().unwrap_or_default().to_owned();
            if let Some(handle) = lock(&backend.notebooks.kernels)
                .get(&(window, file_path))
                .cloned()
            {
                handle.send(&json!({ "op": "interrupt" }));
            }
            Reply::done()
        }
        "notebook:shutdownKernel" => {
            let file_path = args["filePath"].as_str().unwrap_or_default().to_owned();
            let removed = lock(&backend.notebooks.kernels).remove(&(window, file_path));
            if let Some(handle) = removed {
                std::thread::spawn(move || handle.shutdown());
            }
            Reply::done()
        }
        "notebook:installIpykernel" => {
            let default_py = if cfg!(windows) { "python" } else { "python3" };
            let python = args["python"].as_str().unwrap_or(default_py).to_owned();
            Reply::later(move || install_ipykernel(&python))
        }
        "notebook:createVenv" => {
            let file_path = args["filePath"].as_str().unwrap_or_default().to_owned();
            let root_path = args["rootPath"].as_str().map(str::to_owned);
            let default_py = if cfg!(windows) { "python" } else { "python3" };
            let python = args["python"].as_str().unwrap_or(default_py).to_owned();
            Reply::later(move || create_venv(&file_path, root_path.as_deref(), &python))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bridge_frames_and_embeds_script() {
        assert!(BRIDGE_SCRIPT.contains("execute_interactive"));
        assert_eq!(
            parse_bridge_frame(r#"{"type":"ready"}"#).unwrap()["type"],
            "ready"
        );
        assert_eq!(
            parse_bridge_frame(r#"{"type":"missing","externallyManaged":true}"#).unwrap()
                ["externallyManaged"],
            true
        );
        assert_eq!(
            parse_bridge_frame(r#"{"type":"done","status":"ok","execution_count":3}"#).unwrap()
                ["execution_count"],
            3
        );
        assert!(
            parse_bridge_frame(r#"{"type":"stream","content":{"name":"stdout","text":"hi"}}"#)
                .is_some()
        );
        assert!(parse_bridge_frame(r#"{"type":"stream","content":"bad"}"#).is_none());
        assert!(parse_bridge_frame("not json").is_none());
    }
}
