//! Keeps the computer from falling asleep while agents work, if the user wants that.

use serde_json::Value;
#[cfg(target_os = "macos")]
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use super::Backend;

/// How often it is seen whether somebody works. A computer waits longer than this before it sleeps.
const ROUND: Duration = Duration::from_secs(10);

pub fn start(backend: &Backend) {
    if backend.background {
        return;
    }
    let backend = backend.clone();
    std::thread::spawn(move || {
        #[cfg(target_os = "macos")]
        {
            let mut guard: Option<(bool, Child)> = None;
            loop {
                let wanted = wanted(&backend);
                if guard.as_ref().map(|it| it.0) != wanted {
                    if let Some((_, mut child)) = guard.take() {
                        let _ = child.kill();
                        let _ = child.wait();
                    }
                    guard = wanted.and_then(|screen| Some((screen, hold(screen)?)));
                }
                std::thread::sleep(ROUND);
            }
        }
        #[cfg(windows)]
        {
            use windows_sys::Win32::System::Power::{
                SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED,
            };
            let mut current: Option<bool> = None;
            loop {
                let wanted = wanted(&backend);
                if current != wanted {
                    let flags = match wanted {
                        Some(true) => ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED,
                        Some(false) => ES_CONTINUOUS | ES_SYSTEM_REQUIRED,
                        None => ES_CONTINUOUS,
                    };
                    // SAFETY: `SetThreadExecutionState` updates this worker thread's wake request.
                    unsafe { SetThreadExecutionState(flags) };
                    current = wanted;
                }
                std::thread::sleep(ROUND);
            }
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        {
            let _ = backend;
        }
    });
}

/// Whether to stay awake, and if so whether the screen stays on too.
fn wanted(backend: &Backend) -> Option<bool> {
    let on = |name: &str| backend.preferences.setting(name) == true;
    if !on("keepComputerAwakeWhileAgentsRun") {
        return None;
    }
    let works = |it: &Value| it["state"] == "working" || it["status"] == "working";
    let somebody = backend.agents.all().iter().any(works)
        || backend.chats.summaries(backend).iter().any(works);
    somebody.then(|| on("keepScreenOn"))
}

/// The system's own program for this. It ends with this one, even when that crashes.
#[cfg(target_os = "macos")]
fn hold(screen: bool) -> Option<Child> {
    let child = Command::new("/usr/bin/caffeinate")
        .args([if screen { "-di" } else { "-i" }, "-w"])
        .arg(std::process::id().to_string())
        .stdin(Stdio::null())
        .spawn();
    child.inspect_err(|error| eprintln!("[awake] {error}")).ok()
}
