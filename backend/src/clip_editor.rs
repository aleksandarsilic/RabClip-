//! Clip editing helpers for trim/split/merge/caption/export workflows.
//!
//! This slice covers the pure pieces: export presets and command construction,
//! ASS timestamp/colour escaping, no-space caption tokenisation and caption
//! timing. Process execution and ffprobe probing arrive with the media module.

use serde_json::{json, Value};
use unicode_general_category::{get_general_category, GeneralCategory};
use uuid::Uuid;

/// Frame rates above this are reduced before scaling, so exports stay portable.
pub const MAX_OUTPUT_FPS: f64 = 60.0;
pub const FPS_EPSILON: f64 = 0.01;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExportPreset {
    pub name: &'static str,
    pub width: u32,
    pub height: u32,
    pub video_bitrate: &'static str,
    pub audio_bitrate: &'static str,
}

pub const EXPORT_PRESETS: &[(&str, ExportPreset)] = &[
    (
        "tiktok",
        ExportPreset {
            name: "tiktok",
            width: 1080,
            height: 1920,
            video_bitrate: "10M",
            audio_bitrate: "192k",
        },
    ),
    (
        "reels",
        ExportPreset {
            name: "reels",
            width: 1080,
            height: 1920,
            video_bitrate: "12M",
            audio_bitrate: "192k",
        },
    ),
    (
        "shorts",
        ExportPreset {
            name: "shorts",
            width: 1080,
            height: 1920,
            video_bitrate: "10M",
            audio_bitrate: "192k",
        },
    ),
];

/// Resolve an export preset by its public name.
pub fn export_preset(name: &str) -> Option<&'static ExportPreset> {
    EXPORT_PRESETS
        .iter()
        .find(|(key, _)| *key == name)
        .map(|(_, preset)| preset)
}

/// `{prefix}_{12 hex}.mp4`, new for every call.
pub fn safe_name(prefix: &str) -> String {
    let hex = Uuid::new_v4().simple().to_string();
    format!("{prefix}_{}.mp4", &hex[..12])
}

/// Double an ffmpeg bitrate written as `10M` or `256k`.
pub fn double_bitrate(value: &str) -> String {
    let normalized = value.trim().to_lowercase();
    if let Some(number) = normalized.strip_suffix('m') {
        return format!("{}M", (number.parse::<f64>().unwrap_or(0.0) * 2.0) as i64);
    }
    if let Some(number) = normalized.strip_suffix('k') {
        return format!("{}k", (number.parse::<f64>().unwrap_or(0.0) * 2.0) as i64);
    }
    value.to_string()
}

fn owned(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| (*arg).to_string()).collect()
}

/// The standard libx264/AAC encode arguments for intermediate clips.
pub fn encode_args(audio_bitrate: &str) -> Vec<String> {
    let mut args = owned(&[
        "-c:v",
        "libx264",
        "-preset",
        "slow",
        "-crf",
        "18",
        "-pix_fmt",
        "yuv420p",
        "-profile:v",
        "high",
        "-c:a",
        "aac",
        "-b:a",
    ]);
    args.push(audio_bitrate.to_string());
    args.extend(owned(&["-movflags", "+faststart"]));
    args
}

/// ASS clock: `h:mm:ss.cc`, never negative.
pub fn ass_timestamp(seconds: f64) -> String {
    let seconds = seconds.max(0.0);
    let hours = (seconds / 3600.0).floor() as i64;
    let minutes = ((seconds % 3600.0) / 60.0).floor() as i64;
    let secs = seconds - (hours as f64 * 3600.0) - (minutes as f64 * 60.0);
    format!("{hours}:{minutes:02}:{secs:05.2}")
}

/// `#RRGGBB` to ASS's reversed `&H00BBGGRR&`.
pub fn ass_color(hex_color: &str) -> String {
    let value = if hex_color.trim().is_empty() {
        "#FFFFFF".to_string()
    } else {
        hex_color.trim().to_string()
    };
    let value = value.trim_start_matches('#');
    let value = if value.chars().count() != 6 {
        "FFFFFF".to_string()
    } else {
        value.to_string()
    };
    let chars: Vec<char> = value.chars().collect();
    let red: String = chars[0..2].iter().collect();
    let green: String = chars[2..4].iter().collect();
    let blue: String = chars[4..6].iter().collect();
    format!("&H00{blue}{green}{red}&")
}

/// Escape literal ASS text so braces and backslashes never become override tags.
pub fn escape_ass_text(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('{', "\\{")
        .replace('}', "\\}")
}

fn value_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => "None".to_string(),
        other => other.to_string(),
    }
}

fn timed_text(word: &Value) -> String {
    word.get("text").map(value_text).unwrap_or_default()
}

fn is_combining_mark(ch: char) -> bool {
    matches!(
        get_general_category(ch),
        GeneralCategory::NonspacingMark
            | GeneralCategory::SpacingMark
            | GeneralCategory::EnclosingMark
    )
}

/// Words of a clip's caption text, ready for per-word timing.
///
/// Chinese, Japanese and Thai clips store text without spaces, which would
/// otherwise read as a single word held for the whole clip. Unedited text gets
/// the transcript's own words back; edited text is split by character.
pub fn caption_tokens(text: &str, timed_words: &[Value]) -> Vec<String> {
    let tokens: Vec<String> = text.split_whitespace().map(str::to_string).collect();
    let joined: String = tokens.concat();
    if !crate::workflows::language::is_no_space(None, &joined) {
        return tokens;
    }
    let spoken: Vec<String> = timed_words
        .iter()
        .map(|word| timed_text(word).trim().to_string())
        .filter(|word| !word.is_empty())
        .collect();
    if spoken.concat() == joined {
        return spoken;
    }
    let mut characters: Vec<String> = Vec::new();
    for character in joined.chars() {
        // Combining marks (Thai vowels and tones) stay on their base character.
        if is_combining_mark(character) {
            if let Some(last) = characters.last_mut() {
                last.push(character);
                continue;
            }
        }
        characters.push(character.to_string());
    }
    characters
}

fn number_field(word: &Value, key: &str) -> f64 {
    word.get(key).and_then(Value::as_f64).unwrap_or(0.0)
}

/// Apply edited text to source timings, or evenly split when none exist.
pub fn caption_words_with_timings(
    words: &[String],
    timed_words: &[Value],
    duration: f64,
) -> Vec<Value> {
    if words.is_empty() {
        return Vec::new();
    }
    if !timed_words.is_empty() {
        let source_count = timed_words.len();
        let edited_count = words.len();
        if edited_count == source_count {
            return words
                .iter()
                .zip(timed_words.iter())
                .map(|(word, timed)| {
                    json!({
                        "text": word,
                        "start": number_field(timed, "start"),
                        "end": number_field(timed, "end"),
                        "confidence": timed.get("confidence").cloned().unwrap_or(json!(1.0)),
                    })
                })
                .collect();
        }

        // Word counts differ: spread the edited words proportionally across the
        // spoken span so timings stay strictly increasing (no stacked words).
        let span_start = number_field(&timed_words[0], "start");
        let span_end = number_field(&timed_words[timed_words.len() - 1], "end")
            .max(span_start + 0.05 * edited_count as f64);
        let step = (span_end - span_start) / edited_count as f64;
        return words
            .iter()
            .enumerate()
            .map(|(index, word)| {
                let start = span_start + index as f64 * step;
                json!({
                    "text": word,
                    "start": start,
                    "end": start + step,
                    "confidence": 1.0,
                })
            })
            .collect();
    }

    let word_duration = (duration / words.len().max(1) as f64).max(0.1);
    words
        .iter()
        .enumerate()
        .map(|(index, word)| {
            let start = index as f64 * word_duration;
            json!({
                "text": word,
                "start": start,
                "end": duration.min((index + 1) as f64 * word_duration),
                "confidence": 1.0,
            })
        })
        .collect()
}

/// Parse an ffmpeg `HH:MM:SS.ffffff` progress clock.
pub fn ffmpeg_clock_seconds(value: &str) -> Option<f64> {
    let pieces: Vec<&str> = value.trim().split(':').collect();
    if pieces.len() != 3 {
        return None;
    }
    let hours: i64 = pieces[0].trim().parse().ok()?;
    let minutes: i64 = pieces[1].trim().parse().ok()?;
    let seconds: f64 = pieces[2].trim().parse().ok()?;
    if minutes < 0 || seconds < 0.0 {
        return None;
    }
    Some(hours as f64 * 3600.0 + minutes as f64 * 60.0 + seconds)
}

/// Scale/pad filter for a preset, with an fps cap for high-frame-rate sources.
pub fn export_scale_filter(preset: &ExportPreset, fps: Option<f64>) -> String {
    let scale_filter = format!(
        "scale={}:{}:force_original_aspect_ratio=decrease:flags=lanczos,\
         pad={}:{}:(ow-iw)/2:(oh-ih)/2,setsar=1",
        preset.width, preset.height, preset.width, preset.height
    );
    if fps.is_some_and(|fps| fps > MAX_OUTPUT_FPS + FPS_EPSILON) {
        format!("fps={MAX_OUTPUT_FPS:.0},{scale_filter}")
    } else {
        scale_filter
    }
}

/// The exact ffmpeg command a preset export runs.
pub fn export_command(
    input_path: &str,
    destination: &str,
    preset: &ExportPreset,
    fps: Option<f64>,
) -> Vec<String> {
    let mut command = owned(&["ffmpeg", "-y", "-i", input_path]);
    command.extend(owned(&["-vf", &export_scale_filter(preset, fps)]));
    command.extend(owned(&[
        "-c:v",
        "libx264",
        "-preset",
        "slow",
        "-crf",
        "18",
        "-maxrate",
        preset.video_bitrate,
        "-bufsize",
    ]));
    command.push(double_bitrate(preset.video_bitrate));
    command.extend(owned(&[
        "-pix_fmt",
        "yuv420p",
        "-profile:v",
        "high",
        "-c:a",
        "aac",
        "-b:a",
        preset.audio_bitrate,
        "-ar",
        "48000",
        "-movflags",
        "+faststart",
        destination,
    ]));
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_match_their_public_names() {
        assert_eq!(export_preset("tiktok").unwrap().video_bitrate, "10M");
        assert_eq!(export_preset("reels").unwrap().video_bitrate, "12M");
        assert_eq!(export_preset("shorts").unwrap().video_bitrate, "10M");
        assert_eq!(export_preset("tiktok").unwrap().width, 1080);
        assert_eq!(export_preset("tiktok").unwrap().height, 1920);
        assert!(export_preset("nope").is_none());
    }

    #[test]
    fn bitrates_double_and_unknown_units_pass_through() {
        assert_eq!(double_bitrate("10M"), "20M");
        assert_eq!(double_bitrate("256k"), "512k");
        assert_eq!(double_bitrate(" 1.5M "), "3M");
        assert_eq!(double_bitrate("2m"), "4M");
        assert_eq!(double_bitrate("fast"), "fast");
    }

    #[test]
    fn encode_args_use_slow_libx264() {
        let args = encode_args("192k");
        assert_eq!(args[0], "-c:v");
        assert_eq!(args[1], "libx264");
        assert!(args.contains(&"slow".to_string()));
        assert_eq!(args[args.len() - 2], "-movflags");
        assert_eq!(
            &args[args.len() - 6..args.len() - 3],
            &["-c:a", "aac", "-b:a"]
        );
        assert_eq!(args[args.len() - 3], "192k");
    }

    #[test]
    fn ass_timestamps_are_clock_shaped() {
        assert_eq!(ass_timestamp(0.0), "0:00:00.00");
        assert_eq!(ass_timestamp(1.5), "0:00:01.50");
        assert_eq!(ass_timestamp(61.25), "0:01:01.25");
        assert_eq!(ass_timestamp(3661.25), "1:01:01.25");
        assert_eq!(ass_timestamp(-5.0), "0:00:00.00");
    }

    #[test]
    fn ass_colors_reverse_to_bbggrr() {
        assert_eq!(ass_color("#FFE000"), "&H0000E0FF&");
        assert_eq!(ass_color("00FF66"), "&H0066FF00&");
        assert_eq!(ass_color(""), "&H00FFFFFF&");
        assert_eq!(ass_color("#FFF"), "&H00FFFFFF&");
    }

    #[test]
    fn ass_text_escapes_override_characters() {
        assert_eq!(escape_ass_text(r"a\b{c}d"), r"a\\b\{c\}d");
        assert_eq!(escape_ass_text("plain"), "plain");
    }

    #[test]
    fn unedited_chinese_text_gets_the_spoken_words_back() {
        let timed = vec![
            json!({"text": "我们", "start": 0.2, "end": 0.6}),
            json!({"text": "今天", "start": 0.6, "end": 1.0}),
            json!({"text": "聊", "start": 1.0, "end": 1.2}),
            json!({"text": "钱", "start": 1.2, "end": 1.6}),
        ];
        assert_eq!(
            caption_tokens("我们今天聊钱", &timed),
            vec!["我们", "今天", "聊", "钱"]
        );
    }

    #[test]
    fn edited_chinese_text_splits_by_character() {
        let timed = vec![json!({"text": "我们", "start": 0.2, "end": 0.6})];
        assert_eq!(
            caption_tokens("我们聊贷款", &timed),
            "我们聊贷款"
                .chars()
                .map(String::from)
                .collect::<Vec<String>>()
        );
    }

    #[test]
    fn thai_marks_stay_on_their_letter() {
        assert_eq!(
            caption_tokens("\u{0E19}\u{0E49}\u{0E33}\u{0E01}\u{0E34}\u{0E19}", &[]),
            vec![
                "\u{0E19}\u{0E49}",
                "\u{0E33}",
                "\u{0E01}\u{0E34}",
                "\u{0E19}"
            ]
        );
    }

    #[test]
    fn spaced_languages_are_untouched() {
        assert_eq!(
            caption_tokens("We talk about money", &[json!({"text": "We"})]),
            vec!["We", "talk", "about", "money"]
        );
        assert!(caption_tokens("  ", &[]).is_empty());
    }

    #[test]
    fn timings_stay_on_the_words() {
        let timed = vec![
            json!({"text": "我们", "start": 0.2, "end": 0.6}),
            json!({"text": "今天", "start": 0.6, "end": 1.0}),
            json!({"text": "聊", "start": 1.0, "end": 1.2}),
            json!({"text": "钱", "start": 1.2, "end": 1.6}),
        ];
        let words = caption_tokens("我们今天聊钱", &timed);
        let timed_words = caption_words_with_timings(&words, &timed, 2.0);
        let starts: Vec<f64> = timed_words
            .iter()
            .map(|word| word["start"].as_f64().unwrap())
            .collect();
        assert_eq!(starts, vec![0.2, 0.6, 1.0, 1.2]);
    }

    #[test]
    fn differing_word_counts_spread_evenly() {
        let timed = vec![
            json!({"text": "hello", "start": 1.0, "end": 2.0}),
            json!({"text": "world", "start": 2.0, "end": 3.0}),
        ];
        let words = vec!["a".to_string(), "b".to_string(), "c".to_string()];
        let timed_words = caption_words_with_timings(&words, &timed, 3.0);
        let starts: Vec<f64> = timed_words
            .iter()
            .map(|word| word["start"].as_f64().unwrap())
            .collect();
        assert_eq!(starts.len(), 3);
        assert!((starts[0] - 1.0).abs() < 1e-9);
        assert!(starts[1] > starts[0] && starts[2] > starts[1]);
    }

    #[test]
    fn without_timings_words_split_evenly_over_the_duration() {
        let timed_words =
            caption_words_with_timings(&["one".to_string(), "two".to_string()], &[], 2.0);
        assert_eq!(timed_words[0]["start"], json!(0.0));
        assert_eq!(timed_words[0]["end"], json!(1.0));
        assert_eq!(timed_words[1]["start"], json!(1.0));
        assert_eq!(timed_words[1]["end"], json!(2.0));
    }

    #[test]
    fn ffmpeg_clock_parses_progress_timestamps() {
        assert_eq!(ffmpeg_clock_seconds("00:00:01.500000"), Some(1.5));
        assert_eq!(ffmpeg_clock_seconds("01:02:03.5"), Some(3723.5));
        assert_eq!(ffmpeg_clock_seconds("nope"), None);
        assert_eq!(ffmpeg_clock_seconds("1:2"), None);
        assert_eq!(ffmpeg_clock_seconds("00:-1:00"), None);
    }

    #[test]
    fn export_preset_drops_frame_rates_above_60() {
        let preset = export_preset("tiktok").unwrap();
        let filter = export_scale_filter(preset, Some(120.0));
        assert!(filter.starts_with("fps=60,"));
        assert!(filter.contains("scale=1080:1920"));
    }

    #[test]
    fn export_preset_keeps_frame_rates_at_or_below_60() {
        let preset = export_preset("shorts").unwrap();
        let filter = export_scale_filter(preset, Some(30.0));
        assert!(!filter.contains("fps="));
        assert!(filter.contains("pad=1080:1920"));
    }

    #[test]
    fn export_command_matches_the_sync_route() {
        let preset = export_preset("tiktok").unwrap();
        let command = export_command("in.mp4", "out.mp4", preset, Some(120.0));
        assert_eq!(command[0], "ffmpeg");
        let filter = &command[command.iter().position(|arg| arg == "-vf").unwrap() + 1];
        assert!(filter.starts_with("fps=60,"));
        let maxrate = command.iter().position(|arg| arg == "-maxrate").unwrap();
        assert_eq!(command[maxrate + 1], "10M");
        assert_eq!(command[maxrate + 3], "20M");
        assert_eq!(command.last().unwrap(), "out.mp4");
    }

    #[test]
    fn safe_names_are_prefixed_and_mp4() {
        let name = safe_name("trim");
        assert!(name.starts_with("trim_"));
        assert!(name.ends_with(".mp4"));
        assert_eq!(name.len(), "trim_".len() + 12 + ".mp4".len());
    }
}
