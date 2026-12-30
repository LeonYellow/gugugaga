//! Gives back what chats hold that nobody needs for now. The agent's program takes by far the most and
//! the journal comes next. Both are there again as soon as the chat goes on.

use std::time::Duration;

use super::super::Backend;
use crate::host::lock;

#[cfg(target_os = "macos")]
extern "C" {
    /// Gives freed memory back to the system, which it otherwise only gets when it is short of it.
    fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
}

/// How often running turns are checked for silent stream stalls.
const HEARTBEAT: Duration = Duration::from_secs(5);
/// Longest interval between idle memory sweeps.
const ROUND: Duration = Duration::from_secs(60);

/// How long an agent may have nothing to do before it goes, as the user chose. `None` when it stays.
fn limit(backend: &Backend) -> Option<Duration> {
    let minutes = backend.preferences.setting("nativeChatIdleStopMinutes");
    let minutes = minutes.as_f64().filter(|it| *it >= 0.0).unwrap_or(30.0);
    let limit = Duration::try_from_secs_f64(minutes * 60.0).unwrap_or(Duration::MAX);
    (minutes > 0.0).then_some(limit)
}

pub fn start(backend: &Backend) {
    let own = backend.clone();
    std::thread::spawn(move || {
        let mut last_rest = std::time::Instant::now();
        loop {
            let sweep_every = limit(&own).map_or(ROUND, |it| (it / 4).min(ROUND));
            let sleep_for = sweep_every.min(HEARTBEAT).max(Duration::from_secs(1));
            std::thread::sleep(sleep_for);
            let all: Vec<_> = lock(&own.chats.open).values().cloned().collect();
            for chat in &all {
                chat.check_stall();
            }
            if last_rest.elapsed() >= sweep_every {
                last_rest = std::time::Instant::now();
                let limit = limit(&own);
                if all.iter().filter(|chat| chat.rest(limit)).count() > 0 {
                    #[cfg(target_os = "macos")]
                    // SAFETY: no zone stands for all of them, and no goal for as much as there is.
                    unsafe {
                        malloc_zone_pressure_relief(std::ptr::null_mut(), 0);
                    }
                }
            }
        }
    });
}
