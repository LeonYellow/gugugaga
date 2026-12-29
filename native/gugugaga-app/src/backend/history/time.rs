//! Timestamps, calendar days and short clock descriptions for transcripts and usage windows.

use serde_json::Value;

pub const DAY_MS: i64 = 86_400_000;

pub fn now_ms() -> i64 {
    super::super::now() as i64
}

/// Parses an ISO-8601 timestamp or Unix epoch (seconds or milliseconds) into epoch milliseconds.
pub fn parse_timestamp_ms(value: &Value) -> Option<i64> {
    if let Some(n) = value.as_i64() {
        return epoch_from_number(n);
    }
    if let Some(f) = value.as_f64() {
        if f.is_finite() && f > 0.0 {
            return epoch_from_number(f as i64);
        }
        return None;
    }
    let text = value.as_str()?.trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(n) = text.parse::<i64>() {
        return epoch_from_number(n);
    }
    parse_iso_ms(text)
}

fn epoch_from_number(n: i64) -> Option<i64> {
    if n <= 0 {
        return None;
    }
    if n >= 1_000_000_000_000 {
        Some(n)
    } else if n >= 1_000_000_000 {
        n.checked_mul(1000)
    } else {
        Some(n)
    }
}

/// Parses `YYYY-MM-DD[T ]HH:MM:SS[.fff...][Z|+HH:MM|-HH:MM|+HHMM|-HHMM]`.
pub fn parse_iso_ms(text: &str) -> Option<i64> {
    let b = text.as_bytes();
    if b.len() < 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let year: i64 = text.get(0..4)?.parse().ok()?;
    let month: u32 = text.get(5..7)?.parse().ok()?;
    let day: u32 = text.get(8..10)?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let days = days_from_civil(year, month, day);
    if b.len() == 10 {
        return days.checked_mul(DAY_MS);
    }
    if b.len() < 19 || (b[10] != b'T' && b[10] != b't' && b[10] != b' ') {
        return None;
    }
    if b[13] != b':' || b[16] != b':' {
        return None;
    }
    let hour: i64 = text.get(11..13)?.parse().ok()?;
    let minute: i64 = text.get(14..16)?.parse().ok()?;
    let second: i64 = text.get(17..19)?.parse().ok()?;
    if !(0..=23).contains(&hour) || !(0..=59).contains(&minute) || !(0..=60).contains(&second) {
        return None;
    }
    let mut pos = 19;
    let mut millis: i64 = 0;
    if b.get(pos) == Some(&b'.') {
        pos += 1;
        let start = pos;
        while pos < b.len() && b[pos].is_ascii_digit() {
            pos += 1;
        }
        let frac = text.get(start..pos)?;
        let mut scale = 100_i64;
        for byte in frac.bytes().take(3) {
            millis += i64::from(byte - b'0') * scale;
            scale /= 10;
        }
    }
    let offset_sec = match b.get(pos) {
        None | Some(b'Z' | b'z') => 0_i64,
        Some(sign @ (b'+' | b'-')) => {
            let rest = text.get(pos + 1..)?;
            let (oh, om) = if rest.len() >= 5 && rest.as_bytes()[2] == b':' {
                (
                    rest.get(0..2)?.parse::<i64>().ok()?,
                    rest.get(3..5)?.parse::<i64>().ok()?,
                )
            } else if rest.len() >= 4 {
                (
                    rest.get(0..2)?.parse::<i64>().ok()?,
                    rest.get(2..4)?.parse::<i64>().ok()?,
                )
            } else {
                return None;
            };
            let secs = oh * 3600 + om * 60;
            if *sign == b'-' {
                -secs
            } else {
                secs
            }
        }
        _ => return None,
    };
    let total_sec = days * 86_400 + hour * 3600 + minute * 60 + second - offset_sec;
    total_sec.checked_mul(1000)?.checked_add(millis)
}

/// Formats epoch milliseconds as UTC ISO-8601 (`YYYY-MM-DDTHH:MM:SS.mmmZ`).
pub fn format_iso_ms(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let millis = ms.rem_euclid(1000);
    let days = secs.div_euclid(86_400);
    let tod = secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = tod / 3600;
    let minute = (tod % 3600) / 60;
    let second = tod % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

/// Calendar day (`YYYY-MM-DD`) in the user's local timezone.
pub fn local_day_string(ms: i64) -> String {
    let (y, m, d, _, _, _) = local_parts(ms);
    format!("{y:04}-{m:02}-{d:02}")
}

pub fn today_local_day() -> String {
    local_day_string(now_ms())
}

/// Inclusive earliest `YYYY-MM-DD` day for a usage range (`7d`, `30d`, `90d`, `all`).
pub fn cutoff_day(range: &str, now: i64) -> Option<String> {
    let days = match range {
        "7d" => 7_i64,
        "30d" => 30,
        "90d" => 90,
        _ => return None,
    };
    let (y, m, d, _, _, _) = local_parts(now);
    let civil = days_from_civil(i64::from(y), m, d) - (days - 1);
    let (cy, cm, cd) = civil_from_days(civil);
    Some(format!("{cy:04}-{cm:02}-{cd:02}"))
}

/// Short human-readable reset clock, such as `2:30 PM` today or `Thu 2:30 PM` later in the week.
pub fn format_reset_clock(resets_at_ms: i64, now: i64) -> String {
    let (ry, rm, rd, rh, rmin, rwday) = local_parts(resets_at_ms);
    let (ny, nm, nd, _, _, _) = local_parts(now);
    let (h12, ampm) = match rh {
        0 => (12, "AM"),
        1..=11 => (rh, "AM"),
        12 => (12, "PM"),
        _ => (rh - 12, "PM"),
    };
    let clock = if rmin == 0 {
        format!("{h12} {ampm}")
    } else {
        format!("{h12}:{rmin:02} {ampm}")
    };
    if (ry, rm, rd) == (ny, nm, nd) {
        return clock;
    }
    let days_away = days_from_civil(i64::from(ry), rm, rd) - days_from_civil(i64::from(ny), nm, nd);
    const WDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    if (1..7).contains(&days_away) {
        let wd = WDAYS.get(rwday as usize).copied().unwrap_or("Day");
        format!("{wd} {clock}")
    } else {
        let mon = MONTHS
            .get((rm.saturating_sub(1)) as usize)
            .copied()
            .unwrap_or("Mon");
        format!("{mon} {rd}")
    }
}

#[cfg(unix)]
fn local_parts(ms: i64) -> (i32, u32, u32, u32, u32, u32) {
    let secs = ms.div_euclid(1000) as libc::time_t;
    let mut tm = std::mem::MaybeUninit::<libc::tm>::zeroed();
    // SAFETY: `secs` and `tm` are valid pointers for the duration of the call; `localtime_r` is thread-safe.
    let ptr = unsafe { libc::localtime_r(&secs, tm.as_mut_ptr()) };
    if ptr.is_null() {
        return utc_parts(ms);
    }
    // SAFETY: `localtime_r` returned non-null, so `tm` is fully initialized.
    let tm = unsafe { tm.assume_init() };
    (
        tm.tm_year + 1900,
        (tm.tm_mon + 1).max(1) as u32,
        tm.tm_mday.max(1) as u32,
        tm.tm_hour.clamp(0, 23) as u32,
        tm.tm_min.clamp(0, 59) as u32,
        tm.tm_wday.clamp(0, 6) as u32,
    )
}

#[cfg(not(unix))]
fn local_parts(ms: i64) -> (i32, u32, u32, u32, u32, u32) {
    utc_parts(ms)
}

fn utc_parts(ms: i64) -> (i32, u32, u32, u32, u32, u32) {
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let tod = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    let wday = (days + 4).rem_euclid(7) as u32;
    (
        y as i32,
        m,
        d,
        (tod / 3600) as u32,
        ((tod % 3600) / 60) as u32,
        wday,
    )
}

/// Howard Hinnant's civil-to-days algorithm (days since 1970-01-01).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = (y - era * 400) as u64;
    let m = u64::from(month);
    let d = u64::from(day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

/// Howard Hinnant's days-to-civil algorithm.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (y + i64::from(m <= 2), m as u32, d as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn round_trips_iso_timestamps() {
        for sample in [
            "1970-01-01T00:00:00.000Z",
            "2024-02-29T23:59:59.987Z",
            "2026-12-25T11:47:44.123Z",
        ] {
            let ms = parse_iso_ms(sample).unwrap();
            assert_eq!(format_iso_ms(ms), sample);
        }
    }

    #[test]
    fn parses_offsets_and_numeric_epochs() {
        assert_eq!(
            parse_iso_ms("2026-06-01T08:00:00+08:00"),
            parse_iso_ms("2026-06-01T00:00:00Z")
        );
        assert_eq!(
            parse_iso_ms("2026-06-01T00:00:00-05:00"),
            parse_iso_ms("2026-06-01T05:00:00Z")
        );
        assert_eq!(
            parse_timestamp_ms(&json!(1_700_000_000)),
            Some(1_700_000_000_000)
        );
        assert_eq!(
            parse_timestamp_ms(&json!(1_700_000_000_456_i64)),
            Some(1_700_000_000_456)
        );
        assert_eq!(parse_timestamp_ms(&json!("not-a-date")), None);
    }

    #[test]
    fn computes_inclusive_range_cutoffs() {
        let base = parse_iso_ms("2026-03-05T12:00:00Z").unwrap();
        assert_eq!(cutoff_day("all", base), None);
        let d7 = cutoff_day("7d", base).unwrap();
        assert_eq!(d7.len(), 10);
        assert!(d7 < local_day_string(base));
    }
}
