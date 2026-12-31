//! Waits for a program, not for what it left running. A server that a hook or a start-up file began
//! keeps the program's output open for as long as it lives, so the end of the output says nothing.

#[cfg(unix)]
use std::fs::File;
#[cfg(unix)]
use std::io::ErrorKind;
use std::io::{Read, Result};
#[cfg(unix)]
use std::os::fd::{AsRawFd, OwnedFd};
use std::process::{Child, ExitStatus};
use std::time::{Duration, Instant};

/// How long those it left running may still add to its output.
const LATE: Duration = Duration::from_millis(150);
/// How long a group that is told to end may tidy up, such as git removing its locks.
const GRACE: Duration = Duration::from_secs(2);
/// Milliseconds between two looks at a program that is silent.
#[cfg(unix)]
const LONGEST_PAUSE: i32 = 20;
/// The most a pipe holds.
const PIPE: usize = 1 << 16;

#[derive(Default)]
pub struct Ended {
    /// `None` when it was stopped.
    pub status: Option<ExitStatus>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// Reads what a program prints until it ends, and keeps the first `most` bytes of each kind. While it
/// runs, `watch` sees what there is so far, and stops the program by answering true.
#[cfg(unix)]
pub fn wait(mut child: Child, most: usize, mut watch: impl FnMut(&Ended) -> bool) -> Result<Ended> {
    drop(child.stdin.take());
    let mut pipes = [
        child.stdout.take().map(|it| File::from(OwnedFd::from(it))),
        child.stderr.take().map(|it| File::from(OwnedFd::from(it))),
    ];
    let mut ended = Ended::default();
    let mut chunk = vec![0; PIPE];
    let mut pause = 1;
    // When it ended, and how much of its own output each pipe may still hold since then.
    let mut gone = None;
    let mut left = [0_usize; 2];
    loop {
        let mut polls = pipes.each_ref().map(|pipe| libc::pollfd {
            fd: pipe.as_ref().map_or(-1, AsRawFd::as_raw_fd),
            events: libc::POLLIN,
            revents: 0,
        });
        // SAFETY: both entries outlive the call, which passes over negative descriptors.
        pause = match unsafe { libc::poll(polls.as_mut_ptr(), 2, pause) } {
            0 => LONGEST_PAUSE.min(pause * 2),
            1.. => 1,
            // Interrupted, so it says nothing about the pipes.
            _ => continue,
        };
        for (at, kept) in [&mut ended.stdout, &mut ended.stderr]
            .into_iter()
            .enumerate()
        {
            let Some(pipe) = pipes[at].as_mut().filter(|_| polls[at].revents != 0) else {
                left[at] = 0;
                continue;
            };
            match pipe.read(&mut chunk) {
                Ok(count @ 1..) => {
                    kept.extend_from_slice(&chunk[..count.min(most - kept.len())]);
                    left[at] = left[at].saturating_sub(count);
                }
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                _ => pipes[at] = None,
            }
        }
        if gone.is_none() {
            ended.status = child.try_wait()?;
            if ended.status.is_some() {
                gone = Some(Instant::now());
                left = [PIPE; 2];
            } else if watch(&ended) {
                stop(child);
                return Ok(ended);
            }
        }
        let closed = pipes.iter().all(Option::is_none);
        if gone.is_some_and(|it| closed || left == [0; 2] && it.elapsed() > LATE) {
            return Ok(ended);
        }
    }
}

/// Windows implementation: drains stdout/stderr on two background reader threads so watching and
/// timeouts never block on open handles inherited by grandchildren.
#[cfg(windows)]
pub fn wait(mut child: Child, most: usize, mut watch: impl FnMut(&Ended) -> bool) -> Result<Ended> {
    use std::sync::mpsc::{channel, RecvTimeoutError};
    drop(child.stdin.take());
    let (tx, rx) = channel::<(usize, Option<Vec<u8>>)>();
    let mut open = 0usize;
    let spawn_reader =
        |mut reader: Box<dyn Read + Send>,
         idx: usize,
         tx: std::sync::mpsc::Sender<(usize, Option<Vec<u8>>)>| {
            std::thread::spawn(move || {
                let mut buf = vec![0u8; PIPE];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) | Err(_) => {
                            let _ = tx.send((idx, None));
                            return;
                        }
                        Ok(n) => {
                            if tx.send((idx, Some(buf[..n].to_vec()))).is_err() {
                                return;
                            }
                        }
                    }
                }
            });
        };
    if let Some(out) = child.stdout.take() {
        open += 1;
        spawn_reader(Box::new(out), 0, tx.clone());
    }
    if let Some(err) = child.stderr.take() {
        open += 1;
        spawn_reader(Box::new(err), 1, tx.clone());
    }
    drop(tx);

    let mut ended = Ended::default();
    let mut gone: Option<Instant> = None;
    loop {
        match rx.recv_timeout(Duration::from_millis(10)) {
            Ok((idx, Some(bytes))) => {
                let target = if idx == 0 {
                    &mut ended.stdout
                } else {
                    &mut ended.stderr
                };
                let room = most.saturating_sub(target.len());
                if room > 0 {
                    target.extend_from_slice(&bytes[..bytes.len().min(room)]);
                }
            }
            Ok((_, None)) => {
                open = open.saturating_sub(1);
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                open = 0;
            }
        }
        if gone.is_none() {
            ended.status = child.try_wait()?;
            if ended.status.is_some() {
                gone = Some(Instant::now());
            } else if watch(&ended) {
                stop(child);
                return Ok(ended);
            }
        }
        if gone.is_some_and(|t| open == 0 || t.elapsed() > LATE) {
            return Ok(ended);
        }
    }
}

/// Spawns a command with piped stdout/stderr and waits up to `timeout` using `finish::wait`.
pub fn run_timeout(mut cmd: std::process::Command, timeout: Duration) -> Result<Ended> {
    use std::process::Stdio;
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let child = cmd.spawn()?;
    let started = Instant::now();
    wait(child, 8 * 1024 * 1024, |_| started.elapsed() >= timeout)
}

/// Ends a program, and everything it started when it leads a group of its own.
fn stop(mut child: Child) {
    #[cfg(unix)]
    {
        let id = child.id() as i32;
        // SAFETY: the call takes a number.
        if unsafe { libc::getpgid(id) } == id {
            // SAFETY: the call takes two numbers. The group is this child's own.
            let tell = |signal| unsafe { libc::kill(-id, signal) } == 0;
            tell(libc::SIGTERM);
            let told = Instant::now();
            // Signal 0 only asks whether anyone is left.
            while tell(0) && told.elapsed() < GRACE {
                std::thread::sleep(Duration::from_millis(10));
                let _ = child.try_wait();
            }
            tell(libc::SIGKILL);
        }
    }
    #[cfg(windows)]
    {
        crate::platform::kill_tree(child.id(), true);
    }
    let _ = child.kill();
    let killed = Instant::now();
    while matches!(child.try_wait(), Ok(None)) {
        if killed.elapsed() > GRACE {
            // It hangs on a disk that is gone, where nothing reaches it.
            std::thread::spawn(move || child.wait());
            return;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};

    fn start(script: &str) -> Child {
        let mut shell = Command::new("/bin/sh");
        shell.args(["-c", script]).process_group(0);
        shell.stdout(Stdio::piped()).stderr(Stdio::piped());
        shell.spawn().unwrap()
    }

    #[test]
    fn waits_for_the_program_and_not_for_what_it_left_running() {
        let began = Instant::now();
        // What is left never falls silent, either.
        let child = start(
            "for i in $(seq 3000); do sleep 0.01; echo >&2; done &
             head -c 300000 /dev/zero; exit 3",
        );
        let group = child.id() as i32;
        let ended = wait(child, usize::MAX, |_| false).unwrap();
        assert_eq!(ended.status.unwrap().code(), Some(3));
        assert_eq!(ended.stdout.len(), 300_000);
        // SAFETY: the call takes two numbers. It succeeds because what was left still runs.
        assert_eq!(unsafe { libc::kill(-group, libc::SIGKILL) }, 0);

        // Stopping it stops what it is busy with.
        let child = start("sleep 30; echo late");
        let group = child.id() as i32;
        assert!(wait(child, 9, |_| true).unwrap().status.is_none());
        // SAFETY: the call takes two numbers. Nobody is left to be asked.
        assert_ne!(unsafe { libc::kill(-group, 0) }, 0);
        assert!(began.elapsed() < Duration::from_secs(15));
    }
}
