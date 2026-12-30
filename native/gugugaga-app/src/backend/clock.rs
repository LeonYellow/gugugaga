//! Cross-platform wall-clock local time conversion.

/// A moment, in milliseconds since 1970, as the user's clock and calendar show it.
pub fn local(at: u64) -> crate::platform::LocalTime {
    crate::platform::local_time((at / 1000) as i64)
}
