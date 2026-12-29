//! A pseudo-terminal and the program in it.

use std::fs::File;
use std::io::Error;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, Command, ExitStatus};
use std::sync::Mutex;

pub struct Pty {
    pub master: File,
    pub child: Child,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Size {
    pub columns: u16,
    pub rows: u16,
    /// One cell in pixels, for programs that draw images.
    pub cell: (u16, u16),
}

impl Size {
    fn native(self) -> libc::winsize {
        libc::winsize {
            ws_row: self.rows,
            ws_col: self.columns,
            ws_xpixel: self.cell.0.saturating_mul(self.columns),
            ws_ypixel: self.cell.1.saturating_mul(self.rows),
        }
    }
}

fn check(result: libc::c_int) -> Result<libc::c_int, Error> {
    if result < 0 {
        Err(Error::last_os_error())
    } else {
        Ok(result)
    }
}

fn close_on_exec(fd: &OwnedFd) -> Result<(), Error> {
    // SAFETY: the descriptor is open and owned by the caller.
    check(unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) }).map(|_| ())
}

fn open(size: Size) -> Result<(OwnedFd, OwnedFd), Error> {
    let (mut master, mut slave) = (0, 0);
    let mut window = size.native();
    // SAFETY: the first two point to integers to fill in, the rest may be null, the last is read.
    check(unsafe {
        libc::openpty(
            &raw mut master,
            &raw mut slave,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &raw mut window,
        )
    })?;
    // SAFETY: openpty just made both, and nothing else owns them.
    let (master, slave) = unsafe { (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) };
    close_on_exec(&master)?;
    close_on_exec(&slave)?;
    // SAFETY: a zeroed termios is only a place to read the real one into.
    let mut attributes: libc::termios = unsafe { std::mem::zeroed() };
    // SAFETY: the descriptor is open, and the pointer is to the value above.
    unsafe {
        if libc::tcgetattr(master.as_raw_fd(), &raw mut attributes) == 0 {
            // Backspace then removes a whole character of any length.
            attributes.c_iflag |= libc::IUTF8;
            libc::tcsetattr(master.as_raw_fd(), libc::TCSANOW, &raw const attributes);
        }
    }
    Ok((master, slave))
}

pub fn spawn(mut command: Command, size: Size) -> Result<Pty, Error> {
    // Between making a descriptor and marking it, another child must not inherit it.
    static MAKING: Mutex<()> = Mutex::new(());
    let _making = crate::host::lock(&MAKING);
    let (master, slave) = open(size)?;
    command
        .stdin(slave.try_clone()?)
        .stdout(slave.try_clone()?)
        .stderr(slave);
    // SAFETY: only calls that are allowed between fork and exec.
    unsafe {
        command.pre_exec(|| {
            check(libc::setsid())?;
            check(libc::ioctl(0, libc::TIOCSCTTY.into(), 0))?;
            Ok(())
        });
    }
    let child = command.spawn()?;
    Ok(Pty {
        master: master.into(),
        child,
    })
}

pub fn resize(master: &File, size: Size) -> Result<(), Error> {
    let window = size.native();
    // SAFETY: the descriptor is open, and the pointer is to the value above.
    check(unsafe { libc::ioctl(master.as_raw_fd(), libc::TIOCSWINSZ, &raw const window) })
        .map(|_| ())
}

/// The process group the keyboard belongs to.
pub fn foreground(master: &File) -> Option<i32> {
    // SAFETY: the descriptor is open.
    let group = unsafe { libc::tcgetpgrp(master.as_raw_fd()) };
    (group > 0).then_some(group)
}

pub fn signal(target: i32, signal: i32) {
    // SAFETY: sending a signal has no effect on this process's memory.
    unsafe {
        libc::kill(target, signal);
    }
}

pub fn signal_number(name: &str) -> Option<i32> {
    Some(match name.trim_start_matches("SIG") {
        "HUP" => libc::SIGHUP,
        "INT" => libc::SIGINT,
        "QUIT" => libc::SIGQUIT,
        "KILL" => libc::SIGKILL,
        "TERM" => libc::SIGTERM,
        "USR1" => libc::SIGUSR1,
        "USR2" => libc::SIGUSR2,
        "CONT" => libc::SIGCONT,
        "WINCH" => libc::SIGWINCH,
        _ => return None,
    })
}

/// Whether the program in front takes every key as it comes, the way a shell's line editor does.
pub fn reads_keys(master: &File) -> bool {
    // SAFETY: `modes` is a valid place for the answer, which is only read when there is one.
    unsafe {
        let mut modes: libc::termios = std::mem::zeroed();
        libc::tcgetattr(master.as_raw_fd(), &raw mut modes) == 0
            && modes.c_lflag & libc::ICANON == 0
    }
}

/// The short name of a process, such as `zsh`.
pub fn name(process: i32) -> Option<String> {
    let mut name = [0_u8; 64];
    // SAFETY: the buffer is as long as said.
    let length = unsafe { libc::proc_name(process, name.as_mut_ptr().cast(), name.len() as u32) };
    let length = usize::try_from(length).ok().filter(|it| *it > 0)?;
    Some(String::from_utf8_lossy(&name[..length]).into_owned())
}

/// The command a process runs as the user knows it: `claude` for a script of that name, although
/// the process itself is `node`.
pub fn command(process: i32) -> Option<String> {
    let name = name(process)?;
    const RUNNERS: [&str; 9] = [
        "node", "bun", "deno", "sh", "bash", "zsh", "dash", "ruby", "perl",
    ];
    if !RUNNERS.contains(&name.as_str()) && !name.to_lowercase().starts_with("python") {
        return Some(name);
    }
    Some(script(&arguments(process)).unwrap_or(name))
}

fn script(arguments: &[String]) -> Option<String> {
    let first = arguments
        .get(1..)?
        .iter()
        .find(|it| !it.starts_with('-') || *it == "-c")?;
    let file = first
        .contains('/')
        .then(|| first.rsplit('/').next())
        .flatten()?;
    let plain = [".js", ".mjs", ".cjs", ".py", ".sh"]
        .iter()
        .find_map(|end| file.strip_suffix(end));
    let name = plain.unwrap_or(file);
    (!name.is_empty() && !name.contains(' ')).then(|| name.to_owned())
}

/// What a process was started with, its own name first.
fn arguments(process: i32) -> Vec<String> {
    let mut query = [libc::CTL_KERN, libc::KERN_PROCARGS2, process];
    let mut buffer = vec![0_u8; 1 << 18];
    let mut length = buffer.len();
    // SAFETY: the buffer is as long as said, and `length` becomes what was written.
    let status = unsafe {
        libc::sysctl(
            query.as_mut_ptr(),
            query.len() as u32,
            buffer.as_mut_ptr().cast(),
            &raw mut length,
            std::ptr::null_mut(),
            0,
        )
    };
    if status != 0 || length < 4 {
        return Vec::new();
    }
    // A count, the program's file, some zeros, and then the arguments.
    let count = i32::from_ne_bytes([buffer[0], buffer[1], buffer[2], buffer[3]]);
    let rest = &buffer[4..length];
    let file = rest.iter().position(|it| *it == 0).unwrap_or(rest.len());
    let start = rest[file..]
        .iter()
        .position(|it| *it != 0)
        .map_or(rest.len(), |at| file + at);
    rest[start..]
        .split(|it| *it == 0)
        .take(usize::try_from(count).unwrap_or(0))
        .map(|it| String::from_utf8_lossy(it).into_owned())
        .collect()
}

pub fn children(process: i32) -> Vec<i32> {
    let mut found = [0_i32; 256];
    // SAFETY: the buffer is as long as said.
    let count = unsafe {
        libc::proc_listchildpids(
            process,
            found.as_mut_ptr().cast(),
            std::mem::size_of_val(&found) as i32,
        )
    };
    let count = usize::try_from(count).unwrap_or(0).min(found.len());
    found[..count]
        .iter()
        .copied()
        .filter(|it| *it > 0)
        .collect()
}

/// The folder a process is in.
pub fn folder(process: i32) -> Option<String> {
    // SAFETY: zeros are a valid value of it.
    let mut found: libc::proc_vnodepathinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of_val(&found) as i32;
    // SAFETY: the buffer is as long as said.
    let length = unsafe {
        libc::proc_pidinfo(
            process,
            libc::PROC_PIDVNODEPATHINFO,
            0,
            std::ptr::from_mut(&mut found).cast(),
            size,
        )
    };
    let path = found.pvi_cdir.vip_path.as_ptr().cast();
    // SAFETY: the system ends the path with a zero, and otherwise nothing but zeros is in there.
    let path = unsafe { std::ffi::CStr::from_ptr(path) }.to_string_lossy();
    (length == size && !path.is_empty()).then(|| path.into_owned())
}

/// What the user started in a shell. Helpers of prompts have a terminal of their own, or are known by
/// their name.
pub fn jobs(shell: i32) -> Vec<i32> {
    let mut all = children(shell);
    all.retain(|it| {
        // SAFETY: it only looks at a process, which can be gone.
        let session = unsafe { libc::getsid(*it) };
        session == shell && !name(*it).is_some_and(|it| it.starts_with("gitstatusd"))
    });
    all
}

/// Shells report a signal as 128 and its number.
pub fn exit_code(status: ExitStatus) -> i32 {
    status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_the_folder_of_a_process() {
        let own = std::env::current_dir().unwrap();
        let own = own.canonicalize().unwrap();
        let found = folder(std::process::id() as i32);
        assert_eq!(found.as_deref(), own.to_str());
        assert_eq!(folder(-1), None);
    }

    #[test]
    fn names_a_script_by_its_file() {
        let named = |all: &[&str]| script(&all.iter().map(ToString::to_string).collect::<Vec<_>>());
        assert_eq!(
            named(&["node", "/opt/bin/claude", "-p"]).as_deref(),
            Some("claude")
        );
        assert_eq!(
            named(&["node", "--inspect", "/x/codex.js"]).as_deref(),
            Some("codex")
        );
        assert_eq!(named(&["zsh", "-l"]), None);
        assert_eq!(named(&["sh", "-c", "/bin/ls /tmp"]), None);
        assert_eq!(named(&["node", "x"]), None);
    }

    #[test]
    fn reads_the_arguments_of_this_process() {
        let own = arguments(std::process::id() as i32);
        assert_eq!(own.first(), std::env::args().next().as_ref());
    }
}
