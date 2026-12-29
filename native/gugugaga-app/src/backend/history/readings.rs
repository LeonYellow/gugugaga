//! What agents say themselves of how much of a plan is used up: Claude with each answer it gives in a
//! chat, Antigravity when it is asked. Nobody's login is read for this, and nothing costs anything.

use serde_json::{json, Map, Value};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::time::{Duration, Instant};

use super::super::{finish, programs, Document};
use super::model::{CodexLimitWindow, CodexRateLimits};
use super::parse_codex::parse_codex_rate_limits;
use super::time::{now_ms, parse_timestamp_ms};

const SESSION_MINUTES: u64 = 300;
const WEEKLY_MINUTES: u64 = 10_080;
/// Antigravity is asked again after this long, and waited for no longer than that.
const AGAIN: i64 = 5 * 60 * 1000;
const PATIENCE: Duration = Duration::from_secs(30);
/// Before this version Antigravity could open a browser to sign in when asked for its quota.
const QUIET_SINCE: [u64; 3] = [1, 5, 22];

pub struct Readings {
    /// What each agent said last, for after a restart too.
    kept: Document,
    asking: AtomicBool,
    asked: AtomicI64,
}

/// A part of a plan: how much of it is used up, how long it lasts, and when it starts over.
fn window(used: f64, minutes: u64, resets: Option<i64>) -> Value {
    json!({
        "usedPercent": used.clamp(0.0, 100.0), "windowMinutes": minutes,
        "resetsAt": resets, "resetDescription": null,
    })
}

/// A share as agents give it: a part of one, or of a hundred.
fn percent(share: &Value) -> Option<f64> {
    let share = share.as_f64().filter(|it| it.is_finite())?;
    Some(if share <= 1.0 { share * 100.0 } else { share })
}

/// A moment in milliseconds, given in seconds, in milliseconds or in words.
fn moment(told: &Value) -> Option<i64> {
    parse_timestamp_ms(told).filter(|it| *it > 0)
}

/// The parts of the plan Claude tells of with an answer, by the names it has for them.
pub fn claude_windows(info: &Value) -> Vec<(String, Value)> {
    let minutes = |name: &str| {
        if name.starts_with("five_hour") {
            SESSION_MINUTES
        } else {
            WEEKLY_MINUTES
        }
    };
    let one = |name: &str, about: &Value| {
        let used = percent(&about["utilization"])?;
        let resets = moment(&about["resetsAt"]);
        Some((name.to_owned(), window(used, minutes(name), resets)))
    };
    let all = info["unifiedWindows"].as_object().into_iter().flatten();
    let all: Vec<_> = all.filter_map(|(name, about)| one(name, about)).collect();
    if !all.is_empty() {
        return all;
    }
    // Older ones only tell of the part that is closest to its end.
    let name = info["rateLimitType"].as_str().unwrap_or_default();
    let known = matches!(name, "five_hour" | "seven_day");
    one(name, info).filter(|_| known).into_iter().collect()
}

/// What Antigravity answers when asked for its quota: every part of it, and of those for its own
/// models the ones that are used up most.
pub fn antigravity_reading(answer: &Value) -> Option<Value> {
    let command = &answer["command"];
    if answer["status"] != "SUCCESS" || command["name"] != "usage" {
        return None;
    }
    let mut buckets = Vec::new();
    for group in command["data"]["groups"].as_array()? {
        let Some(name) = group["name"].as_str().filter(|it| !it.is_empty()) else {
            continue;
        };
        let enabled: Vec<&Value> = group["buckets"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|part| {
                part["disabled"] != true
                    && part["id"].is_string()
                    && part["remaining_fraction"]
                        .as_f64()
                        .is_some_and(f64::is_finite)
            })
            .collect();
        let siblings = enabled.len();
        for part in enabled {
            let (Some(id), Some(left)) = (part["id"].as_str(), part["remaining_fraction"].as_f64())
            else {
                continue;
            };
            let minutes = match part["window"].as_str() {
                Some("weekly") => WEEKLY_MINUTES,
                Some("5h") => SESSION_MINUTES,
                _ => 0,
            };
            let used = ((1.0 - left) * 100.0).round();
            let win_name = part["name"].as_str().filter(|it| !it.is_empty());
            let short_win = win_name.map(|n| {
                n.strip_suffix(" Remaining")
                    .or_else(|| n.strip_suffix(" remaining"))
                    .unwrap_or(n)
                    .trim()
            });
            let display = match (siblings > 1, short_win) {
                (true, Some(label)) if !label.is_empty() => format!("{name} · {label}"),
                _ => name.to_owned(),
            };
            let mut bucket = window(used, minutes, moment(&part["reset_time"]));
            bucket["id"] = json!(id);
            bucket["name"] = json!(display);
            bucket["group"] = json!(name);
            if let Some(wn) = win_name {
                bucket["windowName"] = json!(wn);
            }
            bucket["models"] = group["description"].clone();
            buckets.push(bucket);
        }
    }
    let is_own = |it: &&Value| it["id"].as_str().is_some_and(|id| id.starts_with("gemini"));
    let own: Vec<&Value> = buckets.iter().filter(is_own).collect();
    let counted: Vec<&Value> = if own.is_empty() {
        buckets.iter().collect()
    } else {
        own
    };
    let most = |minutes: u64| {
        let all = counted.iter().filter(|it| it["windowMinutes"] == minutes);
        let used = |it: &&&Value| it["usedPercent"].as_f64().unwrap_or(0.0);
        let worst = all.max_by(|a, b| used(a).total_cmp(&used(b)));
        worst.map_or(Value::Null, |it| {
            let resets = it["resetsAt"].as_i64();
            window(used(&it), minutes, resets)
        })
    };
    let (session, weekly) = (most(SESSION_MINUTES), most(WEEKLY_MINUTES));
    Some(json!({ "session": session, "weekly": weekly, "buckets": buckets }))
}

/// Whether a version of Antigravity is new enough to be asked without a browser opening.
fn is_quiet(version: &str) -> bool {
    let numbers = version.split(|it: char| !it.is_ascii_digit());
    let numbers: Vec<u64> = numbers.filter_map(|it| it.parse().ok()).take(3).collect();
    numbers.len() == 3 && numbers.as_slice() >= QUIET_SINCE.as_slice()
}

/// What a program of Antigravity prints, within the time it is given.
fn agy(home: &Path, arguments: &[&str], patience: Duration) -> Option<String> {
    let mut command = programs::command("agy");
    command
        .args(arguments)
        .env("HOME", home)
        .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        // It can start helpers of its own, which must not stay behind.
        .process_group(0);
    let began = Instant::now();
    let child = command.spawn().ok()?;
    let group = child.id() as i32;
    let ended = finish::wait(child, 1 << 20, |_| began.elapsed() > patience);
    // SAFETY: the group is the one this program was just put in, and nobody else is in it.
    unsafe { libc::killpg(group, libc::SIGKILL) };
    let ended = ended.ok()?;
    ended.status.filter(|it| it.success())?;
    Some(String::from_utf8_lossy(&ended.stdout).into_owned())
}

/// Asks Antigravity for its quota, which takes some seconds. Nothing when it is not signed in.
pub fn ask_antigravity(home: &Path) -> Option<Value> {
    if !home.join(".gemini/antigravity-cli").is_dir() {
        return None;
    }
    programs::find("agy")?;
    let version = agy(home, &["--version"], Duration::from_secs(5))?;
    if !is_quiet(&version) {
        return None;
    }
    let printed = agy(home, &["usage", "--output-format", "json"], PATIENCE)?;
    let answer = printed
        .lines()
        .rev()
        .find(|it| it.trim().starts_with('{'))?;
    antigravity_reading(&serde_json::from_str(answer.trim()).ok()?)
}

impl Readings {
    pub fn open(state: &Path) -> Self {
        Self {
            kept: Document::open(state, "limits", || json!({})),
            asking: AtomicBool::new(false),
            asked: AtomicI64::new(0),
        }
    }

    pub fn flush(&self) {
        self.kept.flush();
    }

    /// Claude told of its plan with an answer. True when that is news.
    pub fn heard_claude(&self, info: &Value) -> bool {
        let told = claude_windows(info);
        if told.is_empty() {
            return false;
        }
        self.kept.change(|all| {
            let own = &mut all["claude"];
            if !own["windows"].is_object() {
                own["windows"] = json!({});
            }
            let mut changed = false;
            for (name, window) in told {
                changed |= own["windows"][&name] != window;
                own["windows"][&name] = window;
            }
            own["at"] = json!(now_ms());
            changed
        })
    }

    /// What kind of account Claude is signed in with, as it says when it starts.
    pub fn claude_account(&self, account: &Value) {
        let plan = account["subscriptionType"].as_str().unwrap_or_default();
        self.kept.change(|all| {
            if all["claude"]["plan"] != plan {
                all["claude"]["plan"] = json!(plan);
            }
        });
    }

    /// Codex told of its limits during a chat. True when anything changed.
    pub fn heard_codex(&self, raw: &Value) -> bool {
        let Some(parsed) = parse_codex_rate_limits(raw, now_ms()) else {
            return false;
        };
        let win = |w: &Option<CodexLimitWindow>| {
            w.as_ref().map(|w| {
                json!({
                    "usedPercent": w.used_percent,
                    "windowDurationMins": w.window_minutes,
                    "resetsAt": w.resets_at_ms,
                })
            })
        };
        let entry = json!({
            "primary": win(&parsed.primary),
            "secondary": win(&parsed.secondary),
            "planType": parsed.plan_type,
            "credits": parsed.credits,
        });
        self.kept.change(|all| {
            let changed = all["codex"]["data"] != entry;
            all["codex"] = json!({ "at": parsed.observed_at_ms, "data": entry });
            changed
        })
    }

    pub fn codex(&self) -> Option<CodexRateLimits> {
        let kept = self.kept.read()["codex"].clone();
        parse_codex_rate_limits(&kept["data"], kept["at"].as_i64()?)
    }

    /// The parts of what an agent said that are not over yet, by their names.
    fn current(&self, agent: &str, part: &str) -> Map<String, Value> {
        let all = self.kept.read()[agent][part].clone();
        let all = all.as_object().cloned().unwrap_or_default();
        let lasts = |it: &Value| it["resetsAt"].as_i64().is_none_or(|at| at > now_ms());
        all.into_iter().filter(|it| lasts(&it.1)).collect()
    }

    /// Claude's plan as the interface wants it, with what today would have cost besides.
    pub fn claude(&self, spend: Option<Value>) -> Value {
        let mut windows = self.current("claude", "windows");
        let (session, weekly) = (windows.remove("five_hour"), windows.remove("seven_day"));
        let buckets: Vec<Value> = windows
            .into_iter()
            .map(|(name, mut window)| {
                window["id"] = json!(name);
                window
            })
            .collect();
        let known = session.is_some() || weekly.is_some() || !buckets.is_empty();
        let kept = self.kept.read()["claude"].clone();
        let plan = kept["plan"].as_str().filter(|it| !it.is_empty());
        json!({
            "provider": "claude",
            "session": session, "weekly": weekly, "buckets": buckets,
            "updatedAt": if known { kept["at"].clone() } else { json!(now_ms()) },
            "error": null,
            "status": if known { "ok" } else { "unavailable" },
            "planType": plan,
            "usageMetadata": {
                "source": if known { json!("live") } else { Value::Null },
                "failureKind": if known { Value::Null } else { json!("usage-unavailable") },
                // Only somebody without a plan pays by what is used.
                "apiKeyBilling": plan.is_none() && spend.is_some(),
            },
            "apiSpend": spend,
        })
    }

    pub fn antigravity(&self) -> Value {
        let kept = self.kept.read()["antigravity"].clone();
        let lasts = |it: &&Value| it["resetsAt"].as_i64().is_none_or(|at| at > now_ms());
        let part = |name: &str| Some(&kept[name]).filter(|it| it.is_object()).filter(lasts);
        let buckets = kept["buckets"].as_array().into_iter().flatten();
        let buckets: Vec<&Value> = buckets.filter(lasts).collect();
        let known = !buckets.is_empty();
        json!({
            "provider": "antigravity",
            "session": part("session"), "weekly": part("weekly"), "buckets": buckets,
            "updatedAt": kept["at"].as_i64().unwrap_or(0),
            "error": null,
            "status": if known { "ok" } else { "unavailable" },
            "usageMetadata": if known {
                json!({ "source": "cli" })
            } else {
                json!({ "failureKind": "cli-unavailable" })
            },
        })
    }

    /// Whether Antigravity should be asked for its quota: that was a while ago, or it has to be `now`,
    /// and nobody is asking already. Whoever hears yes has to [`Self::keep_antigravity`] the answer.
    pub fn begins_asking(&self, now: bool) -> bool {
        let since = now_ms() - self.asked.load(Ordering::Acquire);
        if (!now && since < AGAIN) || self.asking.swap(true, Ordering::AcqRel) {
            return false;
        }
        self.asked.store(now_ms(), Ordering::Release);
        true
    }

    /// Keeps what Antigravity said. Without an answer what it said before stays.
    pub fn keep_antigravity(&self, reading: Option<Value>) -> bool {
        self.asking.store(false, Ordering::Release);
        let Some(mut reading) = reading else {
            return false;
        };
        reading["at"] = json!(now_ms());
        self.kept.change(|all| all["antigravity"] = reading);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_claude_tells_of_its_plan() {
        let info = json!({
            "status": "allowed_warning", "rateLimitType": "seven_day", "utilization": 0.91,
            "resetsAt": 1_798_484_400,
            "unifiedWindows": {
                "five_hour": { "utilization": 0.85, "resetsAt": 1_798_475_400, "status": "allowed" },
                "seven_day": { "utilization": 0.91, "resetsAt": 1_798_484_400 },
                "seven_day_opus": { "utilization": 12.5 },
                "odd": { "status": "allowed" },
            },
        });
        let all = claude_windows(&info);
        let of = |name: &str| {
            all.iter()
                .find(|it| it.0 == name)
                .map(|it| it.1.clone())
                .unwrap()
        };
        assert_eq!(all.len(), 3);
        assert_eq!(of("five_hour"), window(85.0, 300, Some(1_798_475_400_000)));
        assert_eq!(
            of("seven_day"),
            window(91.0, 10_080, Some(1_798_484_400_000))
        );
        assert_eq!(of("seven_day_opus"), window(12.5, 10_080, None));
        // Without the parts, the one it is about is all there is.
        let old =
            json!({ "rateLimitType": "five_hour", "utilization": 0.5, "resetsAt": 1_798_475_400 });
        assert_eq!(
            claude_windows(&old),
            [(
                "five_hour".into(),
                window(50.0, 300, Some(1_798_475_400_000))
            )]
        );
        assert!(
            claude_windows(&json!({ "rateLimitType": "overage", "utilization": 0.5 })).is_empty()
        );
        assert!(claude_windows(&json!({})).is_empty());
    }

    #[test]
    fn reads_what_antigravity_tells_of_its_quota() {
        let part = |id: &str, window: &str, left: f64, resets: &str| json!({ "id": id, "window": window, "remaining_fraction": left, "reset_time": resets });
        let answer = json!({
            "status": "SUCCESS",
            "command": { "name": "usage", "data": { "groups": [
                { "name": "Gemini Models", "description": "Gemini Neon", "buckets": [
                    part("gemini-weekly", "weekly", 0.98, "2027-01-04T13:05:56Z"),
                    part("gemini-5h", "5h", 0.9387, "2026-12-28T17:15:33Z"),
                ] },
                { "name": "Claude and GPT models", "buckets": [
                    part("3p-weekly", "weekly", 0.168, "2026-12-28T16:06:06Z"),
                    { "id": "3p-5h", "window": "5h", "remaining_fraction": 1 },
                    { "id": "off", "window": "5h", "remaining_fraction": 0, "disabled": true },
                ] },
            ] } },
        });
        let read = antigravity_reading(&answer).unwrap();
        let used: Vec<(&str, f64)> = read["buckets"]
            .as_array()
            .unwrap()
            .iter()
            .map(|it| {
                (
                    it["id"].as_str().unwrap(),
                    it["usedPercent"].as_f64().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            used,
            [
                ("gemini-weekly", 2.0),
                ("gemini-5h", 6.0),
                ("3p-weekly", 83.0),
                ("3p-5h", 0.0)
            ]
        );
        // What it shows at a glance is about its own models, not about those of others.
        assert_eq!(read["weekly"]["usedPercent"], 2.0);
        assert_eq!(read["session"]["usedPercent"], 6.0);
        assert_eq!(read["session"]["resetsAt"], 1_798_478_133_000_i64);
        assert_eq!(read["weekly"]["resetsAt"], 1_799_067_956_000_i64);
        assert_eq!(read["buckets"][3]["resetsAt"], Value::Null);
        assert_eq!(read["buckets"][2]["group"], "Claude and GPT models");
        assert!(antigravity_reading(&json!({ "status": "ERROR" })).is_none());
        assert!(
            is_quiet("1.6.4") && is_quiet("agy 1.5.22\n") && !is_quiet("1.5.21") && !is_quiet("?")
        );
    }
}
