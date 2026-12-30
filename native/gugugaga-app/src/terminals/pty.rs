//! A pseudo-terminal and the program in it (POSIX `openpty` on macOS/Unix, ConPTY on Windows).

use std::io::Error;
use std::process::Command;
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Size {
    pub columns: u16,
    pub rows: u16,
    /// One cell in pixels, for programs that draw images.
    pub cell: (u16, u16),
}

// ---- Unix / macOS implementation ----

#[cfg(unix)]
mod imp {
    use super::Size;
    use std::fs::File;
    use std::io::Error;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    use std::process::{Child, Command, ExitStatus};
    use std::sync::Mutex;
    use std::time::Duration;

    pub struct Master(File);

    impl Master {
        pub fn writer(&self) -> Result<File, Error> {
            self.0.try_clone()
        }
        pub fn reader(&self) -> Result<File, Error> {
            self.0.try_clone()
        }
        pub fn try_clone_probe(&self) -> Result<Probe, Error> {
            Ok(Probe(self.0.try_clone()?))
        }
    }

    pub struct Probe(File);

    pub struct Process(Child);

    impl Process {
        pub fn id(&self) -> i32 {
            self.0.id() as i32
        }
        pub fn wait(&mut self) -> i32 {
            self.0.wait().map_or(-1, exit_code)
        }
    }

    pub struct Pty {
        pub master: Master,
        pub child: Process,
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
        let (master, slave) =
            unsafe { (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) };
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
            master: Master(master.into()),
            child: Process(child),
        })
    }

    pub fn resize(master: &Master, size: Size) -> Result<(), Error> {
        let window = size.native();
        // SAFETY: the descriptor is open, and the pointer is to the value above.
        check(unsafe { libc::ioctl(master.0.as_raw_fd(), libc::TIOCSWINSZ, &raw const window) })
            .map(|_| ())
    }

    /// The process group the keyboard belongs to.
    pub fn foreground(master: &Master) -> Option<i32> {
        // SAFETY: the descriptor is open.
        let group = unsafe { libc::tcgetpgrp(master.0.as_raw_fd()) };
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

    pub fn send_signal(master: &Master, shell: i32, name: &str) -> Result<(), &'static str> {
        let number = signal_number(name).ok_or("Unknown signal")?;
        let group = foreground(master).unwrap_or(shell);
        signal(-group, number);
        Ok(())
    }

    pub fn stop_terminal(master: &Master, shell: i32, patience: Duration) {
        let group = foreground(master);
        for target in group.into_iter().chain([shell]) {
            signal(-target, libc::SIGHUP);
            signal(-target, libc::SIGCONT);
        }
        std::thread::spawn(move || {
            std::thread::sleep(patience);
            for target in group.into_iter().chain([shell]) {
                signal(-target, libc::SIGKILL);
            }
        });
    }

    /// Whether the program in front takes every key as it comes, the way a shell's line editor does.
    pub fn reads_keys_probe(probe: &Probe) -> bool {
        // SAFETY: `modes` is a valid place for the answer, which is only read when there is one.
        unsafe {
            let mut modes: libc::termios = std::mem::zeroed();
            libc::tcgetattr(probe.0.as_raw_fd(), &raw mut modes) == 0
                && modes.c_lflag & libc::ICANON == 0
        }
    }

    /// The short name of a process, such as `zsh`.
    pub fn name(process: i32) -> Option<String> {
        let mut name = [0_u8; 64];
        // SAFETY: the buffer is as long as said.
        let length =
            unsafe { libc::proc_name(process, name.as_mut_ptr().cast(), name.len() as u32) };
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

    pub(super) fn script(arguments: &[String]) -> Option<String> {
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
    pub(super) fn arguments(process: i32) -> Vec<String> {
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
    fn exit_code(status: ExitStatus) -> i32 {
        status
            .code()
            .unwrap_or_else(|| 128 + status.signal().unwrap_or(0))
    }
}

// ---- Windows ConPTY implementation ----

#[cfg(windows)]
mod imp {
    use super::Size;
    use std::collections::BTreeMap;
    use std::ffi::OsStr;
    use std::fs::File;
    use std::io::{Error, Write};
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::FromRawHandle;
    use std::process::Command;
    use std::sync::Mutex;
    use std::time::Duration;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Console::{
        ClosePseudoConsole, CreatePseudoConsole, ResizePseudoConsole, COORD, HPCON,
    };
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows_sys::Win32::System::Pipes::CreatePipe;
    use windows_sys::Win32::System::Threading::{
        CreateProcessW, DeleteProcThreadAttributeList, GetExitCodeProcess,
        InitializeProcThreadAttributeList, UpdateProcThreadAttribute, WaitForSingleObject,
        CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT, INFINITE,
        LPPROC_THREAD_ATTRIBUTE_LIST, PROCESS_INFORMATION, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE,
        STARTF_USESTDHANDLES, STARTUPINFOEXW,
    };

    pub struct Master {
        hpcon: Mutex<HPCON>,
        in_write: File,
        out_read: File,
        job: Mutex<isize>,
        pid: u32,
    }

    impl Master {
        pub fn writer(&self) -> Result<File, Error> {
            self.in_write.try_clone()
        }
        pub fn reader(&self) -> Result<File, Error> {
            self.out_read.try_clone()
        }
        pub fn try_clone_probe(&self) -> Result<Probe, Error> {
            Ok(Probe)
        }
        fn close_console(&self) {
            let mut hpcon = crate::host::lock(&self.hpcon);
            if *hpcon != 0 {
                // SAFETY: `hpcon` was created by `CreatePseudoConsole` and is closed once.
                unsafe { ClosePseudoConsole(*hpcon) };
                *hpcon = 0;
            }
        }
        fn terminate_job(&self) {
            let job = *crate::host::lock(&self.job);
            if job != 0 {
                // SAFETY: `job` is a valid Job Object handle owned by `Master`.
                unsafe {
                    let _ = TerminateJobObject(job as HANDLE, 1);
                }
            }
        }
    }

    impl Drop for Master {
        fn drop(&mut self) {
            self.close_console();
            let mut job = crate::host::lock(&self.job);
            if *job != 0 {
                // SAFETY: closing our Job Object handle once.
                unsafe {
                    let _ = CloseHandle(*job as HANDLE);
                }
                *job = 0;
            }
        }
    }

    pub struct Probe;

    pub struct Process {
        pid: u32,
        handle: isize,
    }

    impl Process {
        pub fn id(&self) -> i32 {
            self.pid as i32
        }
        pub fn wait(&mut self) -> i32 {
            if self.handle == 0 {
                return -1;
            }
            let mut code = 0u32;
            // SAFETY: `self.handle` is a valid process handle owned by `Process`.
            unsafe {
                WaitForSingleObject(self.handle as HANDLE, INFINITE);
                let _ = GetExitCodeProcess(self.handle as HANDLE, &raw mut code);
                let _ = CloseHandle(self.handle as HANDLE);
            }
            self.handle = 0;
            code as i32
        }
    }

    impl Drop for Process {
        fn drop(&mut self) {
            if self.handle != 0 {
                // SAFETY: closing remaining owned process handle.
                unsafe {
                    let _ = CloseHandle(self.handle as HANDLE);
                }
                self.handle = 0;
            }
        }
    }

    pub struct Pty {
        pub master: Master,
        pub child: Process,
    }

    fn quote_win_arg(arg: &str) -> String {
        if !arg.is_empty()
            && !arg
                .chars()
                .any(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '"'))
        {
            return arg.to_owned();
        }
        let mut out = String::from("\"");
        let mut backslashes = 0usize;
        for ch in arg.chars() {
            match ch {
                '\\' => backslashes += 1,
                '"' => {
                    for _ in 0..backslashes * 2 + 1 {
                        out.push('\\');
                    }
                    out.push('"');
                    backslashes = 0;
                }
                other => {
                    for _ in 0..backslashes {
                        out.push('\\');
                    }
                    backslashes = 0;
                    out.push(other);
                }
            }
        }
        for _ in 0..backslashes * 2 {
            out.push('\\');
        }
        out.push('"');
        out
    }

    fn build_cmdline(command: &Command) -> Vec<u16> {
        let mut parts = Vec::new();
        parts.push(quote_win_arg(&command.get_program().to_string_lossy()));
        for arg in command.get_args() {
            parts.push(quote_win_arg(&arg.to_string_lossy()));
        }
        parts
            .join(" ")
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect()
    }

    fn build_env_block(command: &Command) -> Vec<u16> {
        // Windows requires case-insensitively sorted `KEY=VALUE\0...\0` UTF-16 block.
        let mut entries: BTreeMap<String, (String, String)> = BTreeMap::new();
        for (k, v) in command.get_envs() {
            let key = k.to_string_lossy().into_owned();
            if let Some(val) = v {
                entries.insert(
                    key.to_uppercase(),
                    (key, val.to_string_lossy().into_owned()),
                );
            } else {
                entries.remove(&key.to_uppercase());
            }
        }
        // Guarantee SystemRoot & ComSpec exist so PowerShell/cmd/WinSock always initialize.
        for essential in ["SYSTEMROOT", "COMSPEC", "WINDIR"] {
            if !entries.contains_key(essential) {
                if let Ok(val) = std::env::var(essential) {
                    entries.insert(essential.into(), (essential.into(), val));
                }
            }
        }
        let mut block = Vec::new();
        for (_, (k, v)) in entries {
            block.extend(k.encode_utf16());
            block.push(b'=' as u16);
            block.extend(v.encode_utf16());
            block.push(0);
        }
        block.push(0);
        block
    }

    pub fn spawn(command: Command, size: Size) -> Result<Pty, Error> {
        let mut pty_in_read: HANDLE = std::ptr::null_mut();
        let mut pty_in_write: HANDLE = std::ptr::null_mut();
        let mut pty_out_read: HANDLE = std::ptr::null_mut();
        let mut pty_out_write: HANDLE = std::ptr::null_mut();

        // SAFETY: creating two standard anonymous pipes.
        unsafe {
            if CreatePipe(
                &raw mut pty_in_read,
                &raw mut pty_in_write,
                std::ptr::null(),
                0,
            ) == 0
            {
                return Err(Error::last_os_error());
            }
            if CreatePipe(
                &raw mut pty_out_read,
                &raw mut pty_out_write,
                std::ptr::null(),
                0,
            ) == 0
            {
                let err = Error::last_os_error();
                let _ = CloseHandle(pty_in_read);
                let _ = CloseHandle(pty_in_write);
                return Err(err);
            }
        }

        let coord = COORD {
            X: size.columns.max(2) as i16,
            Y: size.rows.max(1) as i16,
        };
        let mut hpcon: HPCON = 0;
        // SAFETY: pipe handles are valid; ConPTY duplicates them on success.
        let hr =
            unsafe { CreatePseudoConsole(coord, pty_in_read, pty_out_write, 0, &raw mut hpcon) };
        // Close our copies of the ConPTY-side pipe ends immediately.
        // SAFETY: closing handles we created above.
        unsafe {
            let _ = CloseHandle(pty_in_read);
            let _ = CloseHandle(pty_out_write);
        }
        if hr != 0 {
            // SAFETY: cleaning up remaining pipe ends on ConPTY creation failure.
            unsafe {
                let _ = CloseHandle(pty_in_write);
                let _ = CloseHandle(pty_out_read);
            }
            return Err(Error::from_raw_os_error(hr));
        }

        let mut attr_size: usize = 0;
        // SAFETY: querying required buffer size for 1 thread attribute.
        unsafe {
            let _ =
                InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &raw mut attr_size);
        }
        let mut attr_buf = vec![0u8; attr_size.max(64)];
        let attr_list = attr_buf.as_mut_ptr() as LPPROC_THREAD_ATTRIBUTE_LIST;
        // SAFETY: initializing attribute list inside `attr_buf` and attaching `hpcon`.
        let attr_ok = unsafe {
            InitializeProcThreadAttributeList(attr_list, 1, 0, &raw mut attr_size) != 0
                && UpdateProcThreadAttribute(
                    attr_list,
                    0,
                    PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
                    hpcon as *const core::ffi::c_void,
                    std::mem::size_of::<HPCON>(),
                    std::ptr::null_mut(),
                    std::ptr::null(),
                ) != 0
        };
        if !attr_ok {
            let err = Error::last_os_error();
            // SAFETY: cleaning up resources after attribute setup failure.
            unsafe {
                ClosePseudoConsole(hpcon);
                let _ = CloseHandle(pty_in_write);
                let _ = CloseHandle(pty_out_read);
            }
            return Err(err);
        }

        // SAFETY: `STARTUPINFOEXW` is a plain Win32 C struct zero-initialized before setting `cb`.
        let mut si: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
        si.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
        // Setting STARTF_USESTDHANDLES with NULL handles prevents inheriting parent `Stdio::null()`
        // and lets ConPTY bind stdin/stdout/stderr to the pseudo console.
        si.StartupInfo.dwFlags |= STARTF_USESTDHANDLES;
        si.lpAttributeList = attr_list;

        let mut cmdline = build_cmdline(&command);
        let env_block = build_env_block(&command);
        let cwd_wide: Option<Vec<u16>> = command
            .get_current_dir()
            .filter(|dir| !dir.as_os_str().is_empty())
            .map(|dir| {
                OsStr::new(dir)
                    .encode_wide()
                    .chain(std::iter::once(0))
                    .collect()
            });
        let cwd_ptr = cwd_wide.as_ref().map_or(std::ptr::null(), |w| w.as_ptr());

        // SAFETY: `PROCESS_INFORMATION` is a plain Win32 C struct filled by `CreateProcessW`.
        let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: `cmdline`, `env_block`, `cwd_wide`, and `si` remain valid for the duration of `CreateProcessW`.
        let created = unsafe {
            CreateProcessW(
                std::ptr::null(),
                cmdline.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
                env_block.as_ptr().cast(),
                cwd_ptr,
                &raw const si.StartupInfo,
                &raw mut pi,
            ) != 0
        };
        // SAFETY: attribute list is no longer needed once `CreateProcessW` returns.
        unsafe { DeleteProcThreadAttributeList(attr_list) };

        if !created {
            let err = Error::last_os_error();
            // SAFETY: cleaning up ConPTY & pipes on process spawn failure.
            unsafe {
                ClosePseudoConsole(hpcon);
                let _ = CloseHandle(pty_in_write);
                let _ = CloseHandle(pty_out_read);
            }
            return Err(err);
        }

        // SAFETY: closing thread handle; attaching child to a kill-on-close Job Object.
        let job_handle = unsafe {
            let _ = CloseHandle(pi.hThread);
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if !job.is_null() {
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let _ = SetInformationJobObject(
                    job,
                    JobObjectExtendedLimitInformation,
                    (&raw const info).cast(),
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                );
                if AssignProcessToJobObject(job, pi.hProcess) == 0 {
                    let _ = CloseHandle(job);
                    0isize
                } else {
                    job as isize
                }
            } else {
                0isize
            }
        };

        // SAFETY: `pty_in_write` and `pty_out_read` are valid, exclusively owned OS handles.
        let (in_write, out_read) = unsafe {
            (
                File::from_raw_handle(pty_in_write.cast()),
                File::from_raw_handle(pty_out_read.cast()),
            )
        };

        Ok(Pty {
            master: Master {
                hpcon: Mutex::new(hpcon),
                in_write,
                out_read,
                job: Mutex::new(job_handle),
                pid: pi.dwProcessId,
            },
            child: Process {
                pid: pi.dwProcessId,
                handle: pi.hProcess as isize,
            },
        })
    }

    pub fn resize(master: &Master, size: Size) -> Result<(), Error> {
        let hpcon = *crate::host::lock(&master.hpcon);
        if hpcon == 0 {
            return Ok(());
        }
        let coord = COORD {
            X: size.columns.max(2) as i16,
            Y: size.rows.max(1) as i16,
        };
        // SAFETY: `hpcon` is an active pseudo console handle guarded by `master.hpcon`.
        let hr = unsafe { ResizePseudoConsole(hpcon, coord) };
        if hr == 0 {
            Ok(())
        } else {
            Err(Error::from_raw_os_error(hr))
        }
    }

    fn snapshot_processes() -> Vec<(u32, u32, String)> {
        let mut out = Vec::new();
        // SAFETY: standard Win32 ToolHelp process snapshot.
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap == INVALID_HANDLE_VALUE || snap.is_null() {
                return out;
            }
            let mut entry: PROCESSENTRY32W = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            if Process32FirstW(snap, &raw mut entry) != 0 {
                loop {
                    let len = entry
                        .szExeFile
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(entry.szExeFile.len());
                    let raw = String::from_utf16_lossy(&entry.szExeFile[..len]);
                    let clean = raw
                        .strip_suffix(".exe")
                        .or_else(|| raw.strip_suffix(".EXE"))
                        .unwrap_or(&raw)
                        .to_owned();
                    out.push((entry.th32ProcessID, entry.th32ParentProcessID, clean));
                    if Process32NextW(snap, &raw mut entry) == 0 {
                        break;
                    }
                }
            }
            let _ = CloseHandle(snap);
        }
        out
    }

    pub fn foreground(master: &Master) -> Option<i32> {
        let kids = jobs(master.pid as i32);
        kids.last().copied().or(Some(master.pid as i32))
    }

    pub fn send_signal(master: &Master, shell: i32, name: &str) -> Result<(), &'static str> {
        match name.trim_start_matches("SIG") {
            "INT" => {
                if let Ok(mut w) = master.writer() {
                    let _ = w.write_all(&[0x03]);
                }
                Ok(())
            }
            "HUP" | "TERM" | "KILL" | "QUIT" => {
                stop_terminal(master, shell, Duration::from_millis(500));
                Ok(())
            }
            "WINCH" | "CONT" | "USR1" | "USR2" => Ok(()),
            _ => Err("Unknown signal"),
        }
    }

    pub fn stop_terminal(master: &Master, shell: i32, _patience: Duration) {
        master.terminate_job();
        master.close_console();
        crate::platform::kill_tree(shell as u32, true);
    }

    pub fn reads_keys_probe(_probe: &Probe) -> bool {
        true
    }

    pub fn name(process: i32) -> Option<String> {
        if process <= 0 {
            return None;
        }
        let target = process as u32;
        snapshot_processes()
            .into_iter()
            .find(|(pid, _, _)| *pid == target)
            .map(|(_, _, name)| name)
    }

    pub fn command(process: i32) -> Option<String> {
        name(process)
    }

    pub fn children(process: i32) -> Vec<i32> {
        if process <= 0 {
            return Vec::new();
        }
        let parent = process as u32;
        snapshot_processes()
            .into_iter()
            .filter(|(_, ppid, name)| *ppid == parent && !name.eq_ignore_ascii_case("conhost"))
            .map(|(pid, _, _)| pid as i32)
            .collect()
    }

    pub fn folder(_process: i32) -> Option<String> {
        None
    }

    pub fn jobs(shell: i32) -> Vec<i32> {
        children(shell)
    }
}

pub use imp::{
    command, folder, foreground, jobs, name, reads_keys_probe, resize, send_signal, spawn,
    stop_terminal, Master, Process,
};

#[allow(dead_code)]
fn _keep_imports(_: Error, _: Command, _: Duration) {}

#[cfg(all(test, unix))]
mod tests {
    use super::imp::{arguments, script};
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
