//! Wall-clock local time conversion on macOS.

/// A moment, in milliseconds since 1970, as the user's clock and calendar show it.
pub fn local(at: u64) -> libc::tm {
    let seconds = (at / 1000) as libc::time_t;
    // SAFETY: every field is a number or a pointer that may be null, and the call fills them in.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: both point to values of the right type that live until the call returns.
    unsafe { libc::localtime_r(&seconds, &mut tm) };
    tm
}
