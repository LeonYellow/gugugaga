//! A program that is talked to in lines of JSON on its standard input and output.

use serde_json::Value;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::host::lock;

/// How much of what it complains about is kept, to say why it ended.
const LAST_WORDS: usize = 4000;

#[derive(Clone)]
pub struct Process {
    lines: Sender<String>,
    id: i32,
    complaints: Arc<Mutex<String>>,
    exited: Arc<AtomicBool>,
}

impl Process {
    /// Starts it. `hear` gets every message and, at the end, None.
    pub fn start(
        mut command: Command,
        hear: impl Fn(Option<Value>) + Send + 'static,
    ) -> Result<Self, String> {
        let mut child = command
            .env("PYTHONUNBUFFERED", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // Its own group, so ending it ends what it started.
            .process_group(0)
            .spawn()
            .map_err(|error| format!("{}: {error}", command.get_program().to_string_lossy()))?;
        let (Some(mut input), Some(output), Some(mut errors)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            return Err("The program has no input or output".into());
        };
        let id = child.id() as i32;
        let (lines, waiting) = channel::<String>();
        std::thread::spawn(move || {
            for line in waiting {
                if input
                    .write_all(line.as_bytes())
                    .and_then(|()| input.flush())
                    .is_err()
                {
                    break;
                }
            }
        });
        let complaints: Arc<Mutex<String>> = Arc::default();
        let kept = Arc::clone(&complaints);
        let exited = Arc::new(AtomicBool::new(false));
        let done = Arc::clone(&exited);
        std::thread::spawn(move || {
            let mut buffer = [0; 4096];
            while let Ok(count @ 1..) = errors.read(&mut buffer) {
                let mut kept = lock(&kept);
                kept.push_str(&String::from_utf8_lossy(&buffer[..count]));
                let extra = kept.len().saturating_sub(LAST_WORDS);
                let cut = (extra..=kept.len())
                    .find(|at| kept.is_char_boundary(*at))
                    .unwrap_or(0);
                kept.drain(..cut);
            }
        });
        std::thread::spawn(move || {
            for line in BufReader::with_capacity(1 << 16, output).lines() {
                let Ok(line) = line else { break };
                // Programs print other things too, such as warnings.
                if let Ok(message) = serde_json::from_str::<Value>(&line) {
                    if message.is_object() {
                        hear(Some(message));
                    }
                }
            }
            reap(child);
            done.store(true, Ordering::Release);
            hear(None);
        });
        Ok(Self {
            lines,
            id,
            complaints,
            exited,
        })
    }

    pub fn send(&self, message: &Value) {
        let _ = self.lines.send(format!("{message}\n"));
    }

    pub fn complaints(&self) -> String {
        lock(&self.complaints).trim().to_owned()
    }

    /// Asks it to end, and insists after a short grace period unless it already exited.
    pub fn stop(&self) {
        if self.exited.load(Ordering::Acquire) {
            return;
        }
        let group = -self.id;
        // SAFETY: the calls take two numbers. The group is this child's own.
        unsafe { libc::kill(group, libc::SIGTERM) };
        let exited = Arc::clone(&self.exited);
        std::thread::spawn(move || {
            for _ in 0..30 {
                std::thread::sleep(Duration::from_millis(50));
                if exited.load(Ordering::Acquire) {
                    return;
                }
            }
            // SAFETY: `exited` is still false, so `child.wait()` has not reaped this PID yet.
            unsafe { libc::kill(group, libc::SIGKILL) };
        });
    }
}

fn reap(mut child: Child) {
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn force_kills_hung_process_group_ignoring_sigterm() {
        let pid_file = std::env::temp_dir().join(format!(
            "gugugaga-proc-test-{}",
            super::super::super::new_id()
        ));
        let script = r#"
trap '' TERM
sleep 300 &
child=$!
printf '{"ready":true,"self":%d,"child":%d}\n' "$$" "$child"
wait
"#;
        let (tx, rx) = channel();
        let mut command = Command::new("/bin/sh");
        command.args(["-c", script]).arg(&pid_file);
        let proc = Process::start(command, move |msg| {
            let _ = tx.send(msg);
        })
        .unwrap();

        let Some(first) = rx.recv_timeout(Duration::from_secs(5)).unwrap() else {
            panic!("expected ready message");
        };
        let leader = first["self"].as_i64().unwrap() as i32;
        let child = first["child"].as_i64().unwrap() as i32;
        assert_eq!(first["ready"], json!(true));

        proc.stop();
        // Should escalate to SIGKILL within ~1.5s and deliver None once reaped.
        let ended = rx.recv_timeout(Duration::from_secs(4)).unwrap();
        assert!(ended.is_none());

        // SAFETY: kill with signal 0 only probes whether the process still exists.
        let alive = |pid: i32| unsafe { libc::kill(pid, 0) } == 0;
        let cleared = (0..50).any(|_| {
            if !alive(leader) && !alive(child) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
            false
        });
        assert!(cleared, "hung process group still alive after stop()");
    }
}
