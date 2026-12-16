//! Pure timing and transcript helpers shared by planning and rendering.
//!
//! These are the pieces of `media.timeline`, `media.transcription` and `ai`
//! that do not need ffmpeg, numpy or a browser. Planning must cut at exactly
//! the same word boundaries as the renderer, so both implementations use these
//! functions rather than a second approximation.

use std::cmp::Reverse;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

/// Extra seconds after a clip's last word. Word ends land before the final
/// consonant decays, so a short tail is kept.
pub const CLIP_END_PADDING_SECONDS: f64 = 0.35;
/// The tail stops this far before the next spoken word.
pub const CLIP_END_NEXT_WORD_GUARD_SECONDS: f64 = 0.03;
/// Silence kept before the first word of a clip.
pub const CLIP_START_LEAD_IN_SECONDS: f64 = 0.1;
/// A pause this long can end a sentence unit.
pub const SENTENCE_PAUSE_BOUNDARY_SECONDS: f64 = 0.8;
/// Audible silence left after cleanup compresses a long pause.
pub const PAUSE_RETAINED_SILENCE_SECONDS: f64 = 0.4;

/// A zero-duration ASR word gets this much time.
pub const REPAIRED_WORD_MS: i64 = 120;
/// A neighbouring word keeps at least this much of its own duration.
pub const MIN_LENDER_WORD_MS: i64 = 60;

/// One sidecar word, with timings in integer milliseconds.
#[derive(Debug, Clone, PartialEq)]
pub struct WordTiming {
    pub text: String,
    pub start_ms: i64,
    pub end_ms: i64,
    pub confidence: Option<f64>,
    pub speaker: Option<String>,
}

impl WordTiming {
    /// Read a word from a transcript cache entry. Entries without numeric
    /// timings are skipped by the caller; this returns `None` for them.
    pub fn from_json(value: &Value) -> Option<Self> {
        let start_ms = json_ms(value.get("start")?)?;
        let end_ms = json_ms(value.get("end")?)?;
        let speaker = value
            .get("speaker")
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(str::to_string);
        let confidence = value
            .get("confidence")
            .and_then(Value::as_f64)
            .filter(|number| number.is_finite());
        Some(Self {
            text: python_text(value.get("text")),
            start_ms,
            end_ms,
            confidence,
            speaker,
        })
    }
}

fn python_text(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
    }
}

/// Python `int(value)` for an ASR millisecond timestamp.
fn json_ms(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|value| value as i64)),
        _ => None,
    }
}

fn round_i64(value: f64) -> i64 {
    value.round_ties_even() as i64
}

fn is_degenerate(word: &WordTiming) -> bool {
    word.end_ms <= word.start_ms
}

/// Give zero-duration ASR words a short slot, keeping every word in order.
///
/// A run stamped at one instant first takes free time from the gaps around it,
/// then borrows from its neighbours. The input is never modified: transcript
/// caches are shared by the caption and planning paths.
pub fn repair_word_timings(words: &[WordTiming]) -> Vec<WordTiming> {
    let mut repaired = words.to_vec();
    if !repaired.iter().any(is_degenerate) {
        return repaired;
    }

    let count = repaired.len();
    let mut index = 0;
    while index < count {
        if !is_degenerate(&repaired[index]) {
            index += 1;
            continue;
        }
        let anchor = repaired[index].start_ms;
        let mut run_end = index;
        while run_end + 1 < count
            && is_degenerate(&repaired[run_end + 1])
            && repaired[run_end + 1].start_ms == anchor
        {
            run_end += 1;
        }
        let run_length = (run_end - index + 1) as i64;
        let wanted = run_length * REPAIRED_WORD_MS;
        let previous = index
            .checked_sub(1)
            .map(|position| repaired[position].clone());
        let following = repaired.get(run_end + 1).cloned();

        let right_limit = following
            .as_ref()
            .map_or(anchor + wanted, |word| word.start_ms);
        let left_limit = previous.as_ref().map_or(0, |word| word.end_ms);
        let mut high = anchor.max(right_limit.min(anchor + wanted));
        let mut low = anchor.min(left_limit.max(anchor - (wanted - (high - anchor))));

        let spare = |word: Option<&WordTiming>, edge: i64, from_start: bool| -> i64 {
            let Some(word) = word else {
                return 0;
            };
            let remaining = if from_start {
                word.end_ms - edge
            } else {
                edge - word.start_ms
            };
            if remaining <= 0 {
                return 0;
            }
            // Very short neighbours still lend a third so the slot is visible.
            (remaining - MIN_LENDER_WORD_MS)
                .min(remaining / 2)
                .max(remaining / 3)
        };

        let missing = wanted - (high - low);
        if missing > 0 {
            let right_spare = spare(following.as_ref(), high, true);
            let left_spare = spare(previous.as_ref(), low, false);
            let take_right = right_spare.min(missing - left_spare.min(missing / 2));
            let take_left = left_spare.min(missing - take_right);
            high += take_right;
            low -= take_left;
        }
        if high - low < run_length {
            high = low + run_length;
        }
        if let Some(position) = repaired.get_mut(run_end + 1) {
            if position.start_ms < high && high < position.end_ms {
                position.start_ms = high;
            }
        }
        if let Some(position) = index.checked_sub(1) {
            let word = &mut repaired[position];
            if word.start_ms < low && low < word.end_ms {
                word.end_ms = low;
            }
        }

        let step = (high - low) as f64 / run_length as f64;
        for offset in 0..run_length {
            let word = &mut repaired[index + offset as usize];
            word.start_ms = low + round_i64(step * offset as f64);
            word.end_ms = low + round_i64(step * (offset + 1) as f64);
        }
        index = run_end + 1;
    }

    repaired
}

/// End a clip shortly after its last word, but never inside the next one.
pub fn padded_clip_end(word_end: f64, next_word_start: Option<f64>, padding_seconds: f64) -> f64 {
    let end = word_end + padding_seconds.max(0.0);
    next_word_start.map_or(end, |next| {
        end.min(word_end.max(next - CLIP_END_NEXT_WORD_GUARD_SECONDS))
    })
}

/// Start a clip before a word, without crossing the previous word's end.
pub fn start_before_word(words: &[(f64, f64)], index: usize, lead_in_seconds: f64) -> f64 {
    let mut start = words[index].0 - lead_in_seconds;
    if index > 0 {
        start = start.max(words[index - 1].1);
    }
    start.max(0.0)
}

/// Join word tokens into a sentence, repairing punctuation split by ASR.
pub fn join_transcript_tokens(tokens: &[String]) -> String {
    let joined = tokens
        .iter()
        .map(|token| token.trim())
        .filter(|token| !token.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let mut text = joined;
    for (before, after) in [
        (" ,", ","),
        (" .", "."),
        (" !", "!"),
        (" ?", "?"),
        (" ;", ";"),
        (" :", ":"),
        (" n't", "n't"),
        (" 're", "'re"),
        (" 've", "'ve"),
        (" 'll", "'ll"),
        (" 'd", "'d"),
        (" 'm", "'m"),
        (" 's", "'s"),
    ] {
        text = text.replace(before, after);
    }
    text.trim().to_string()
}

/// A timed line from an analysis transcript.
#[derive(Debug, Clone, PartialEq)]
pub struct TranscriptSpan {
    pub start_seconds: i64,
    pub end_seconds: i64,
    pub text: String,
}

static TRANSCRIPT_SPAN_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^\[(?P<start>\d{1,3}:\d{2}(?::\d{2})?)\s*-\s*(?P<end>\d{1,3}:\d{2}(?::\d{2})?)\]\s*(?P<text>.*)$",
    )
    .expect("the transcript span pattern is valid")
});

fn parse_transcript_timestamp(timestamp: &str) -> Option<i64> {
    let parts = timestamp
        .split(':')
        .map(|part| part.parse::<i64>().ok())
        .collect::<Option<Vec<_>>>()?;
    match parts.as_slice() {
        [minutes, seconds] => Some(minutes * 60 + seconds),
        [hours, minutes, seconds] => Some(hours * 3600 + minutes * 60 + seconds),
        _ => None,
    }
}

/// Parse `[MM:SS - MM:SS] Speaker: text` lines into spans.
pub fn parse_transcript_spans(transcript: &str) -> Vec<TranscriptSpan> {
    transcript
        .lines()
        .filter_map(|line| {
            let captures = TRANSCRIPT_SPAN_RE.captures(line.trim())?;
            let start_seconds = parse_transcript_timestamp(&captures["start"])?;
            let end_seconds = parse_transcript_timestamp(&captures["end"])?;
            if end_seconds <= start_seconds {
                return None;
            }
            Some(TranscriptSpan {
                start_seconds,
                end_seconds,
                text: captures["text"].trim().to_string(),
            })
        })
        .collect()
}

/// Strip everything except ASCII letters, digits and apostrophes.
pub fn normalize_cleanup_token(value: &str) -> String {
    value
        .to_lowercase()
        .chars()
        .filter(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || *ch == '\'')
        .collect()
}

/// Words and phrases cleanup removes, normalized and longest first.
pub fn build_cleanup_phrases(
    remove_filler_words: bool,
    filtered_words: &[String],
    language_code: Option<&str>,
) -> Vec<Vec<String>> {
    let mut raw = Vec::new();
    if remove_filler_words {
        raw.extend(crate::clip_cleanup::default_filtered_words(language_code));
    }
    raw.extend(filtered_words.iter().cloned());

    let mut phrases: Vec<Vec<String>> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for phrase in raw {
        let tokens: Vec<String> = phrase
            .split_whitespace()
            .map(normalize_cleanup_token)
            .filter(|token| !token.is_empty())
            .collect();
        if tokens.is_empty() || !seen.insert(tokens.clone()) {
            continue;
        }
        phrases.push(tokens);
    }
    phrases.sort_by_key(|phrase| Reverse(phrase.len()));
    phrases
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn word(text: &str, start: i64, end: i64) -> WordTiming {
        WordTiming {
            text: text.to_string(),
            start_ms: start,
            end_ms: end,
            confidence: Some(0.99),
            speaker: None,
        }
    }

    #[test]
    fn zero_length_words_get_a_readable_slot_without_mutating_the_input() {
        let words = vec![
            word("bro.", 580850, 581250),
            word("And", 581250, 581250),
            word("I", 581250, 581250),
            word("did", 581250, 581250),
            word("zero", 581250, 581250),
            word("damage", 581250, 581690),
            word("to", 581690, 581870),
            word("Shark", 581870, 582270),
        ];
        let repaired = repair_word_timings(&words);

        assert!(repaired[1..5]
            .iter()
            .all(|item| item.end_ms - item.start_ms >= 90));
        assert!(repaired[0].end_ms - repaired[0].start_ms >= 150);
        assert!(repaired[5].end_ms - repaired[5].start_ms >= 150);
        assert_eq!(repaired[0].start_ms, 580850);
        assert_eq!(repaired[5].end_ms, 581690);
        for pair in repaired.windows(2) {
            assert!(pair[0].end_ms <= pair[1].start_ms);
        }
        assert_eq!(words[1].start_ms, words[1].end_ms);
    }

    #[test]
    fn one_zero_length_word_borrows_from_both_neighbours() {
        let words = vec![
            word("a", 541160, 541460),
            word("game", 541460, 541460),
            word("in", 541460, 541560),
            word("my", 541560, 541720),
            word("life.", 541720, 542100),
        ];
        let repaired = repair_word_timings(&words);
        assert!(repaired.iter().all(|item| item.end_ms > item.start_ms));
        assert!(repaired[1].end_ms - repaired[1].start_ms >= 120);
        assert!(repaired[0].start_ms == words[0].start_ms);
        assert!(repaired[4].end_ms == words[4].end_ms);
    }

    #[test]
    fn well_timed_words_are_left_alone() {
        let words = vec![word("hello", 0, 300), word("there", 300, 600)];
        assert_eq!(repair_word_timings(&words), words);
    }

    #[test]
    fn a_word_timing_can_be_read_from_the_cache() {
        let raw = json!({
            "text": "Hello", "start": 1000, "end": 1400,
            "confidence": 0.8, "speaker": "A"
        });
        assert_eq!(
            WordTiming::from_json(&raw),
            Some(WordTiming {
                text: "Hello".to_string(),
                start_ms: 1000,
                end_ms: 1400,
                confidence: Some(0.8),
                speaker: Some("A".to_string()),
            })
        );
        assert_eq!(WordTiming::from_json(&json!({"text": "x"})), None);
    }

    #[test]
    fn the_tail_stops_before_the_next_word() {
        assert_eq!(padded_clip_end(5.0, None, CLIP_END_PADDING_SECONDS), 5.35);
        assert_eq!(
            padded_clip_end(5.0, Some(6.0), CLIP_END_PADDING_SECONDS),
            5.35
        );
        assert_eq!(
            padded_clip_end(5.0, Some(5.2), CLIP_END_PADDING_SECONDS),
            5.17
        );
        assert_eq!(
            padded_clip_end(5.0, Some(4.9), CLIP_END_PADDING_SECONDS),
            5.0
        );
    }

    #[test]
    fn a_cut_in_stays_after_the_previous_word() {
        let words = [(4.9, 5.0), (6.0, 6.5), (8.0, 8.5)];
        for (index, expected) in [(0, 4.8), (1, 5.9), (2, 7.9)] {
            assert!((start_before_word(&words, index, 0.1) - expected).abs() < 1e-9);
        }
    }

    #[test]
    fn word_tokens_join_with_repaired_punctuation() {
        let tokens: Vec<String> = [" I ", "do n't", "know ,", "really", "!"]
            .into_iter()
            .map(str::to_string)
            .collect();
        assert_eq!(join_transcript_tokens(&tokens), "I don't know, really!");
    }

    #[test]
    fn transcript_spans_read_mmss_and_hhmmss() {
        let text = [
            "[00:00 - 00:04] Speaker A: Welcome back.",
            "not a timed line",
            "[01:02:03 - 01:02:08] And that is it.",
            "[00:05 - 00:04] Reversed.",
        ]
        .join("\n");
        assert_eq!(
            parse_transcript_spans(&text),
            vec![
                TranscriptSpan {
                    start_seconds: 0,
                    end_seconds: 4,
                    text: "Speaker A: Welcome back.".to_string(),
                },
                TranscriptSpan {
                    start_seconds: 3723,
                    end_seconds: 3728,
                    text: "And that is it.".to_string(),
                },
            ]
        );
    }

    #[test]
    fn cleanup_phrases_are_normalized_deduplicated_and_longest_first() {
        let extra = vec![
            "  Um  ".to_string(),
            "kind of".to_string(),
            "um".to_string(),
        ];
        let phrases = build_cleanup_phrases(true, &extra, Some("en"));
        assert_eq!(phrases[0], vec!["kind".to_string(), "of".to_string()]);
        assert!(phrases.contains(&vec!["um".to_string()]));
        let um_count = phrases
            .iter()
            .filter(|phrase| phrase.as_slice() == ["um"])
            .count();
        assert_eq!(um_count, 1);
        assert!(build_cleanup_phrases(false, &[], None).is_empty());
    }
}
