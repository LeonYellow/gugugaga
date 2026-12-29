//! How much of a plan is used up, and what today has cost, for each agent that reports it.

use gugugaga_kit::element::*;
use serde_json::Value;

use super::{price, short};
use crate::backend::now;
use crate::desk::parts::*;
use crate::desk::sidebar::{left, since};
use crate::desk::Desk;

fn plan_suffix(entry: &Value) -> String {
    entry["planType"]
        .as_str()
        .filter(|it| !it.is_empty())
        .map(|p| format!(" ({p})"))
        .unwrap_or_default()
}

fn claude_bucket_label(chinese: bool, id: &str) -> String {
    match id {
        "seven_day_opus" => if chinese {
            "Opus 每周额度"
        } else {
            "Opus Weekly"
        }
        .into(),
        "seven_day_sonnet" => if chinese {
            "Sonnet 每周额度"
        } else {
            "Sonnet Weekly"
        }
        .into(),
        "seven_day_oauth_apps" => if chinese {
            "OAuth 每周额度"
        } else {
            "OAuth Weekly"
        }
        .into(),
        other => other.to_owned(),
    }
}

fn window_name(chinese: bool, bucket: &Value) -> String {
    let mins = bucket["windowMinutes"].as_u64().unwrap_or(0);
    if mins >= 10_080 - 60 {
        if chinese {
            "每周额度"
        } else {
            "Weekly Limit"
        }
        .into()
    } else if (240..=360).contains(&mins) {
        if chinese {
            "5 小时额度"
        } else {
            "5-Hour Limit"
        }
        .into()
    } else if let Some(name) = bucket["windowName"].as_str().filter(|s| !s.is_empty()) {
        name.to_owned()
    } else {
        if chinese { "额度" } else { "Limit" }.into()
    }
}

impl Desk {
    fn limit_bar_row(&self, title: &str, about: &str, used: f64, shows_left: bool) -> Element {
        let theme = &self.theme;
        let shown_pct = if shows_left {
            (100.0 - used).clamp(0.0, 100.0)
        } else {
            used.clamp(0.0, 100.0)
        };
        let share = (shown_pct / 100.0).clamp(0.0, 1.0);
        let color = match used {
            it if it >= 90.0 => theme.destructive,
            it if it >= 75.0 => theme.warning,
            _ => theme.foreground,
        };
        let bar = if shown_pct <= 0.0 {
            row([])
                .width(180.0)
                .height(6.0)
                .radius(3.0)
                .background(theme.muted)
        } else {
            let fill = share.max(0.015);
            row([
                row([])
                    .height(6.0)
                    .radius(3.0)
                    .background(color)
                    .share(fill),
                row([]).height(6.0).share((1.0 - fill).max(0.001)),
            ])
            .width(180.0)
            .height(6.0)
            .radius(3.0)
            .background(theme.muted)
        };
        let suffix = if shows_left {
            self.say(" 剩", " left")
        } else {
            ""
        };
        let told = words(format!("{shown_pct:.0}%{suffix}"), 12.5, theme.foreground).width(64.0);
        self.settings_row(title, about, vec![bar, told])
    }

    fn reset_about(&self, window: &Value) -> String {
        let now_ms = now();
        let Some(at) = window["resetsAt"].as_u64().filter(|it| *it > now_ms) else {
            return String::new();
        };
        let span = left(self.chinese, now_ms, at);
        if self.chinese {
            format!("{span}后重新计算")
        } else {
            format!("Starts over in {span}")
        }
    }

    fn spend_row(&self, title: &str, spend: &Value, is_subscription: bool) -> Element {
        let theme = &self.theme;
        let count = short(spend["tokens"].as_f64().unwrap_or(0.0));
        let mut about = if is_subscription {
            if self.chinese {
                format!("今天用了 {count} Token，按 API 价折算（订阅不这样计费）")
            } else {
                format!("{count} tokens today, equivalent at API rates (subscriptions aren't billed this way)")
            }
        } else if self.chinese {
            format!("今天用了 {count} Token，按公开的 API 价格估算")
        } else {
            format!("{count} tokens today, at public API rates")
        };
        if spend["partlyUnpriced"] == true {
            about += self.say(
                "。有的模型没有公开价格，没有算进去",
                ". Models without a public price are left out",
            );
        }
        let cost = spend["costUsd"].as_f64().map_or_else(|| "—".into(), price);
        self.settings_row(
            title,
            &about,
            vec![words(cost, 13.0, theme.foreground).semibold()],
        )
    }

    /// How much of a plan is used up, for those that say so.
    pub(super) fn limit_part(&self) -> Option<Element> {
        let own = &self.settings_view.usage;
        let shows_left = self.status_bar.shows_left();
        let mut rows = Vec::new();
        let mut has_shares = false;
        let mut latest_seen = 0u64;

        let mark_seen = |entry: &Value, latest: &mut u64| {
            if let Some(at) = entry["updatedAt"].as_u64() {
                if at > *latest {
                    *latest = at;
                }
            }
        };

        // Claude: subscription windows (when reported in chat) + today's API-rate estimate.
        let claude = &own.limits["claude"];
        let claude_plan = plan_suffix(claude);
        let mut claude_has_limits = false;
        for (part, zh, en) in [
            ("session", "5 小时额度", "5-Hour Limit"),
            ("weekly", "每周额度", "Weekly Limit"),
        ] {
            if let Some(used) = claude[part]["usedPercent"].as_f64() {
                claude_has_limits = true;
                has_shares = true;
                let title = format!("Claude{claude_plan} {}", self.say(zh, en));
                let about = self.reset_about(&claude[part]);
                rows.push(self.limit_bar_row(&title, &about, used, shows_left));
            }
        }
        for bucket in claude["buckets"].as_array().into_iter().flatten() {
            if let Some(used) = bucket["usedPercent"].as_f64() {
                claude_has_limits = true;
                has_shares = true;
                let label =
                    claude_bucket_label(self.chinese, bucket["id"].as_str().unwrap_or_default());
                let title = format!("Claude{claude_plan} {label}");
                let about = self.reset_about(bucket);
                rows.push(self.limit_bar_row(&title, &about, used, shows_left));
            }
        }
        if claude["apiSpend"].is_object() {
            rows.push(self.spend_row(
                self.say("Claude 今日费用", "Claude Today"),
                &claude["apiSpend"],
                claude_has_limits || !claude_plan.is_empty(),
            ));
            mark_seen(claude, &mut latest_seen);
        } else if claude_has_limits {
            mark_seen(claude, &mut latest_seen);
        }

        // Codex: subscription windows, extra credits, and optional today's spend.
        let codex = &own.limits["codex"];
        let codex_plan = plan_suffix(codex);
        let mut codex_has_data = false;
        for (part, zh, en) in [
            ("session", "5 小时额度", "5-Hour Limit"),
            ("weekly", "每周额度", "Weekly Limit"),
        ] {
            if let Some(used) = codex[part]["usedPercent"].as_f64() {
                codex_has_data = true;
                has_shares = true;
                let title = format!("Codex{codex_plan} {}", self.say(zh, en));
                let about = self.reset_about(&codex[part]);
                rows.push(self.limit_bar_row(&title, &about, used, shows_left));
            }
        }
        let extra = &codex["extraUsage"];
        if extra["enabled"] == true {
            codex_has_data = true;
            let told = match (extra["unlimited"] == true, extra["balance"].as_f64()) {
                (true, _) => self.say("不限量", "Unlimited").to_owned(),
                (_, Some(balance)) if self.chinese => format!("还剩 {} 点", short(balance)),
                (_, balance) => format!("{} left", short(balance.unwrap_or(0.0))),
            };
            rows.push(self.settings_row(
                self.say("Codex 额外点数", "Codex Credits"),
                self.say("额度用完后接着扣", "Used once the limits are reached"),
                vec![words(told, 12.5, self.theme.foreground)],
            ));
        }
        if codex["apiSpend"].is_object() {
            codex_has_data = true;
            rows.push(self.spend_row(
                self.say("Codex 今日费用", "Codex Today"),
                &codex["apiSpend"],
                codex["session"].is_object() || codex["weekly"].is_object(),
            ));
        }
        if codex_has_data {
            mark_seen(codex, &mut latest_seen);
        }

        // Antigravity: all reported quota pools/buckets, falling back to session/weekly.
        let agy = &own.limits["antigravity"];
        let agy_buckets = agy["buckets"].as_array().filter(|b| !b.is_empty());
        let mut agy_has_data = false;
        if let Some(buckets) = agy_buckets {
            for bucket in buckets {
                if let Some(used) = bucket["usedPercent"].as_f64() {
                    agy_has_data = true;
                    has_shares = true;
                    let group = bucket["group"].as_str().unwrap_or("Antigravity");
                    let wname = window_name(self.chinese, bucket);
                    let title = format!("Antigravity · {group} · {wname}");
                    let about = self.reset_about(bucket);
                    rows.push(self.limit_bar_row(&title, &about, used, shows_left));
                }
            }
        } else {
            for (part, zh, en) in [
                ("session", "5 小时额度", "5-Hour Limit"),
                ("weekly", "每周额度", "Weekly Limit"),
            ] {
                if let Some(used) = agy[part]["usedPercent"].as_f64() {
                    agy_has_data = true;
                    has_shares = true;
                    let title = format!("Antigravity {}", self.say(zh, en));
                    let about = self.reset_about(&agy[part]);
                    rows.push(self.limit_bar_row(&title, &about, used, shows_left));
                }
            }
        }
        if agy_has_data {
            mark_seen(agy, &mut latest_seen);
        }

        if rows.is_empty() {
            return None;
        }
        if has_shares {
            let toggle = button(
                &self.theme,
                if shows_left {
                    self.say("显示已用", "Show Used")
                } else {
                    self.say("显示剩余", "Show Remaining")
                },
                Kind::Quiet,
                on(|desk: &mut Self| {
                    desk.show_what_is_left(!desk.status_bar.shows_left());
                }),
            )
            .height(22.0);
            rows.push(
                row([space(), toggle])
                    .height(30.0)
                    .pad(0.0, 12.0, 4.0, 12.0),
            );
        }
        let title = if latest_seen > 0 {
            let seen = since(self.chinese, latest_seen, now());
            format!("{} ({seen})", self.say("额度与今日费用", "Limits & Spend"))
        } else {
            self.say("额度与今日费用", "Limits & Spend").to_owned()
        };
        Some(self.settings_part(&title, rows))
    }
}
