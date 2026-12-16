//! How good a cut is after each unit, and how long a run of units plays.
//!
//! `boundary_strength` scores the gap after a unit (0..1). [`SpeechClock`]
//! estimates the rendered length of unit runs after cleanup; every workflow
//! budget is measured with it. The snapping helpers find nearby cut points for
//! planners and validators.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde_json::{Map, Value};

use crate::clip_cleanup::{
    clip_cleanup_enabled_value, default_filtered_words, DEFAULT_PAUSE_THRESHOLD_MS,
};
use crate::media::{
    build_cleanup_phrases, normalize_cleanup_token, PAUSE_RETAINED_SILENCE_SECONDS,
};
use crate::workflows::language::has_sentence_end;
use crate::workflows::units::{EndKind, Unit, UnitIndex};

/// A cut a viewer won't notice: after a sentence, a speaker change or the end.
pub const STRONG_BOUNDARY: f64 = 0.75;
/// The weakest cut a planner may use without relaxing its rules (a long pause).
pub const USABLE_BOUNDARY: f64 = 0.45;

const BASE_STRENGTH: [(&str, f64); 5] = [
    ("speaker", 0.6),
    ("pause", 0.55),
    ("clause", 0.35),
    ("forced", 0.1),
    ("eof", 1.0),
];
/// A pause the sentence carries on after ("so even if you are ⏸ not awake"):
/// a breath, not a break, so it stays below [`USABLE_BOUNDARY`].
pub const MID_SENTENCE_PAUSE_STRENGTH: f64 = 0.4;
/// A silence this long is a scene break, whatever the words around it do.
pub const SCENE_BREAK_SECONDS: f64 = 4.0;
pub const SCENE_BREAK_STRENGTH: f64 = 0.9;
/// A silence longer than this never plays whole, cleanup on or off: the range
/// splits, keeping this much after the last word and before the next. No word
/// is lost. The clock counts only the seconds kept.
pub const DEAD_AIR_SECONDS: f64 = 12.0;
pub const DEAD_AIR_KEEP_AFTER: f64 = 2.0;
pub const DEAD_AIR_KEEP_BEFORE: f64 = 1.0;

fn round_to(value: f64, decimals: i32) -> f64 {
    let factor = 10_f64.powi(decimals);
    (value * factor).round_ties_even() / factor
}

fn base_strength(kind: EndKind) -> f64 {
    BASE_STRENGTH
        .iter()
        .find(|(name, _)| *name == kind.as_str())
        .map_or(0.0, |(_, strength)| *strength)
}

/// Strength of the gap after `unit` (0..1), per its end kind and the silence.
pub fn boundary_strength(unit: &Unit, next_unit: Option<&Unit>) -> f64 {
    let kind = unit.end_kind;
    if next_unit.is_none() || kind == EndKind::Eof {
        return 1.0;
    }
    let mut strength = match kind {
        EndKind::Sentence => {
            let mut strength = 0.75 + 0.25 * unit.gap_after.min(2.0) / 2.0;
            if let Some(next) = next_unit {
                if next.speaker.is_some() && next.speaker != unit.speaker {
                    strength = strength.max(0.9);
                }
            }
            strength
        }
        EndKind::Line => {
            if unit.ends_question || has_sentence_end(unit.text.trim()) {
                0.8
            } else {
                0.6
            }
        }
        EndKind::Pause if next_unit.is_some_and(|next| !next.starts_sentence) => {
            MID_SENTENCE_PAUSE_STRENGTH
        }
        other => base_strength(other),
    };
    if unit.ends_question {
        strength += 0.05;
    }
    if kind != EndKind::Forced && unit.gap_after >= SCENE_BREAK_SECONDS {
        strength = strength.max(SCENE_BREAK_STRENGTH);
    }
    round_to(strength.min(1.0), 4)
}

/// Hashable form of the cleanup settings that change lengths; `None` when off.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CleanupKey {
    pub cut_long_pauses: bool,
    pub pause_threshold_ms: i64,
    pub remove_filler_words: bool,
    pub filtered_words: Vec<String>,
}

fn json_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(object) => !object.is_empty(),
    }
}

fn json_int(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|value| value as i64)),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
}

fn cleanup_field<'a>(cleanup: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    cleanup.get(key)
}

/// Hashable form of the cleanup settings that change lengths; `None` when off.
pub fn cleanup_key(cleanup: Option<&Map<String, Value>>) -> Option<CleanupKey> {
    let cleanup = cleanup?;
    if !clip_cleanup_enabled_value(Some(cleanup)) {
        return None;
    }
    let filtered_words = cleanup_field(cleanup, "filtered_words")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    Some(CleanupKey {
        cut_long_pauses: cleanup_field(cleanup, "cut_long_pauses").is_some_and(json_truthy),
        pause_threshold_ms: cleanup_field(cleanup, "pause_threshold_ms")
            .filter(|value| json_truthy(value))
            .and_then(json_int)
            .unwrap_or(DEFAULT_PAUSE_THRESHOLD_MS),
        remove_filler_words: cleanup_field(cleanup, "remove_filler_words").is_some_and(json_truthy),
        filtered_words,
    })
}

/// Rendered seconds of unit runs under one set of cleanup settings.
///
/// A run `first..last` plays from its first unit's cut-in to its last unit's
/// cut-out, the same ranges [`UnitIndex::ranges_for`] hands the renderer.
/// Cleanup then removes filler words and shortens each pause of at least the
/// threshold to about [`PAUSE_RETAINED_SILENCE_SECONDS`] of audible silence.
/// Prefix sums make each run O(1), so the partitioner can probe thousands.
#[derive(Debug)]
pub struct SpeechClock {
    starts: Vec<f64>,
    ends: Vec<f64>,
    inner: Vec<f64>,
    joint: Vec<f64>,
}

impl SpeechClock {
    pub fn new(index: &UnitIndex, cleanup: Option<&Map<String, Value>>) -> Self {
        let count = index.units.len();
        let mut inner = vec![0.0; count + 1];
        let mut joint = vec![0.0; count + 1];
        if let Some(key) = cleanup_key(cleanup) {
            let threshold = (key.pause_threshold_ms as f64 / 1000.0).max(0.25);
            if index.coarse {
                if key.cut_long_pauses {
                    for position in 0..count.saturating_sub(1) {
                        let unit = &index.units[position];
                        let next = &index.units[position + 1];
                        joint[unit.id] = pause_excess(next.start - unit.end, threshold);
                    }
                }
            } else {
                Self::add_word_removals(
                    index,
                    &mut inner,
                    &mut joint,
                    key.cut_long_pauses,
                    threshold,
                    key.remove_filler_words,
                    &key.filtered_words,
                );
            }
        }
        for position in 0..count.saturating_sub(1) {
            let unit = &index.units[position];
            let next = &index.units[position + 1];
            let gap = next.start - unit.end;
            if gap > DEAD_AIR_SECONDS {
                joint[unit.id] =
                    joint[unit.id].max(gap - DEAD_AIR_KEEP_AFTER - DEAD_AIR_KEEP_BEFORE);
            }
        }
        for position in 1..=count {
            inner[position] += inner[position - 1];
            joint[position] += joint[position - 1];
        }
        Self {
            starts: index.cut_in.clone(),
            ends: index.cut_out.clone(),
            inner,
            joint,
        }
    }

    fn add_word_removals(
        index: &UnitIndex,
        inner: &mut [f64],
        joint: &mut [f64],
        cut_pauses: bool,
        threshold: f64,
        remove_fillers: bool,
        filtered: &[String],
    ) {
        let words = &index.words;
        let mut owner = vec![0usize; words.len()];
        for unit in &index.units {
            if unit.w0 < 0 || unit.w1 < unit.w0 {
                continue;
            }
            let first = unit.w0 as usize;
            let last = unit.w1 as usize;
            owner[first..=last].fill(unit.id);
        }
        let mut fillers: HashSet<usize> = HashSet::new();
        // `build_cleanup_phrases` adds the language defaults when fillers are
        // requested; otherwise only the caller's own list is used.
        let phrases =
            build_cleanup_phrases(remove_fillers, filtered, index.cleanup_language.as_deref());
        if !phrases.is_empty() {
            let tokens: Vec<String> = words
                .iter()
                .map(|word| normalize_cleanup_token(&word.text))
                .collect();
            let mut position = 0;
            while position < words.len() {
                let mut matched = 0;
                for phrase in &phrases {
                    if position + phrase.len() <= tokens.len()
                        && tokens[position..position + phrase.len()] == phrase[..]
                    {
                        matched = phrase.len();
                        break;
                    }
                }
                if matched > 0 {
                    fillers.extend(position..position + matched);
                    position += matched;
                } else {
                    position += 1;
                }
            }
        }
        for position in &fillers {
            let word = &words[*position];
            inner[owner[*position]] += word.end - word.start;
        }
        if !cut_pauses {
            return;
        }
        // Cleanup measures pauses between the words it keeps, so a removed
        // filler joins the silences on both sides into one pause.
        let spoken: Vec<usize> = (0..words.len())
            .filter(|position| !fillers.contains(position))
            .collect();
        for pair in spoken.windows(2) {
            let current = pair[0];
            let following = pair[1];
            let excess = pause_excess(words[following].start - words[current].end, threshold);
            if excess == 0.0 {
                continue;
            }
            let unit_id = owner[current];
            if owner[following] == unit_id {
                inner[unit_id] += excess;
            } else {
                joint[unit_id] += excess;
            }
        }
    }

    /// Rendered length of the consecutive units `first..last`.
    pub fn run_seconds(&self, first: usize, last: usize) -> f64 {
        if first == 0 || last < first {
            return 0.0;
        }
        let Some(&start) = self.starts.get(first) else {
            return 0.0;
        };
        let Some(&end) = self.ends.get(last) else {
            return 0.0;
        };
        let removed = (self.inner[last] - self.inner[first - 1])
            + (self.joint[last - 1] - self.joint[first - 1]);
        (end - start - removed).max(0.0)
    }
}

fn pause_excess(gap: f64, threshold: f64) -> f64 {
    if gap < threshold {
        return 0.0;
    }
    (gap - PAUSE_RETAINED_SILENCE_SECONDS).max(0.0)
}

/// Consecutive unit runs of `first..last` once the skipped units are removed.
pub fn kept_runs(first: usize, last: usize, skips: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let mut runs = Vec::new();
    let mut cursor = first;
    let mut ordered: Vec<(usize, usize)> = skips
        .iter()
        .map(|(left, right)| (*left.min(right), *left.max(right)))
        .collect();
    ordered.sort_unstable();
    for (skip_first, skip_last) in ordered {
        if skip_last < cursor || skip_first > last {
            continue;
        }
        if skip_first > cursor {
            runs.push((cursor, skip_first - 1));
        }
        cursor = cursor.max(skip_last + 1);
    }
    if cursor <= last {
        runs.push((cursor, last));
    }
    runs
}

fn valid_unit(index: &UnitIndex, uid: i64) -> Option<usize> {
    usize::try_from(uid)
        .ok()
        .filter(|uid| (1..=index.units.len()).contains(uid))
}

/// The unit closest to `uid` (at most `within` away) whose end is a strong cut.
///
/// Ties go to the earlier unit: ending a beat early beats running into the next
/// thought.
pub fn nearest_strong_end(index: &UnitIndex, uid: i64, within: i64, minimum: f64) -> Option<usize> {
    for distance in 0..=within {
        for candidate in [uid - distance, uid + distance] {
            let Some(candidate) = valid_unit(index, candidate) else {
                continue;
            };
            if index
                .boundary_strength(candidate)
                .is_some_and(|strength| strength >= minimum)
            {
                return Some(candidate);
            }
        }
    }
    None
}

/// The unit closest to `uid` (at most `within` away) that opens a sentence.
pub fn nearest_sentence_start(index: &UnitIndex, uid: i64, within: i64) -> Option<usize> {
    for distance in 0..=within {
        for candidate in [uid - distance, uid + distance] {
            let Some(candidate) = valid_unit(index, candidate) else {
                continue;
            };
            if index
                .unit(candidate)
                .is_some_and(|unit| unit.starts_sentence)
            {
                return Some(candidate);
            }
        }
    }
    None
}

/// The nearest strong end before `uid` and the nearest at or after it.
pub fn strong_ends_around(
    index: &UnitIndex,
    uid: i64,
    minimum: f64,
) -> (Option<usize>, Option<usize>) {
    let before = (1..uid)
        .rev()
        .find(|candidate| {
            usize::try_from(*candidate)
                .ok()
                .and_then(|candidate| index.boundary_strength(candidate))
                .is_some_and(|strength| strength >= minimum)
        })
        .and_then(|candidate| usize::try_from(candidate).ok());
    let after = (uid..=index.units.len() as i64).find(|candidate| {
        usize::try_from(*candidate)
            .ok()
            .and_then(|candidate| index.boundary_strength(candidate))
            .is_some_and(|strength| strength >= minimum)
    });
    (
        before,
        after.and_then(|candidate| usize::try_from(candidate).ok()),
    )
}

/// The first and last unit a piece starting at `first` may end on to last
/// `min_seconds..=max_seconds`.
pub fn ends_for_length(
    index: &UnitIndex,
    first: usize,
    min_seconds: f64,
    max_seconds: f64,
    skips: &[(usize, usize)],
    cleanup: Option<&Map<String, Value>>,
) -> Option<(usize, usize)> {
    let mut low = None;
    let mut high = None;
    for end in first..=index.units.len() {
        let seconds = index.speech_seconds(first, end, skips, cleanup);
        if seconds > max_seconds {
            break;
        }
        if seconds >= min_seconds {
            low.get_or_insert(end);
            high = Some(end);
        }
    }
    low.zip(high)
}

/// 0-based position of the last start at or before `seconds` (0 when before all).
pub fn unit_index_at(starts: &[f64], seconds: f64) -> usize {
    starts
        .partition_point(|start| *start <= seconds)
        .saturating_sub(1)
}

/// Cache key and clock in one place, used by [`UnitIndex::clock`].
pub type ClockCache = HashMap<Option<CleanupKey>, Arc<SpeechClock>>;

/// The default filters for a language, exposed for prompt tests.
pub fn default_cleanup_words(language: Option<&str>) -> Vec<String> {
    default_filtered_words(language)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workflows::units::{build_units, format_clock, Granularity, UnitIndex};
    use serde_json::json;

    fn python_round(value: f64) -> i64 {
        value.round_ties_even() as i64
    }

    fn word_json(text: &str, start: f64, end: f64, speaker: Option<&str>) -> Value {
        json!({
            "text": text,
            "start": python_round(start * 1000.0),
            "end": python_round(end * 1000.0),
            "confidence": 0.99,
            "speaker": speaker,
        })
    }

    fn data(items: Value, language: Option<&str>) -> Value {
        json!({
            "version": 2,
            "words": items,
            "utterances": [],
            "language_code": language,
        })
    }

    fn build(items: &[(&str, f64, f64, Option<&str>)], language: Option<&str>) -> UnitIndex {
        let value = Value::Array(
            items
                .iter()
                .map(|(text, start, end, speaker)| word_json(text, *start, *end, *speaker))
                .collect(),
        );
        build_units(Some(&data(value, language)), "", Granularity::Sentence).unwrap()
    }

    fn build_json(items: Value, language: Option<&str>) -> UnitIndex {
        build_units(Some(&data(items, language)), "", Granularity::Sentence).unwrap()
    }

    fn cleanup(overrides: Value) -> Map<String, Value> {
        json!({
            "cut_long_pauses": true,
            "pause_threshold_ms": 1200,
            "remove_filler_words": true,
            "filtered_words": [],
        })
        .as_object()
        .cloned()
        .map(|mut settings| {
            if let Some(overrides) = overrides.as_object() {
                for (key, value) in overrides {
                    settings.insert(key.clone(), value.clone());
                }
            }
            settings
        })
        .unwrap()
    }

    fn strengths(index: &UnitIndex) -> Vec<f64> {
        index
            .units
            .iter()
            .map(|unit| index.boundary_strength(unit.id).unwrap())
            .collect()
    }

    fn expect_close(actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() < 1e-6,
            "expected {expected}, got {actual}"
        );
    }

    #[test]
    fn boundary_strength_table() {
        let items = [
            ("One.", 0.0, 0.5, Some("A")),
            ("Two.", 0.5, 1.0, Some("A")),
            ("Three.", 3.0, 3.5, Some("A")),
            ("Four", 3.9, 4.2, Some("B")),
            ("now", 4.25, 4.5, Some("B")),
            ("Five", 4.6, 4.8, Some("A")),
            ("six", 4.85, 5.0, Some("A")),
            ("Why", 6.0, 6.2, Some("A")),
            ("not?", 6.25, 6.5, Some("A")),
            ("End.", 7.0, 7.5, Some("A")),
        ];
        let index = build(&items, None);
        let kinds: Vec<&str> = index
            .units
            .iter()
            .map(|unit| unit.end_kind.as_str())
            .collect();
        assert_eq!(
            kinds,
            vec!["sentence", "sentence", "sentence", "speaker", "pause", "sentence", "eof"]
        );
        let values = strengths(&index);
        for (actual, expected) in values.iter().zip([0.75, 1.0, 0.9, 0.6, 0.55, 0.8625, 1.0]) {
            expect_close(*actual, expected);
        }
    }

    #[test]
    fn clause_and_forced_strengths() {
        let mut tokens: Vec<String> = (0..15).map(|n| format!("w{n}")).collect();
        tokens.push(",".to_string());
        tokens.extend((0..30).map(|n| format!("v{n}")));
        if let Some(last) = tokens.last_mut() {
            last.push('.');
        }
        let tokens = tokens.join(" ").replace(" ,", ",");
        let mut items = Vec::new();
        let mut cursor = 0.0;
        for token in tokens.split_whitespace() {
            items.push((token.to_string(), cursor, cursor + 0.15, None::<String>));
            cursor += 0.17;
        }
        let value = Value::Array(
            items
                .iter()
                .map(|(text, start, end, speaker)| {
                    word_json(text, *start, *end, speaker.as_deref())
                })
                .collect(),
        );
        let index = build_json(value, None);
        assert_eq!(index.units[0].end_kind, EndKind::Clause);
        expect_close(index.boundary_strength(1).unwrap(), 0.35);

        let forced = (0..50)
            .map(|n| {
                json!({
                    "text": format!("w{n}"),
                    "start": python_round(n as f64 * 0.17 * 1000.0),
                    "end": python_round((n as f64 * 0.17 + 0.15) * 1000.0),
                    "speaker": null,
                })
            })
            .collect::<Vec<_>>();
        let index = build_json(Value::Array(forced), None);
        assert_eq!(index.units[0].end_kind, EndKind::Forced);
        expect_close(index.boundary_strength(1).unwrap(), 0.1);
    }

    #[test]
    fn speech_seconds_without_cleanup_is_the_rendered_range_length() {
        let items = [
            ("Hello", 1.0, 1.4, None),
            ("there.", 1.45, 1.9, None),
            ("Next", 5.0, 5.3, None),
            ("one.", 5.35, 5.8, None),
            ("Last.", 6.0, 6.5, None),
        ];
        let index = build(&items, None);
        expect_close(
            index.speech_seconds(1, 1, &[], None),
            index.cut_out[1] - index.cut_in[1],
        );
        expect_close(index.speech_seconds(1, 1, &[], None), 1.35);
        expect_close(
            index.speech_seconds(1, 3, &[], None),
            index.cut_out[3] - index.cut_in[1],
        );
        expect_close(
            index.speech_seconds(1, 3, &[(2, 2)], None),
            (index.cut_out[1] - index.cut_in[1]) + (index.cut_out[3] - index.cut_in[3]),
        );
        assert_eq!(kept_runs(1, 5, &[(2, 3)]), vec![(1, 1), (4, 5)]);
        assert_eq!(kept_runs(1, 5, &[(1, 2), (5, 7)]), vec![(3, 4)]);
    }

    #[test]
    fn speech_seconds_with_cleanup_compresses_long_pauses() {
        let items = [
            ("We", 0.0, 0.3, None),
            ("waited.", 0.35, 0.9, None),
            ("Then", 3.9, 4.2, None),
            ("it", 4.25, 4.4, None),
            ("came.", 4.45, 4.9, None),
            ("Fast.", 5.0, 5.5, None),
            ("Done.", 8.5, 9.0, None),
        ];
        let index = build(&items, None);
        let plain = index.speech_seconds(1, index.len(), &[], None);
        let settings = cleanup(json!({}));
        let cleaned = index.speech_seconds(1, index.len(), &[], Some(&settings));
        expect_close(cleaned, plain - 5.2);
        assert!(cleaned < plain - 4.5);
        let fillers_only = cleanup(json!({"cut_long_pauses": false}));
        expect_close(
            index.speech_seconds(1, index.len(), &[], Some(&fillers_only)),
            plain,
        );
    }

    #[test]
    fn speech_seconds_removes_filler_words() {
        let items = [
            ("So", 0.0, 0.3, None),
            ("um", 0.4, 0.9, None),
            ("we", 1.0, 1.2, None),
            ("won.", 1.25, 1.6, None),
        ];
        let index = build(&items, Some("en"));
        let plain = index.speech_seconds(1, 1, &[], None);
        let settings = cleanup(json!({}));
        let cleaned = index.speech_seconds(1, 1, &[], Some(&settings));
        expect_close(cleaned, plain - 0.5);

        let german = build(&items, Some("de"));
        expect_close(german.speech_seconds(1, 1, &[], Some(&settings)), plain);
    }

    #[test]
    fn cut_point_helpers() {
        let mut items = Vec::new();
        let mut cursor = 0.0;
        for (number, text) in [
            "Alpha one.",
            "beta two",
            "Gamma three.",
            "delta four.",
            "epsilon five",
        ]
        .iter()
        .enumerate()
        {
            for token in text.split_whitespace() {
                items.push((token.to_string(), cursor, cursor + 0.4, None::<String>));
                cursor += 0.45;
            }
            cursor += if number == 1 { 1.0 } else { 0.3 };
        }
        let value = Value::Array(
            items
                .iter()
                .map(|(text, start, end, speaker)| {
                    word_json(text, *start, *end, speaker.as_deref())
                })
                .collect(),
        );
        let index = build_json(value, None);
        let kinds: Vec<&str> = index
            .units
            .iter()
            .map(|unit| unit.end_kind.as_str())
            .collect();
        assert_eq!(
            kinds,
            vec!["sentence", "pause", "sentence", "sentence", "eof"]
        );
        assert!(index.boundary_strength(2).unwrap() < STRONG_BOUNDARY);
        assert_eq!(nearest_strong_end(&index, 2, 2, STRONG_BOUNDARY), Some(1));
        assert_eq!(nearest_strong_end(&index, 2, 0, STRONG_BOUNDARY), None);
        assert_eq!(
            strong_ends_around(&index, 2, STRONG_BOUNDARY),
            (Some(1), Some(3))
        );
        assert_eq!(nearest_sentence_start(&index, 3, 2), Some(3));
        assert!(index.unit(3).unwrap().starts_sentence);
        let (low, high) = ends_for_length(&index, 1, 2.0, 4.0, &[], None).expect("a window");
        assert!(2.0 <= index.speech_seconds(1, low, &[], None));
        assert!(index.speech_seconds(1, high, &[], None) <= 4.0);
    }

    #[test]
    fn clock_formatting_is_shared() {
        assert_eq!(format_clock(5.0), "0:05");
        assert_eq!(format_clock(752.9), "12:32");
        assert_eq!(format_clock(3725.0), "1:02:05");
    }
}
