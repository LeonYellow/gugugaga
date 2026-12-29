//! Terminals live in a process of their own, so they outlast the app: quit it, update it or lose it
//! to a crash, and what runs in them goes on. [`host`] is that process and [`link`] the app's end.

mod frame;
pub mod host;
pub mod link;
mod program;
mod pty;
mod screen;

/// Starts this program as the terminal process: `gugugaga-app --terminals <socket>`.
pub const ARGUMENT: &str = "--terminals";
/// Part of the socket's name. Raise it when an older terminal process could not be understood.
pub const VERSION: u32 = 1;

/// Fingerprint of the running executable so a rebuilt app can detect a stale terminal host.
pub(super) fn exe_stamp() -> String {
    let Ok(exe) = std::env::current_exe() else {
        return String::new();
    };
    let Ok(meta) = std::fs::metadata(exe) else {
        return String::new();
    };
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .unwrap_or_default();
    format!(
        "{}:{}:{}",
        mtime.as_secs(),
        mtime.subsec_nanos(),
        meta.len()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exe_stamp_is_stable() {
        let first = exe_stamp();
        assert!(!first.is_empty());
        assert_eq!(first, exe_stamp());
    }
}
