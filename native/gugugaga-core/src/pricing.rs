//! List prices for Claude and Codex models, used to turn transcript token counts into USD estimates.

#[derive(Clone, Copy, Debug)]
struct ClaudeRates {
    input: f64,
    output: f64,
    cache_read: f64,
    cache_write: f64,
    cache_write_1h: f64,
    long_threshold: u64,
    long: Option<(f64, f64, f64, f64, f64)>,
}

#[derive(Clone, Copy, Debug)]
struct CodexRates {
    input: f64,
    cached_input: f64,
    output: f64,
    long: Option<(f64, f64, f64)>,
}

pub const CODEX_LONG_CONTEXT_THRESHOLD: u64 = 272_000;

#[derive(Clone, Copy, Debug, Default)]
pub struct ClaudeTokens {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub cache_write_1h: u64,
    pub long_input: u64,
    pub long_output: u64,
    pub long_cache_read: u64,
    pub long_cache_write: u64,
    pub long_cache_write_1h: u64,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct CodexTokens {
    pub input: u64,
    pub cached_input: u64,
    pub output: u64,
    pub long_input: u64,
    pub long_cached_input: u64,
    pub long_output: u64,
}

const SONNET_4_LONG: (f64, f64, f64, f64, f64) = (6.0, 22.5, 0.6, 7.5, 12.0);

fn claude_rates(key: &str) -> Option<ClaudeRates> {
    let std = |input, output, cache_read, cache_write, cache_write_1h| ClaudeRates {
        input,
        output,
        cache_read,
        cache_write,
        cache_write_1h,
        long_threshold: 0,
        long: None,
    };
    Some(match key {
        "claude-fable-5-2" | "claude-mythos-5-2" => std(8.0, 40.0, 0.2, 10.0, 16.0),
        "claude-fable-5-1" | "claude-mythos-5-1" => std(10.0, 50.0, 0.25, 12.5, 20.0),
        "claude-fable-5" | "claude-mythos-5" => std(10.0, 50.0, 1.0, 12.5, 20.0),
        "claude-opus-5-6" | "claude-opus-5-5" => std(4.0, 20.0, 0.2, 5.0, 8.0),
        "claude-opus-5" | "claude-opus-4-8" | "claude-opus-4-7" | "claude-opus-4-6"
        | "claude-opus-4-5" => std(5.0, 25.0, 0.5, 6.25, 10.0),
        "claude-opus-4-1" | "claude-opus-4" => std(15.0, 75.0, 1.5, 18.75, 30.0),
        "claude-sonnet-5-6" | "claude-sonnet-5-5" => std(2.0, 10.0, 0.1, 2.5, 4.0),
        "claude-sonnet-5" => std(2.0, 10.0, 0.2, 2.5, 4.0),
        "claude-sonnet-4-6" | "claude-sonnet-3-7" | "claude-sonnet-3-5" => {
            std(3.0, 15.0, 0.3, 3.75, 6.0)
        }
        "claude-sonnet-4-5" | "claude-sonnet-4" => ClaudeRates {
            input: 3.0,
            output: 15.0,
            cache_read: 0.3,
            cache_write: 3.75,
            cache_write_1h: 6.0,
            long_threshold: 200_000,
            long: Some(SONNET_4_LONG),
        },
        "claude-haiku-5-5" => ClaudeRates {
            input: 0.1,
            output: 0.5,
            cache_read: 0.01,
            cache_write: 0.125,
            cache_write_1h: 0.2,
            long_threshold: 100_000,
            long: Some((0.5, 2.5, 0.05, 0.625, 1.0)),
        },
        "claude-haiku-4-5" => std(1.0, 5.0, 0.1, 1.25, 2.0),
        "claude-haiku-3-5" => std(0.8, 4.0, 0.08, 1.0, 1.6),
        "claude-haiku-3" => std(0.25, 1.25, 0.03, 0.3, 0.5),
        _ => return None,
    })
}

/// Normalizes a Claude model string (including dated IDs and legacy version-first names) to a pricing key.
pub fn normalize_claude_model(model: &str) -> Option<String> {
    let lower = model.trim().to_ascii_lowercase();
    match lower.as_str() {
        "model_placeholder_m26" => return Some("claude-opus-4-6".into()),
        "model_placeholder_m35" => return Some("claude-sonnet-4-6".into()),
        _ => {}
    }
    let dotted = lower.replace('.', "-");
    let parts: Vec<&str> = dotted
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|p| !p.is_empty())
        .collect();
    let is_family = |s: &str| matches!(s, "fable" | "mythos" | "opus" | "sonnet" | "haiku");
    let small_num = |s: &str| (1..=2).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit());
    let key = (0..parts.len()).find_map(|i| {
        if !is_family(parts[i]) {
            return None;
        }
        // Family-first: opus-4-6, sonnet-5-6, opus-4-0
        if let Some(major) = parts.get(i + 1).filter(|s| small_num(s)) {
            let minor = parts.get(i + 2).filter(|s| small_num(s)).copied();
            return Some(match minor {
                None | Some("0") => format!("claude-{}-{major}", parts[i]),
                Some(m) => format!("claude-{}-{major}-{m}", parts[i]),
            });
        }
        // Legacy version-first: claude-3-5-sonnet-20241022
        if i >= 1 && small_num(parts[i - 1]) {
            if i >= 2 && small_num(parts[i - 2]) {
                let (major, minor) = (parts[i - 2], parts[i - 1]);
                return Some(if minor == "0" {
                    format!("claude-{}-{major}", parts[i])
                } else {
                    format!("claude-{}-{major}-{minor}", parts[i])
                });
            }
            return Some(format!("claude-{}-{}", parts[i], parts[i - 1]));
        }
        None
    })?;
    claude_rates(&key).map(|_| key)
}

pub fn claude_long_context_threshold(model: Option<&str>) -> Option<u64> {
    let key = normalize_claude_model(model?)?;
    let t = claude_rates(&key)?.long_threshold;
    (t > 0).then_some(t)
}

pub fn claude_cost_usd(model: Option<&str>, t: ClaudeTokens) -> Option<f64> {
    let key = normalize_claude_model(model?)?;
    let r = claude_rates(&key)?;
    let price =
        |i: u64, o: u64, cr: u64, cw: u64, cw1h: u64, rates: (f64, f64, f64, f64, f64)| -> f64 {
            let w1h = cw1h.min(cw);
            let w5m = cw - w1h;
            i as f64 * rates.0
                + o as f64 * rates.1
                + cr as f64 * rates.2
                + w5m as f64 * rates.3
                + w1h as f64 * rates.4
        };
    let base = (
        r.input,
        r.output,
        r.cache_read,
        r.cache_write,
        r.cache_write_1h,
    );
    let total = match r.long {
        Some(long) if t.long_input + t.long_output + t.long_cache_read + t.long_cache_write > 0 => {
            let li = t.long_input.min(t.input);
            let lo = t.long_output.min(t.output);
            let lcr = t.long_cache_read.min(t.cache_read);
            let lcw = t.long_cache_write.min(t.cache_write);
            let lcw1h = t.long_cache_write_1h.min(t.cache_write_1h).min(lcw);
            price(
                t.input - li,
                t.output - lo,
                t.cache_read - lcr,
                t.cache_write - lcw,
                t.cache_write_1h - lcw1h,
                base,
            ) + price(li, lo, lcr, lcw, lcw1h, long)
        }
        _ => price(
            t.input,
            t.output,
            t.cache_read,
            t.cache_write,
            t.cache_write_1h,
            base,
        ),
    };
    Some(total / 1_000_000.0)
}

fn codex_rates(key: &str) -> Option<CodexRates> {
    let std = |input, cached_input, output| CodexRates {
        input,
        cached_input,
        output,
        long: None,
    };
    let with_long = |input, cached_input, output, li, lc, lo| CodexRates {
        input,
        cached_input,
        output,
        long: Some((li, lc, lo)),
    };
    Some(match key {
        "gpt-5" | "gpt-5.1" | "gpt-5.1-codex" | "gpt-5.1-codex-max" => std(1.25, 0.125, 10.0),
        "gpt-5.1-codex-mini" => std(0.25, 0.025, 2.0),
        "gpt-5.2" | "gpt-5.2-codex" | "gpt-5.3" | "gpt-5.3-codex" | "gpt-5.3-codex-spark" => {
            std(1.75, 0.175, 14.0)
        }
        "gpt-5.2-pro" => std(21.0, 21.0, 168.0),
        "gpt-5.4-mini" => std(0.75, 0.075, 4.5),
        "gpt-5.4-nano" => std(0.2, 0.02, 1.25),
        "gpt-5.4-pro" | "gpt-5.5-pro" => with_long(30.0, 30.0, 180.0, 60.0, 60.0, 270.0),
        "gpt-5.4" => with_long(2.5, 0.25, 15.0, 5.0, 0.5, 22.5),
        "gpt-5.5" => with_long(5.0, 0.5, 30.0, 10.0, 1.0, 45.0),
        "gpt-5.6-sol" => with_long(4.0, 0.4, 20.0, 8.0, 0.8, 30.0),
        "gpt-5.6-terra" => with_long(2.0, 0.2, 12.0, 4.0, 0.4, 18.0),
        "gpt-5.6-luna" => with_long(0.2, 0.02, 1.2, 0.4, 0.04, 1.8),
        "gpt-6-astra" => with_long(10.0, 1.0, 50.0, 20.0, 2.0, 75.0),
        "gpt-6-sol" => with_long(2.0, 0.2, 10.0, 4.0, 0.4, 15.0),
        "gpt-6.1-sol" | "gpt-6.2-sol" => with_long(2.0, 0.1, 10.0, 4.0, 0.2, 15.0),
        "gpt-6.1-terra" => with_long(1.0, 0.05, 5.0, 2.0, 0.1, 7.5),
        "gpt-6.2-astra" | "gpt-6.3-astra" => with_long(8.0, 0.4, 40.0, 16.0, 0.8, 60.0),
        "gpt-6-luna" => with_long(0.1, 0.01, 0.5, 0.2, 0.02, 0.75),
        _ => return None,
    })
}

pub fn normalize_codex_model(model: &str) -> Option<&'static str> {
    let raw = model.trim();
    let base = raw.rsplit('/').next().unwrap_or(raw);
    let mut s = base.to_ascii_lowercase();
    if let Some(open) = s.rfind('(') {
        if s.ends_with(')') {
            let tier = s[open + 1..s.len() - 1].trim();
            if matches!(
                tier,
                "minimal" | "low" | "medium" | "high" | "xhigh" | "auto" | "none" | "max" | "ultra"
            ) {
                s = s[..open].trim().to_owned();
            } else {
                return None;
            }
        }
    }
    for _ in 0..4 {
        let stripped = ["minimal", "low", "medium", "high", "xhigh", "auto", "none"]
            .iter()
            .find_map(|tier| s.strip_suffix(&format!("-{tier}")))
            .map(str::to_owned);
        match stripped {
            Some(next) => s = next,
            None => break,
        }
    }
    // Strip trailing -YYYY-MM-DD dated snapshot suffix.
    if s.len() > 11 {
        let tail = &s[s.len() - 11..];
        let b = tail.as_bytes();
        if b[0] == b'-'
            && b[5] == b'-'
            && b[8] == b'-'
            && b[1..5].iter().all(u8::is_ascii_digit)
            && b[6..8].iter().all(u8::is_ascii_digit)
            && b[9..11].iter().all(u8::is_ascii_digit)
        {
            s.truncate(s.len() - 11);
        }
    }
    if s == "gpt-5" || s == "gpt-5-codex" {
        return Some("gpt-5");
    }
    if s == "gpt-5.6" {
        return Some("gpt-5.6-sol");
    }
    for exact in [
        "gpt-6.1-terra",
        "gpt-6.2-astra",
        "gpt-6.2-sol",
        "gpt-6.3-astra",
    ] {
        if s == exact {
            return Some(exact);
        }
    }
    // Longest-prefix match so `-codex-max` wins over `-codex` and `-pro` wins over base.
    const PREFIXES: &[&str] = &[
        "gpt-5.1-codex-max",
        "gpt-5.1-codex-mini",
        "gpt-5.1-codex",
        "gpt-5.1",
        "gpt-5.2-pro",
        "gpt-5.2-codex",
        "gpt-5.2",
        "gpt-5.3-codex-spark",
        "gpt-5.3-codex",
        "gpt-5.3",
        "gpt-5.4-mini",
        "gpt-5.4-nano",
        "gpt-5.4-pro",
        "gpt-5.4",
        "gpt-5.5-pro",
        "gpt-5.5",
        "gpt-5.6-sol",
        "gpt-5.6-terra",
        "gpt-5.6-luna",
        "gpt-6-astra",
        "gpt-6-sol",
        "gpt-6.1-sol",
        "gpt-6-luna",
    ];
    PREFIXES
        .iter()
        .copied()
        .find(|p| s == *p || s.starts_with(&format!("{p}-")))
}

pub fn codex_cost_usd(model: Option<&str>, t: CodexTokens) -> Option<f64> {
    let key = normalize_codex_model(model?)?;
    let r = codex_rates(key)?;
    let price = |i: u64, c: u64, o: u64, rates: (f64, f64, f64)| -> f64 {
        let cached = c.min(i);
        let uncached = i - cached;
        uncached as f64 * rates.0 + cached as f64 * rates.1 + o as f64 * rates.2
    };
    let base = (r.input, r.cached_input, r.output);
    let total = match r.long {
        Some(long) if t.long_input + t.long_output > 0 => {
            let li = t.long_input.min(t.input);
            let lc = t.long_cached_input.min(t.cached_input).min(li);
            let lo = t.long_output.min(t.output);
            price(t.input - li, t.cached_input - lc, t.output - lo, base) + price(li, lc, lo, long)
        }
        _ => price(t.input, t.cached_input, t.output, base),
    };
    Some(total / 1_000_000.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_and_prices_claude_models() {
        assert_eq!(
            normalize_claude_model("claude-opus-5-6").as_deref(),
            Some("claude-opus-5-6")
        );
        assert_eq!(
            normalize_claude_model("claude-sonnet-4-5-20250929").as_deref(),
            Some("claude-sonnet-4-5")
        );
        assert_eq!(
            normalize_claude_model("claude-3-5-sonnet-20241022").as_deref(),
            Some("claude-sonnet-3-5")
        );
        assert_eq!(
            normalize_claude_model("Claude Opus 5.5").as_deref(),
            Some("claude-opus-5-5")
        );
        assert_eq!(
            normalize_claude_model("claude-opus-5-5-high").as_deref(),
            Some("claude-opus-5-5")
        );
        assert_eq!(
            normalize_claude_model("anthropic/claude-opus-5-6").as_deref(),
            Some("claude-opus-5-6")
        );
        assert_eq!(
            normalize_claude_model("claude-fable-5-2").as_deref(),
            Some("claude-fable-5-2")
        );
        assert_eq!(
            normalize_claude_model("claude-opus-4-8").as_deref(),
            Some("claude-opus-4-8")
        );
        assert_eq!(normalize_claude_model("unknown-model"), None);
        let cost = claude_cost_usd(
            Some("claude-opus-5-6"),
            ClaudeTokens {
                input: 1_000_000,
                output: 100_000,
                cache_read: 500_000,
                cache_write: 200_000,
                cache_write_1h: 100_000,
                ..Default::default()
            },
        )
        .unwrap();
        // 4.0 + 2.0 + 0.1 + 0.5 (5m) + 0.8 (1h) = 7.4
        assert!((cost - 7.4).abs() < 1e-9, "got {cost}");
    }

    #[test]
    fn normalizes_and_prices_codex_models() {
        assert_eq!(normalize_codex_model("gpt-5.5 (high)"), Some("gpt-5.5"));
        assert_eq!(
            normalize_codex_model("gpt-5.4-2026-03-01-xhigh"),
            Some("gpt-5.4")
        );
        assert_eq!(
            normalize_codex_model("gpt-5.1-codex-max"),
            Some("gpt-5.1-codex-max")
        );
        assert_eq!(
            normalize_codex_model("mirasim-byok/gpt-6-astra"),
            Some("gpt-6-astra")
        );
        assert_eq!(
            normalize_codex_model("mirasim-byok/gpt-6.1-sol"),
            Some("gpt-6.1-sol")
        );
        assert_eq!(
            normalize_codex_model("gpt-6.2-astra"),
            Some("gpt-6.2-astra")
        );
        assert_eq!(
            normalize_codex_model("gpt-6.3-astra"),
            Some("gpt-6.3-astra")
        );
        assert_eq!(normalize_codex_model("gpt-6.2-sol"), Some("gpt-6.2-sol"));
        assert_eq!(normalize_codex_model("o3-mini"), None);
        let cost = codex_cost_usd(
            Some("gpt-5.5"),
            CodexTokens {
                input: 1_000_000,
                cached_input: 800_000,
                output: 100_000,
                ..Default::default()
            },
        )
        .unwrap();
        // 200k * 5 + 800k * 0.5 + 100k * 30 = 1.0 + 0.4 + 3.0 = 4.4
        assert!((cost - 4.4).abs() < 1e-9, "got {cost}");
    }
}
