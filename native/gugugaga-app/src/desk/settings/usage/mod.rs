//! What the agents used up: tokens and an estimate of their price, day by day, and how much of a
//! plan is left.

mod chart;
mod limits;
mod tables;

use gugugaga_kit::element::*;
use gugugaga_kit::theme::Rgba;
use serde_json::{json, Value};
use std::collections::BTreeMap;

use super::written;
use crate::desk::agents::name;
use crate::desk::parts::*;
use crate::desk::Desk;

/// Where each agent's numbers come from. Its colour, on light and on dark, stays its own whatever
/// else is shown; these four can be told apart by everyone.
const SOURCES: [(&str, &str, u32, u32); 4] = [
    ("claude", "claudeUsage", 0xf47230, 0xe76624),
    ("codex", "codexUsage", 0x257de0, 0x338ced),
    ("antigravity", "antigravityUsage", 0x8b5cf6, 0x9f7aea),
    ("opencode", "openCodeUsage", 0x00b894, 0x00a888),
];

pub struct UsageState {
    range: &'static str,
    /// Also what was done outside of this app's projects.
    everything: bool,
    /// Only this agent.
    only: Option<&'static str>,
    /// What each source said, by the agent, and its days of the last weeks whatever the range is.
    told: BTreeMap<&'static str, Value>,
    weeks: BTreeMap<&'static str, Value>,
    pub(in crate::desk) limits: Value,
    waiting: usize,
    /// Rises with every question, as answers to earlier ones can come late.
    asked: u64,
}

impl Default for UsageState {
    fn default() -> Self {
        Self {
            range: "30d",
            everything: true,
            only: None,
            told: BTreeMap::new(),
            weeks: BTreeMap::new(),
            limits: Value::Null,
            waiting: 0,
            asked: 0,
        }
    }
}

impl UsageState {
    /// What is shown of what the sources said.
    fn shown(&self) -> impl Iterator<Item = (&'static str, &Value)> {
        let all = self.told.iter().map(|it| (*it.0, it.1));
        all.filter(|it| self.only.is_none_or(|own| own == it.0))
    }
}

/// A large number in a few letters.
pub fn short(count: f64) -> String {
    let count = if count.is_finite() {
        count.max(0.0)
    } else {
        0.0
    };
    let (value, unit) = match count {
        it if it >= 1e9 => (it / 1e9, "B"),
        it if it >= 1e6 => (it / 1e6, "M"),
        it if it >= 1e4 => (it / 1e3, "K"),
        it => return format!("{it:.0}"),
    };
    if value >= 100.0 {
        format!("{value:.0}{unit}")
    } else {
        format!("{value:.1}{unit}")
    }
}

pub(in crate::desk) fn price(value: f64) -> String {
    if value > 0.0 && value < 0.01 {
        "<$0.01".into()
    } else {
        format!("${value:.2}")
    }
}

fn number(row: &Value, name: &str) -> f64 {
    row[name].as_f64().unwrap_or(0.0)
}

/// All tokens of a day or a row. Codex counts what it read from its cache as input already.
fn tokens(row: &Value) -> f64 {
    row["totalTokens"].as_f64().unwrap_or_else(|| {
        let names = [
            "inputTokens",
            "outputTokens",
            "cacheReadTokens",
            "cacheWriteTokens",
        ];
        names.iter().map(|it| number(row, it)).sum()
    })
}

/// What tokens were spent on. Every agent counts these in its own way.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Mix {
    /// What was not read before.
    input: f64,
    output: f64,
    cache: f64,
    /// The part of the output that went into thinking.
    reasoning: f64,
}

impl Mix {
    fn of(agent: &str, row: &Value) -> Self {
        let own = |name: &str| number(row, name);
        let reasoning = own("reasoningOutputTokens");
        let cached = own("cachedInputTokens");
        match agent {
            "claude" => Self {
                input: own("inputTokens"),
                output: own("outputTokens"),
                cache: own("cacheReadTokens") + own("cacheWriteTokens"),
                reasoning,
            },
            "codex" => Self {
                input: (own("inputTokens") - cached).max(0.0),
                output: own("outputTokens"),
                cache: cached,
                reasoning,
            },
            "antigravity" => Self {
                input: own("inputTokens"),
                output: own("outputTokens"),
                cache: cached,
                reasoning,
            },
            _ => Self {
                input: own("inputTokens"),
                output: own("outputTokens") + reasoning,
                cache: cached + own("cacheWriteTokens"),
                reasoning,
            },
        }
    }

    fn add(self, other: Self) -> Self {
        Self {
            input: self.input + other.input,
            output: self.output + other.output,
            cache: self.cache + other.cache,
            reasoning: self.reasoning + other.reasoning,
        }
    }
}

impl Desk {
    pub(super) fn load_usage(&mut self) {
        let own = &mut self.settings_view.usage;
        own.asked += 1;
        own.waiting = SOURCES.len();
        let (asked, range) = (own.asked, own.range);
        let scope = if own.everything { "all" } else { "gugugaga" };
        for (agent, source, ..) in SOURCES {
            let request = json!({ "scope": scope, "range": range, "limit": tables::SESSIONS });
            let channel = format!("{source}:getSnapshot");
            self.client.ask(&channel, vec![request], move |desk, told| {
                let own = &mut desk.settings_view.usage;
                if own.asked == asked {
                    own.waiting -= 1;
                    own.told.insert(agent, told.unwrap_or_default());
                }
            });
            let request = json!({ "scope": scope, "range": "90d" });
            let channel = format!("{source}:getDaily");
            self.client.ask(&channel, vec![request], move |desk, told| {
                let own = &mut desk.settings_view.usage;
                if own.asked == asked {
                    own.weeks.insert(agent, told.unwrap_or_default());
                }
            });
        }
        self.load_limits(false);
    }

    fn load_limits(&mut self, again: bool) {
        let channel = if again {
            "rateLimits:refresh"
        } else {
            "rateLimits:get"
        };
        self.client.ask(channel, vec![], |desk, told| {
            desk.settings_view.usage.limits = told.unwrap_or_default();
        });
    }

    pub(in crate::desk) fn hear_limits(&mut self, limits: &Value) {
        self.settings_view.usage.limits = limits.clone();
    }

    pub(super) fn usage_parts(&self) -> Vec<Element> {
        let theme = &self.theme;
        let own = &self.settings_view.usage;
        let ranges = vec![
            ("7d", self.say("7 天", "7 Days")),
            ("30d", self.say("30 天", "30 Days")),
            ("90d", self.say("90 天", "90 Days")),
            ("all", self.say("全部时间", "All Time")),
        ];
        let range = self.choice(
            self.say("时间", "Time"),
            ranges,
            own.range,
            |desk, range| {
                desk.settings_view.usage.range = range;
                desk.load_usage();
            },
        );
        let scopes = vec![
            (
                "all",
                self.say("这台电脑上所有的", "Everything on This Computer"),
            ),
            ("own", self.say("咕咕嘎嘎的项目", "Projects in This App")),
        ];
        let scope = if own.everything { "all" } else { "own" };
        let scope = self.choice(self.say("范围", "Scope"), scopes, scope, |desk, scope| {
            desk.settings_view.usage.everything = scope == "all";
            desk.load_usage();
        });
        let agents: Vec<(Option<&'static str>, &'static str)> = [
            (None, self.say("全部", "All")),
            (Some("claude"), "Claude"),
            (Some("codex"), "Codex"),
            (Some("antigravity"), "Antigravity"),
            (Some("opencode"), "OpenCode"),
        ]
        .to_vec();
        let whose = self.say("智能体", "Agent");
        let whose = self.segments(whose, &agents, own.only, |desk, only| {
            desk.settings_view.usage.only = only;
        });
        let again = if own.waiting > 0 {
            row([spinner(14.0)]).justify(Align::Center).size(26.0, 26.0)
        } else {
            let hint = self.say("重新读取", "Read again");
            let again = on(|desk| {
                desk.load_usage();
                desk.load_limits(true);
            });
            symbol(theme, "arrow.clockwise", hint, again)
        };
        let mut parts = vec![row([whose, range, scope, space(), again]).gap(10.0)];
        parts.push(self.usage_figures());
        parts.push(self.usage_chart());
        let beside = [Some(self.weeks_card()), self.mix_card()];
        let beside = beside.into_iter().flatten().map(Element::grow);
        parts.push(row(beside).gap(12.0).stretch());
        parts.extend(self.limit_part());
        parts.extend(self.usage_table("modelBreakdown", self.say("按模型", "By Model")));
        parts.extend(self.usage_table("projectBreakdown", self.say("按项目", "By Project")));
        parts.extend(self.sessions_table());
        parts.push(self.sources_part());
        let note = self.say(
            "费用按各家公开的 API 价格估算，订阅用户并不会这样扣钱。数字来自这台电脑上的对话记录。",
            "Prices are estimates from public API rates; subscriptions are not billed like this. All numbers come from transcripts on this computer.",
        );
        parts.push(words(note, 12.0, theme.muted_foreground).lines(3));
        parts
    }

    fn usage_figures(&self) -> Element {
        let theme = &self.theme;
        let own = &self.settings_view.usage;
        let costs = own.shown().map(|it| &it.1["summary"]["estimatedCostUsd"]);
        let costs: Vec<f64> = costs.filter_map(Value::as_f64).collect();
        let days: Vec<(&str, &Value)> = own
            .shown()
            .flat_map(|(agent, it)| {
                let days = it["daily"].as_array().into_iter().flatten();
                days.map(move |day| (agent, day))
            })
            .collect();
        let all: f64 = days.iter().map(|it| tokens(it.1)).sum();
        let mix = days
            .iter()
            .fold(Mix::default(), |mix, it| mix.add(Mix::of(it.0, it.1)));
        let read = mix.input + mix.cache;
        let mut active: Vec<String> = days
            .iter()
            .filter(|it| tokens(it.1) > 0.0)
            .map(|it| written(&it.1["day"]))
            .collect();
        active.sort_unstable();
        active.dedup();
        let sessions: f64 = own
            .shown()
            .map(|it| number(&it.1["summary"], "sessions"))
            .sum();
        // Some models have no public price, so the sum is too low.
        let is_partial = own.shown().any(|(_, it)| {
            let summary = &it["summary"];
            let has_days = it["daily"].as_array().is_some_and(|it| !it.is_empty());
            summary["hasUnpricedModels"] == true
                || has_days && !summary["estimatedCostUsd"].is_number()
        });
        let cost = if costs.is_empty() {
            "—".into()
        } else {
            price(costs.iter().sum())
        };
        let tile = |label: &str, value: String| {
            column([
                words(label, 12.0, theme.muted_foreground),
                words(value, 21.0, theme.foreground).semibold(),
            ])
            .name(format!("figure {label}"))
            .gap(3.0)
            .grow()
        };
        let edge = || upright_line(theme.border);
        let label = if is_partial && !costs.is_empty() {
            self.say("估算费用 *", "Estimated price *")
        } else {
            self.say("估算费用", "Estimated price")
        };
        let mut cost = tile(label, cost);
        if is_partial {
            cost = cost.hint(self.say(
                "有的模型没有公开价格，没有算进去",
                "Some models have no public price and are left out",
            ));
        }
        let share = if read > 0.0 {
            format!("{:.0}%", mix.cache / read * 100.0)
        } else {
            "—".into()
        };
        row([
            cost,
            edge(),
            tile(self.say("Token", "Tokens"), short(all)),
            edge(),
            tile(self.say("会话", "Sessions"), short(sessions)),
            edge(),
            tile(
                self.say("用过的天数", "Active days"),
                active.len().to_string(),
            ),
            edge(),
            tile(self.say("来自缓存", "From cache"), share),
        ])
        .gap(16.0)
        .pad(14.0, 18.0, 14.0, 18.0)
        .radius(10.0)
        .border(theme.border)
        .background(theme.card)
    }

    fn series_color(&self, at: usize) -> Rgba {
        let (_, _, light, dark) = SOURCES[at];
        Rgba::hex(if self.theme.dark { dark } else { light })
    }

    /// Whose transcripts are read at all.
    fn sources_part(&self) -> Element {
        let own = &self.settings_view.usage;
        let rows = SOURCES.iter().map(|(agent, source, ..)| {
            let told = own.told.get(agent);
            let is_on = told.is_none_or(|it| it["scanState"]["enabled"] != false);
            let count = told.map_or(0.0, |it| number(&it["summary"], "sessions"));
            let about = if !is_on {
                self.say("不读取", "Not read").to_owned()
            } else if count > 0.0 {
                let count = short(count);
                if self.chinese {
                    format!("这段时间有 {count} 个会话")
                } else {
                    format!("{count} sessions in this time")
                }
            } else {
                self.say("这段时间没有记录", "Nothing in this time").into()
            };
            let source = *source;
            let turn = switch(Switch {
                on: is_on,
                enabled: true,
                changed: Some(hears(move |desk: &mut Self, on: bool| {
                    let request = json!({ "enabled": on });
                    let channel = format!("{source}:setEnabled");
                    desk.client.ask(&channel, vec![request], |desk, _| {
                        desk.load_usage();
                        desk.load_limits(true);
                    });
                })),
            });
            let title = name(agent);
            let turn = turn.name(format!("read {title}"));
            self.settings_row(&title, &about, vec![turn])
        });
        let title = self.say("读取哪些对话记录", "Which Transcripts Are Read");
        self.settings_part(title, rows.collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_numbers_for_people() {
        let told = [999.0, 9999.0, 12_345.0, 2_345_678.0, 345_000_000.0, 1.2e9].map(short);
        assert_eq!(told, ["999", "9999", "12.3K", "2.3M", "345M", "1.2B"]);
        assert_eq!(
            [price(0.0), price(0.001), price(12.345)],
            ["$0.00", "<$0.01", "$12.35"]
        );
    }

    #[test]
    fn counts_every_token_once() {
        let claude = json!({ "inputTokens": 1, "outputTokens": 2, "cacheReadTokens": 3, "cacheWriteTokens": 4 });
        let codex = json!({ "inputTokens": 9, "cachedInputTokens": 5, "outputTokens": 1, "totalTokens": 10 });
        assert_eq!((tokens(&claude), tokens(&codex)), (10.0, 10.0));
    }

    #[test]
    fn tells_apart_what_tokens_were_for() {
        let codex = json!({ "inputTokens": 9, "cachedInputTokens": 5, "outputTokens": 3, "reasoningOutputTokens": 2 });
        let own = |input, output, cache, reasoning| Mix {
            input,
            output,
            cache,
            reasoning,
        };
        assert_eq!(Mix::of("codex", &codex), own(4.0, 3.0, 5.0, 2.0));
        let agy = json!({ "inputTokens": 9, "cachedInputTokens": 5, "outputTokens": 3, "reasoningOutputTokens": 2 });
        assert_eq!(Mix::of("antigravity", &agy), own(9.0, 3.0, 5.0, 2.0));
        let opencode = json!({ "inputTokens": 9, "cachedInputTokens": 5, "cacheWriteTokens": 4, "outputTokens": 3, "reasoningOutputTokens": 2 });
        assert_eq!(Mix::of("opencode", &opencode), own(9.0, 5.0, 9.0, 2.0));
        let claude = json!({ "inputTokens": 1, "outputTokens": 2, "cacheReadTokens": 3, "cacheWriteTokens": 4 });
        assert_eq!(Mix::of("claude", &claude), own(1.0, 2.0, 7.0, 0.0));
    }
}
