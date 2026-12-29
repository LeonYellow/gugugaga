//! Tokens over time: each day of the chosen range, and how much was going on in the last weeks.

use gugugaga_kit::element::*;
use std::collections::BTreeMap;

use super::{short, tokens, Mix, SOURCES};
use crate::backend::{local_time, now};
use crate::desk::agents::name;
use crate::desk::parts::*;
use crate::desk::Desk;

/// How high the days are drawn, and half a line of the numbers beside them.
const HIGH: f64 = 132.0;
const HALF: f64 = 7.5;
/// A bar for every day as long as there are not more than this, and then one for every week.
const DAYS: usize = 92;
const WEEKS: usize = 92 * 7;
/// How many weeks tell how busy each day was.
const SPAN: u64 = 12;
const SPOT: f64 = 15.0;

/// A round number at least this large, for the end of a scale.
fn round_up(value: f64) -> f64 {
    if value <= 0.0 {
        return 1.0;
    }
    let size = 10_f64.powf(value.log10().floor());
    let steps = [1.0, 2.0, 2.5, 5.0, 10.0];
    let step = steps.iter().find(|it| *it * size >= value);
    step.unwrap_or(&10.0) * size
}

/// The days of a range up to today, as the backend writes them.
fn days(now: u64, count: u64) -> Vec<String> {
    let day = |ago: u64| {
        // Noon is on the same day whatever the clocks do.
        let noon = {
            let then = local_time(now);
            now - (then.tm_hour as u64 * 3600 + then.tm_min as u64 * 60) * 1000 + 43_200_000
        };
        let then = local_time(noon - ago * 86_400_000);
        format!(
            "{:04}-{:02}-{:02}",
            then.tm_year + 1900,
            then.tm_mon + 1,
            then.tm_mday
        )
    };
    (0..count).rev().map(day).collect()
}

/// Counts days from a fixed one, for a day as the backend writes it.
fn day_number(day: &str) -> Option<i64> {
    let mut parts = day.split('-').map(|it| it.parse::<i64>().ok());
    let (year, month, day) = (parts.next()??, parts.next()??, parts.next()??);
    // Years begin in March, so that the odd day comes last.
    let year = if month > 2 { year } else { year - 1 };
    let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    Some(year * 365 + year / 4 - year / 100 + year / 400 + of_year)
}

/// How many days ago a day was that the backend wrote.
fn days_since(now: u64, day: &str) -> u64 {
    let today = days(now, 1).pop().and_then(|it| day_number(&it));
    let gone = today.zip(day_number(day)).map(|it| it.0 - it.1);
    gone.unwrap_or(0).clamp(0, 3660) as u64
}

/// Several days that share a bar, and what that bar is called.
struct Span {
    title: String,
    first: String,
    last: String,
}

/// What each bar of a range stands for.
fn spans(days: &[String]) -> Vec<Span> {
    let one = |days: &[String], title: String| Span {
        title,
        first: days.first().cloned().unwrap_or_default(),
        last: days.last().cloned().unwrap_or_default(),
    };
    if days.len() <= DAYS {
        return days
            .iter()
            .map(|it| one(std::slice::from_ref(it), it.clone()))
            .collect();
    }
    if days.len() <= WEEKS {
        // The last one ends today.
        let extra = days.len() % 7;
        let (rest, whole) = days.split_at(extra);
        let weeks = whole
            .chunks(7)
            .chain([rest].into_iter().filter(|it| !it.is_empty()));
        let mut all: Vec<Span> = weeks
            .map(|it| one(it, format!("{} – {}", it[0], it[it.len() - 1])))
            .collect();
        all.sort_by(|a, b| a.first.cmp(&b.first));
        return all;
    }
    let mut months: Vec<Span> = Vec::new();
    for day in days {
        match months.last_mut().filter(|it| it.title == day[..7]) {
            Some(month) => month.last.clone_from(day),
            None => months.push(one(std::slice::from_ref(day), day[..7].to_owned())),
        }
    }
    months
}

/// How busy a day was, from 0 to 4, next to the busiest one.
fn level(value: f64, most: f64) -> usize {
    if value <= 0.0 || most <= 0.0 {
        return 0;
    }
    ((value / most * 4.0).ceil() as usize).clamp(1, 4)
}

impl Desk {
    /// Tokens of each day, one agent on top of the other.
    pub(super) fn usage_chart(&self) -> Element {
        let theme = &self.theme;
        let own = &self.settings_view.usage;
        let daily = |agent: &str| {
            let is_shown = own.only.is_none_or(|it| it == agent);
            let told = own.told.get(agent).filter(|_| is_shown);
            told.and_then(|it| it["daily"].as_array())
                .into_iter()
                .flatten()
        };
        let count = own.range.trim_end_matches('d').parse::<u64>();
        let count = count.unwrap_or_else(|_| {
            let first = SOURCES.iter().flat_map(|it| daily(it.0));
            let first = first.filter_map(|it| it["day"].as_str()).min();
            first.map_or(30, |it| days_since(now(), it) + 1).max(7)
        });
        let days = days(now(), count);
        let spans = spans(&days);
        let table: Vec<[f64; SOURCES.len()]> = spans
            .iter()
            .map(|span| {
                std::array::from_fn(|at| {
                    let all = daily(SOURCES[at].0).filter(|it| {
                        let day = it["day"].as_str().unwrap_or_default();
                        (span.first.as_str()..=span.last.as_str()).contains(&day)
                    });
                    all.map(tokens).sum()
                })
            })
            .collect();
        let most = table.iter().map(|it| it.iter().sum::<f64>());
        let top = round_up(most.fold(0.0, f64::max));
        let columns = spans.iter().zip(&table).map(|(span, values)| {
            let mut told = vec![span.title.clone()];
            let mut segments = vec![space()];
            for at in (0..SOURCES.len()).rev() {
                let value = values[at];
                if value <= 0.0 {
                    continue;
                }
                told.push(format!("{} {}", name(SOURCES[at].0), short(value)));
                let high = (value / top * HIGH).max(2.0);
                segments.push(
                    row([])
                        .height(high)
                        .radius(2.0)
                        .background(self.series_color(at)),
                );
            }
            if told.len() == 1 {
                told.push(self.say("没有", "Nothing").into());
            }
            let bar = column(segments)
                .gap(2.0)
                .height(HIGH)
                .max_width(22.0)
                .grow();
            row([bar])
                .name(format!("day {}", span.title))
                .hint(told.join("\n"))
                .justify(Align::Center)
                .height(HIGH)
                .radius(3.0)
                .hover(theme.muted)
                .on_hover(hears(|_, _| {}))
                .grow()
        });
        let gap = if spans.len() > 40 { 1.0 } else { 3.0 };
        let bars = row(columns).gap(gap).align(Align::End).height(HIGH);
        let rule = |share: f64| {
            let place = HIGH * (1.0 - share);
            line(theme.border).place(Some(place), Some(0.0), None, Some(0.0))
        };
        let plot = column([rule(0.0), rule(0.5), rule(1.0), bars]).height(HIGH);
        let plot = column([plot]).pad(HALF, 0.0, HALF, 0.0).grow();
        let tick = |value: f64| words(short(value), 10.5, theme.muted_foreground);
        let scale = column([tick(top), space(), tick(top / 2.0), space(), tick(0.0)])
            .align(Align::End)
            .width(44.0)
            .height(HIGH + 2.0 * HALF);
        // Whoever looks at years wants to know which one.
        let from = if days.len() > 330 { 0 } else { 5 };
        let short_day = |at: usize| {
            let day = days.get(at).map(|it| it[from..].replace('-', "/"));
            words(day.unwrap_or_default(), 10.5, theme.muted_foreground)
        };
        let below = row([
            short_day(0),
            space(),
            short_day(days.len() / 2),
            space(),
            short_day(days.len() - 1),
        ])
        .pad(4.0, 0.0, 0.0, 52.0);
        let legend = (0..SOURCES.len()).filter_map(|at| {
            let all: f64 = table.iter().map(|it| it[at]).sum();
            let one = row([
                row([])
                    .size(9.0, 9.0)
                    .radius(2.0)
                    .background(self.series_color(at)),
                words(name(SOURCES[at].0), 12.0, theme.foreground),
                words(short(all), 12.0, theme.muted_foreground),
            ]);
            (all > 0.0).then(|| one.gap(6.0))
        });
        let title = match days.len() {
            0..=DAYS => self.say("每天的 Token", "Tokens per Day"),
            _ if days.len() <= WEEKS => self.say("每周的 Token", "Tokens per Week"),
            _ => self.say("每月的 Token", "Tokens per Month"),
        };
        let head = row([words(title, 13.0, theme.foreground).semibold(), space()]);
        let head = legend.fold(head, Element::with).gap(14.0);
        column([
            head,
            column([row([scale, plot]).gap(8.0).align(Align::Start), below]),
        ])
        .name("usage chart")
        .gap(14.0)
        .pad(14.0, 18.0, 12.0, 14.0)
        .radius(10.0)
        .border(theme.border)
        .background(theme.card)
    }

    fn usage_card(&self, title: &str, note: String, parts: Vec<Element>) -> Element {
        let theme = &self.theme;
        let head = row([
            words(title, 13.0, theme.foreground).semibold().grow(),
            words(note, 12.0, theme.muted_foreground),
        ]);
        column([head].into_iter().chain(parts))
            .gap(12.0)
            .pad(14.0, 16.0, 14.0, 16.0)
            .radius(10.0)
            .border(theme.border)
            .background(theme.card)
    }

    /// How busy each day of the last weeks was, whatever range is looked at.
    pub(super) fn weeks_card(&self) -> Element {
        let theme = &self.theme;
        let own = &self.settings_view.usage;
        let mut sums: BTreeMap<&str, f64> = BTreeMap::new();
        for (agent, told) in &own.weeks {
            if own.only.is_some_and(|it| it != *agent) {
                continue;
            }
            for it in told.as_array().into_iter().flatten() {
                let day = it["day"].as_str().unwrap_or_default();
                *sums.entry(day).or_default() += tokens(it);
            }
        }
        let days = days(now(), SPAN * 7);
        let of = |day: &str| sums.get(day).copied().unwrap_or(0.0);
        let most = days.iter().map(|it| of(it)).fold(0.0, f64::max);
        // One hue, from nearly nothing to all of it.
        let shade = |level: usize| {
            let alpha = [0.06, 0.22, 0.42, 0.66, 0.92][level.min(4)];
            theme.foreground.alpha(alpha)
        };
        let spot = |level: usize| {
            row([])
                .size(SPOT, SPOT)
                .radius(3.0)
                .background(shade(level))
        };
        let weeks = days.chunks(7).map(|week| {
            let week = week.iter().map(|day| {
                let value = of(day);
                let told = if value > 0.0 {
                    format!("{day}\n{} Token", short(value))
                } else {
                    format!("{day}\n{}", self.say("没有", "Nothing"))
                };
                spot(level(value, most))
                    .name(format!("spot {day}"))
                    .hint(told)
                    .on_hover(hears(|_, _| {}))
            });
            column(week).gap(3.0)
        });
        let spots = row(weeks).gap(3.0);
        let day = |it: Option<&String>| {
            let it = it.map(|it| it[5..].replace('-', "/"));
            words(it.unwrap_or_default(), 10.5, theme.muted_foreground)
        };
        let scale = row([
            words(self.say("少", "Less"), 10.5, theme.muted_foreground),
            row((0..5).map(|it| spot(it).size(10.0, 10.0).radius(2.0))).gap(3.0),
            words(self.say("多", "More"), 10.5, theme.muted_foreground),
        ])
        .gap(5.0);
        let busiest = days.iter().max_by(|a, b| of(a).total_cmp(&of(b)));
        let note = busiest.filter(|_| most > 0.0).map(|it| {
            let day = it[5..].replace('-', "/");
            format!("{} {day} · {}", self.say("最多", "Most"), short(most))
        });
        let title = self.say("最近十二周", "The Last Twelve Weeks");
        let below = row([day(days.first()), space(), day(days.last())]);
        let shown = row([
            column([spots, below]).gap(5.0),
            space(),
            column([space(), scale]).stretch(),
        ])
        .stretch();
        self.usage_card(title, note.unwrap_or_default(), vec![shown])
            .name("usage weeks")
    }

    /// What the tokens of the range were spent on.
    pub(super) fn mix_card(&self) -> Option<Element> {
        let theme = &self.theme;
        let own = &self.settings_view.usage;
        let mix = own.shown().fold(Mix::default(), |mix, (agent, it)| {
            mix.add(Mix::of(agent, &it["summary"]))
        });
        let all = mix.input + mix.output + mix.cache;
        if all <= 0.0 {
            return None;
        }
        let ink = |alpha: f32| theme.foreground.alpha(alpha);
        let parts = [
            (self.say("输出", "Output"), mix.output, ink(0.92)),
            (self.say("新输入", "New Input"), mix.input, ink(0.5)),
            (self.say("缓存", "Cache"), mix.cache, ink(0.18)),
        ];
        let bar = parts.iter().filter(|it| it.1 > 0.0).map(|it| {
            let share = (it.1 / all).max(0.006);
            row([]).height(10.0).background(it.2).share(share)
        });
        let bar = row(bar).gap(2.0).radius(3.0).clip();
        let lines = parts.iter().map(|(title, value, color)| {
            let share = value / all * 100.0;
            let share = if *value > 0.0 && share < 1.0 {
                "<1%".into()
            } else {
                format!("{share:.0}%")
            };
            row([
                row([]).size(9.0, 9.0).radius(2.0).background(*color),
                words(*title, 12.5, theme.foreground).grow(),
                words(short(*value), 12.5, theme.foreground)
                    .text_align(Align::End)
                    .width(64.0),
                words(share, 12.0, theme.muted_foreground)
                    .text_align(Align::End)
                    .width(40.0),
            ])
            .gap(8.0)
        });
        let title = self.say("Token 用在哪", "What Tokens Were For");
        let note = if mix.reasoning > 0.0 {
            format!(
                "{} {}",
                self.say("输出里思考占", "Thinking"),
                short(mix.reasoning)
            )
        } else {
            String::new()
        };
        let parts = vec![bar, column(lines).gap(8.0)];
        Some(self.usage_card(title, note, parts).name("usage mix"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rounds_up_the_scale() {
        assert_eq!(
            [0.0, 7.0, 21.0, 100.0, 1200.0].map(round_up),
            [1.0, 10.0, 25.0, 100.0, 2000.0]
        );
        assert_eq!(
            [0.0, 1.0, 26.0, 74.0, 100.0].map(|it| level(it, 100.0)),
            [0, 1, 2, 3, 4]
        );
        assert_eq!(tokens(&json!({ "totalTokens": 3 })), 3.0);
    }

    #[test]
    fn puts_long_ranges_into_fewer_bars() {
        let now = 1_798_286_400_000;
        assert_eq!(spans(&days(now, 30)).len(), 30);
        let weeks = spans(&days(now, 200));
        assert_eq!(weeks.len(), 29);
        let last = days(now, 1).remove(0);
        assert_eq!(weeks.last().unwrap().last, last);
        // Nothing is counted twice or left out.
        for pair in weeks.windows(2) {
            assert!(pair[0].last < pair[1].first);
        }
        assert_eq!(weeks[0].first, days(now, 200)[0]);
        let months = spans(&days(now, 900));
        assert!((29..=31).contains(&months.len()));
        assert_eq!(months[0].title.len(), 7);
        for ago in [0, 1, 40, 800] {
            let day = days(now, ago + 1).remove(0);
            assert_eq!(days_since(now, &day), ago);
        }
    }

    #[test]
    fn lists_days_up_to_today() {
        let now = 1_798_286_400_000;
        let all = days(now, 30);
        assert_eq!(all.len(), 30);
        let mut unique = all.clone();
        unique.dedup();
        assert_eq!(unique, all);
        let mut sorted = all.clone();
        sorted.sort();
        assert_eq!(sorted, all);
    }
}
