//! Backend services for Module 7 (8-Media Interactive Review Loop):
//! - `browser:lookupSource`: Ripgrep-powered DOM-to-source reverse lookup (id/class/text -> file:line)
//! - `media:analyzeSpan`: Real `ffmpeg` waveform extraction, `volumedetect` dBFS / clipping / silence
//!   analysis, and mono WAV / video keyframe slicing (all via `finish::run_timeout`, never blocking UI).

use grep_regex::RegexMatcherBuilder;
use grep_searcher::sinks::UTF8;
use grep_searcher::{BinaryDetection, SearcherBuilder};
use ignore::WalkBuilder;
use serde_json::{json, Value};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use super::{finish, Backend, Call, Reply};

/// Searches workspace source files for the best match to a picked DOM element's id / class / text.
pub fn lookup_dom_source(
    root: &str,
    id: &str,
    class_name: &str,
    text: &str,
) -> Vec<(String, u64, String, u32)> {
    if root.is_empty() || !Path::new(root).is_dir() {
        return Vec::new();
    }
    let mut needles: Vec<(String, u32)> = Vec::new();
    if !id.trim().is_empty() {
        needles.push((id.trim().to_owned(), 100));
    }
    for cls in class_name
        .split_whitespace()
        .filter(|c| c.len() >= 4 && !c.starts_with("hover:") && !c.starts_with("flex"))
        .take(3)
    {
        needles.push((cls.to_owned(), 70));
    }
    let clean_txt = text.trim();
    if clean_txt.chars().count() >= 3 && clean_txt.chars().count() <= 60 {
        needles.push((clean_txt.to_owned(), 55));
    }
    if needles.is_empty() {
        return Vec::new();
    }

    let mut hits: Vec<(String, u64, String, u32)> = Vec::new();
    let mut searcher = SearcherBuilder::new()
        .binary_detection(BinaryDetection::quit(b'\x00'))
        .line_number(true)
        .build();

    let walker = WalkBuilder::new(root)
        .hidden(false)
        .max_depth(Some(8))
        .build();

    let mut scanned = 0usize;
    for entry in walker.flatten() {
        if scanned > 1200 || hits.len() >= 24 {
            break;
        }
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if !matches!(
            ext.as_str(),
            "tsx" | "jsx" | "ts" | "js" | "vue" | "svelte" | "html" | "css" | "scss" | "rs"
        ) {
            continue;
        }
        scanned += 1;
        for (needle, score) in &needles {
            let Ok(matcher) = RegexMatcherBuilder::new()
                .fixed_strings(true)
                .case_insensitive(false)
                .build(needle)
            else {
                continue;
            };
            let rel = path
                .strip_prefix(root)
                .unwrap_or(path)
                .to_string_lossy()
                .into_owned();
            let mut found_here = false;
            let _ = searcher.search_path(
                &matcher,
                path,
                UTF8(|lnum, line| {
                    if !found_here {
                        hits.push((
                            rel.clone(),
                            lnum,
                            line.trim().chars().take(120).collect(),
                            *score,
                        ));
                        found_here = true;
                    }
                    Ok(false)
                }),
            );
            if found_here {
                break;
            }
        }
    }
    hits.sort_by(|a, b| b.3.cmp(&a.3).then_with(|| a.0.cmp(&b.0)));
    hits.truncate(8);
    hits
}

/// Parses `ffmpeg -af volumedetect` stderr lines for `(mean_volume_db, max_volume_db)`.
pub fn parse_volumedetect(stderr: &str) -> (Option<f64>, Option<f64>) {
    let mut mean = None;
    let mut max = None;
    for line in stderr.lines() {
        if let Some(rest) = line.split("mean_volume:").nth(1) {
            if let Some(tok) = rest.split_whitespace().next() {
                mean = tok.parse::<f64>().ok();
            }
        }
        if let Some(rest) = line.split("max_volume:").nth(1) {
            if let Some(tok) = rest.split_whitespace().next() {
                max = tok.parse::<f64>().ok();
            }
        }
    }
    (mean, max)
}

/// Downsamples signed 16-bit LE mono PCM bytes into `bars` normalized peak values (`0.0..=1.0`).
pub fn compute_waveform_peaks(pcm_s16le: &[u8], bars: usize) -> Vec<f32> {
    let samples = pcm_s16le.len() / 2;
    if samples == 0 || bars == 0 {
        return Vec::new();
    }
    let bucket = (samples / bars).max(1);
    let mut peaks = Vec::with_capacity(bars);
    for bi in 0..bars {
        let start = bi * bucket;
        if start >= samples {
            break;
        }
        let end = ((bi + 1) * bucket).min(samples);
        let mut max_amp = 0i32;
        for s in start..end {
            let v = i16::from_le_bytes([pcm_s16le[s * 2], pcm_s16le[s * 2 + 1]]);
            let a = (v as i32).abs();
            if a > max_amp {
                max_amp = a;
            }
        }
        peaks.push(((max_amp as f32) / 32768.0).clamp(0.02, 1.0));
    }
    peaks
}

fn run_media_analysis(file_path: &str, start_sec: f64, end_sec: f64, is_video: bool) -> Value {
    // 1. Extract mono 8kHz PCM for 96-bar waveform + duration
    let mut wf_cmd = Command::new("ffmpeg");
    wf_cmd.args([
        "-v", "error", "-i", file_path, "-ac", "1", "-ar", "8000", "-f", "s16le", "-",
    ]);
    let (peaks, duration_sec, ffmpeg_ok) =
        match finish::run_timeout(wf_cmd, Duration::from_secs(10)) {
            Ok(ended) if !ended.stdout.is_empty() => {
                let samples = ended.stdout.len() / 2;
                let dur = samples as f64 / 8000.0;
                (compute_waveform_peaks(&ended.stdout, 96), dur, true)
            }
            Ok(_) => (Vec::new(), 0.0, true),
            Err(_) => (Vec::new(), 0.0, false),
        };

    if !ffmpeg_ok {
        let hint = if cfg!(windows) {
            "winget install -e --id Gyan.FFmpeg"
        } else if cfg!(target_os = "macos") {
            "brew install ffmpeg"
        } else {
            "sudo apt install ffmpeg"
        };
        return json!({
            "ok": false,
            "ffmpegMissing": true,
            "installCommand": hint,
            "error": format!("未检测到 ffmpeg（{hint}），安装后即可启用波形提取与 dBFS 电平分析。"),
        });
    }

    let s0 = start_sec.max(0.0);
    let s1 = if end_sec > s0 {
        end_sec
    } else if duration_sec > 0.0 {
        duration_sec.min(s0 + 10.0)
    } else {
        s0 + 5.0
    };

    // 2. Run real `volumedetect` over [s0, s1]
    let mut vd_cmd = Command::new("ffmpeg");
    vd_cmd.args([
        "-ss",
        &format!("{s0:.3}"),
        "-to",
        &format!("{s1:.3}"),
        "-i",
        file_path,
        "-af",
        "volumedetect",
        "-f",
        "null",
        "-",
    ]);
    let (mean_db, max_db) = finish::run_timeout(vd_cmd, Duration::from_secs(10))
        .ok()
        .map(|e| parse_volumedetect(&String::from_utf8_lossy(&e.stderr)))
        .unwrap_or((None, None));
    let clipping = max_db.is_some_and(|m| m >= -0.3);
    let silent = mean_db.is_some_and(|m| m <= -50.0);

    // 3. Slice temporary mono WAV (or video keyframe PNG) for direct agent inspection
    let out_dir = std::env::temp_dir().join("gugugaga-media-spans");
    let _ = std::fs::create_dir_all(&out_dir);
    let stamp = super::now();
    let mut clip_path: Option<String> = None;
    let mut frame_path: Option<String> = None;

    let wav_out = out_dir.join(format!("span-{stamp}.wav"));
    let mut slice_cmd = Command::new("ffmpeg");
    slice_cmd.args([
        "-y",
        "-v",
        "error",
        "-ss",
        &format!("{s0:.3}"),
        "-to",
        &format!("{s1:.3}"),
        "-i",
        file_path,
        "-ac",
        "1",
        "-ar",
        "16000",
        wav_out.to_str().unwrap_or_default(),
    ]);
    if finish::run_timeout(slice_cmd, Duration::from_secs(10))
        .is_ok_and(|e| e.status.is_some_and(|s| s.success()) && wav_out.is_file())
    {
        clip_path = Some(wav_out.to_string_lossy().into_owned());
    }

    if is_video {
        let mid = (s0 + s1) * 0.5;
        let png_out = out_dir.join(format!("frame-{stamp}.png"));
        let mut fr_cmd = Command::new("ffmpeg");
        fr_cmd.args([
            "-y",
            "-v",
            "error",
            "-ss",
            &format!("{mid:.3}"),
            "-i",
            file_path,
            "-frames:v",
            "1",
            png_out.to_str().unwrap_or_default(),
        ]);
        if finish::run_timeout(fr_cmd, Duration::from_secs(8))
            .is_ok_and(|e| e.status.is_some_and(|s| s.success()) && png_out.is_file())
        {
            frame_path = Some(png_out.to_string_lossy().into_owned());
        }
    }

    json!({
        "ok": true,
        "durationSec": duration_sec,
        "startSec": s0,
        "endSec": s1,
        "peaks": peaks,
        "meanVolumeDb": mean_db,
        "maxVolumeDb": max_db,
        "clipping": clipping,
        "silent": silent,
        "clipPath": clip_path,
        "framePath": frame_path,
    })
}

pub fn answer(_backend: &Backend, call: &Call) -> Option<Reply> {
    let first = call.arg(0).clone();
    match call.channel.as_str() {
        "browser:lookupSource" => Reply::later(move || {
            let root = first["rootPath"].as_str().unwrap_or_default();
            let id = first["id"].as_str().unwrap_or_default();
            let cls = first["className"].as_str().unwrap_or_default();
            let text = first["text"].as_str().unwrap_or_default();
            let matches: Vec<Value> = lookup_dom_source(root, id, cls, text)
                .into_iter()
                .map(|(file, line, snippet, score)| {
                    json!({ "file": file, "line": line, "snippet": snippet, "score": score })
                })
                .collect();
            Ok(json!({ "matches": matches }))
        }),
        "media:analyzeSpan" => Reply::later(move || {
            let fp = first["filePath"].as_str().unwrap_or_default();
            if fp.is_empty() || !Path::new(fp).is_file() {
                return Err("media file not found".into());
            }
            let s0 = first["startSec"].as_f64().unwrap_or(0.0);
            let s1 = first["endSec"].as_f64().unwrap_or(0.0);
            let is_video = first["isVideo"] == true;
            Ok(run_media_analysis(fp, s0, s1, is_video))
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_volumedetect_and_waveform_peaks() {
        let sample = "[Parsed_volumedetect_0] mean_volume: -14.2 dB\n[Parsed_volumedetect_0] max_volume: -0.1 dB\n";
        let (mean, max) = parse_volumedetect(sample);
        assert_eq!(mean, Some(-14.2));
        assert_eq!(max, Some(-0.1));

        let mut pcm = Vec::new();
        for i in 0..160 {
            let v: i16 = if i < 80 { 8000 } else { 24000 };
            pcm.extend_from_slice(&v.to_le_bytes());
        }
        let peaks = compute_waveform_peaks(&pcm, 2);
        assert_eq!(peaks.len(), 2);
        assert!(peaks[1] > peaks[0]);
    }
}
