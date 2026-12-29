//! Who used the tokens: models, projects, and the last sessions.

use gugugaga_kit::element::*;
use serde_json::Value;

use super::super::written;
use super::{number, price, short, tokens, SOURCES};
use crate::backend::now;
use crate::desk::agents::sign;
use crate::desk::chat::page::moment;
use crate::desk::Desk;

/// How many sessions are listed, and how many models or projects.
pub const SESSIONS: usize = 10;
const ROWS: usize = 12;

impl Desk {
    /// The backend has no name for what it does not know.
    fn usage_label(&self, label: &Value) -> String {
        match label.as_str() {
            Some("Unknown project") => self.say("不知道是哪个项目", "Unknown project").into(),
            Some("Unknown model") | None => self.say("不知道是哪个模型", "Unknown model").into(),
            Some(label) => label.to_owned(),
        }
    }

    pub(super) fn usage_table(&self, part: &str, title: &str) -> Option<Element> {
        let theme = &self.theme;
        let mut rows: Vec<(&str, &Value)> = Vec::new();
        for (agent, told) in self.settings_view.usage.shown() {
            let all = told[part].as_array().into_iter().flatten();
            rows.extend(all.map(|it| (agent, it)));
        }
        rows.sort_by(|a, b| tokens(b.1).total_cmp(&tokens(a.1)));
        rows.truncate(ROWS);
        let most = rows.first().map(|it| tokens(it.1)).filter(|it| *it > 0.0)?;
        let has_prices = rows.iter().any(|it| it.1["estimatedCostUsd"].is_number());
        let lines = rows.iter().map(|(agent, it)| {
            let own = tokens(it);
            let at = SOURCES.iter().position(|it| it.0 == *agent).unwrap_or(0);
            let cost = it["estimatedCostUsd"].as_f64();
            let mut cost = cost.map_or_else(|| "—".into(), price);
            let is_guess = it["hasInferredPricing"] == true && cost != "—";
            if is_guess {
                cost += "*";
            }
            let share = (own / most).clamp(0.004, 1.0);
            let bar = row([
                row([])
                    .height(6.0)
                    .radius(2.0)
                    .background(self.series_color(at))
                    .share(share),
                row([]).height(6.0).share((1.0 - share).max(0.001)),
            ]);
            let number_of = |text: String, wide: f64| {
                let text = words(text, 12.0, theme.muted_foreground).text_align(Align::End);
                text.width(wide)
            };
            let (sessions, turns) = (number(it, "sessions"), self.turns(it));
            let told = if self.chinese {
                format!("{} 个会话 · {turns} 轮", short(sessions))
            } else {
                format!("{} sessions · {turns} turns", short(sessions))
            };
            let hint = if is_guess {
                let guess = self.say(
                    "* 价格是按相近的模型推算的",
                    "* Priced like a similar model",
                );
                format!("{told}\n{guess}")
            } else {
                told
            };
            let mut line = vec![
                sign(theme, agent, 13.0),
                words(self.usage_label(&it["label"]), 12.5, theme.foreground).width(230.0),
                bar.grow(),
                number_of(short(own), 56.0),
            ];
            if has_prices {
                line.push(number_of(cost, 64.0));
            }
            let line = row(line).gap(10.0).height(34.0).pad_x(14.0);
            line.name(format!("usage {}", written(&it["label"])))
                .hint(hint)
        });
        Some(self.settings_part(title, lines.collect()))
    }

    /// Claude counts turns, the others call them events.
    fn turns(&self, row: &Value) -> String {
        short(number(row, "turns").max(number(row, "events")))
    }

    pub(super) fn sessions_table(&self) -> Option<Element> {
        let theme = &self.theme;
        let quiet = theme.muted_foreground;
        let mut all: Vec<(&str, u64, &Value)> = Vec::new();
        for (agent, told) in self.settings_view.usage.shown() {
            let sessions = told["recentSessions"].as_array().into_iter().flatten();
            all.extend(sessions.filter_map(|it| Some((agent, it["lastActiveMs"].as_u64()?, it))));
        }
        all.sort_by_key(|it| std::cmp::Reverse(it.1));
        all.truncate(SESSIONS);
        if all.is_empty() {
            return None;
        }
        let cell = |text: String, wide: f64| {
            let text = words(text, 12.0, quiet).text_align(Align::End);
            text.width(wide)
        };
        let title_of = |zh, en, wide: f64| cell(self.say(zh, en).into(), wide);
        let head = row([
            row([]).width(13.0),
            words(self.say("项目和模型", "Project and Model"), 12.0, quiet).grow(),
            title_of("轮次", "Turns", 52.0),
            title_of("输出", "Output", 60.0),
            title_of("总共", "Total", 60.0),
            title_of("最后一次", "Last Used", 112.0),
        ])
        .gap(10.0)
        .height(30.0)
        .pad_x(14.0);
        let rows = all.into_iter().map(|(agent, at, it)| {
            let model = it["model"].as_str().unwrap_or_default();
            let project = self.usage_label(&it["projectLabel"]);
            let text = [
                span(project).color(theme.foreground),
                span(format!("  {model}")).color(quiet),
            ];
            row([
                sign(theme, agent, 13.0),
                spans(text.to_vec(), 12.5, theme.foreground).grow(),
                cell(self.turns(it), 52.0),
                cell(short(number(it, "outputTokens")), 60.0),
                cell(short(tokens(it)), 60.0),
                cell(moment(self.chinese, at, now()), 112.0),
            ])
            .name(format!("session {}", written(&it["sessionId"])))
            .gap(10.0)
            .height(34.0)
            .pad_x(14.0)
        });
        let title = self.say("最近的会话", "Recent Sessions");
        Some(self.settings_part(title, [head].into_iter().chain(rows).collect()))
    }
}
