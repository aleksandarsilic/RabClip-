//! Helpers for clip cleanup settings and normalization.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Pauses shorter than this stay in the cut. 1.2s still removes real dead air.
pub const DEFAULT_PAUSE_THRESHOLD_MS: i64 = 1200;
/// New tasks clean up pacing unless the request explicitly opts out.
pub const NEW_TASK_CUT_LONG_PAUSES: bool = true;
pub const NEW_TASK_REMOVE_FILLER_WORDS: bool = true;

/// Pure disfluencies only. Phrases like "kind of" often carry meaning, so they
/// are left to the user's own `filtered_words` list. "um" and "er" are ordinary
/// words in some languages, so English fillers only apply to English.
pub const DEFAULT_FILTERED_WORDS: [&str; 8] = ["um", "umm", "uh", "uhh", "uhm", "erm", "hmm", "mm"];
/// Hesitation sounds that aren't ordinary words in any supported language.
pub const LANGUAGE_NEUTRAL_FILTERED_WORDS: [&str; 5] = ["uh", "uhh", "uhm", "hmm", "mm"];
const GERMAN_FILTERED_WORDS: [&str; 8] = ["uh", "uhh", "uhm", "hmm", "mm", "äh", "ähm", "öhm"];
const FRENCH_FILTERED_WORDS: [&str; 7] = ["uh", "uhh", "uhm", "hmm", "mm", "euh", "heu"];

/// Normalized cleanup settings for one clip.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipCleanupSettings {
    pub cut_long_pauses: bool,
    pub pause_threshold_ms: i64,
    pub remove_filler_words: bool,
    pub filtered_words: Vec<String>,
}

impl Default for ClipCleanupSettings {
    fn default() -> Self {
        Self {
            cut_long_pauses: false,
            pause_threshold_ms: DEFAULT_PAUSE_THRESHOLD_MS,
            remove_filler_words: false,
            filtered_words: Vec::new(),
        }
    }
}

/// Built-in filler words for a transcript language (e.g. `"en_us"`, `"de"`).
///
/// Unknown languages, including transcripts cached before the language was
/// recorded, get only the language-neutral hesitation sounds.
pub fn default_filtered_words(language_code: Option<&str>) -> Vec<String> {
    let words: &[&str] = match language_code {
        Some(language) => {
            let language = language.trim().to_lowercase().replace('-', "_");
            let base = language.split('_').next().unwrap_or("");
            match base {
                "en" => &DEFAULT_FILTERED_WORDS,
                "de" => &GERMAN_FILTERED_WORDS,
                "fr" => &FRENCH_FILTERED_WORDS,
                _ => &LANGUAGE_NEUTRAL_FILTERED_WORDS,
            }
        }
        None => &LANGUAGE_NEUTRAL_FILTERED_WORDS,
    };
    words.iter().map(|word| (*word).to_string()).collect()
}

/// Python truthiness for a JSON value.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

/// `int(value)`, or `default` when the value does not parse.
fn parse_int(value: &Value, default: i64) -> i64 {
    match value {
        Value::Bool(flag) => i64::from(*flag),
        Value::Number(number) => {
            if let Some(value) = number.as_i64() {
                value
            } else if let Some(value) = number.as_u64() {
                i64::try_from(value).unwrap_or(default)
            } else if let Some(value) = number.as_f64() {
                value.trunc() as i64
            } else {
                default
            }
        }
        Value::String(text) => text.trim().parse::<i64>().unwrap_or(default),
        _ => default,
    }
}

/// Clamp a pause threshold to a sensible range.
pub fn normalize_pause_threshold_ms(value: &Value, default: i64) -> i64 {
    parse_int(value, default).clamp(250, 3000)
}

/// Normalize filler words from a comma string or a JSON array.
pub fn normalize_filtered_words(value: &Value) -> Vec<String> {
    let items: Vec<&Value> = match value {
        Value::String(text) => return normalize_filtered_list(text.split(',').map(Value::from)),
        Value::Array(items) => items.iter().collect(),
        _ => Vec::new(),
    };
    normalize_filtered_list(items.into_iter().cloned())
}

fn normalize_filtered_list(items: impl Iterator<Item = Value>) -> Vec<String> {
    let mut normalized: Vec<String> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for item in items {
        let Value::String(text) = item else {
            continue;
        };
        let cleaned = text
            .trim()
            .to_lowercase()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if cleaned.is_empty() || !seen.insert(cleaned.clone()) {
            continue;
        }
        normalized.push(cleaned);
    }
    normalized
}

/// Normalize cleanup settings. Missing counts are treated as off; see
/// [`ClipCleanupSettings::default`].
pub fn normalize_clip_cleanup_settings(
    cut_long_pauses: &Value,
    pause_threshold_ms: &Value,
    remove_filler_words: &Value,
    filtered_words: &Value,
) -> ClipCleanupSettings {
    ClipCleanupSettings {
        cut_long_pauses: truthy(cut_long_pauses),
        pause_threshold_ms: normalize_pause_threshold_ms(
            pause_threshold_ms,
            DEFAULT_PAUSE_THRESHOLD_MS,
        ),
        remove_filler_words: truthy(remove_filler_words),
        filtered_words: normalize_filtered_words(filtered_words),
    }
}

/// Cleanup settings for a new task request.
///
/// Omitted toggles (API key / MCP clients) get the new-task defaults; an
/// explicit `false` still turns the cleanup off.
pub fn new_task_cleanup_settings(data: &Map<String, Value>) -> ClipCleanupSettings {
    let default_cut = Value::Bool(NEW_TASK_CUT_LONG_PAUSES);
    let default_remove = Value::Bool(NEW_TASK_REMOVE_FILLER_WORDS);
    let null = Value::Null;
    normalize_clip_cleanup_settings(
        data.get("cut_long_pauses").unwrap_or(&default_cut),
        data.get("pause_threshold_ms").unwrap_or(&null),
        data.get("remove_filler_words").unwrap_or(&default_remove),
        data.get("filtered_words").unwrap_or(&null),
    )
}

fn field(payload: &Map<String, Value>, stored: &Map<String, Value>, key: &str) -> Value {
    payload
        .get(key)
        .cloned()
        .or_else(|| stored.get(key).cloned())
        .unwrap_or(Value::Null)
}

/// Cleanup settings for a task update; omitted fields keep stored values.
pub fn updated_cleanup_settings(
    payload: &Map<String, Value>,
    stored: Option<&Map<String, Value>>,
) -> ClipCleanupSettings {
    let empty = Map::new();
    let stored = stored.unwrap_or(&empty);
    normalize_clip_cleanup_settings(
        &field(payload, stored, "cut_long_pauses"),
        &field(payload, stored, "pause_threshold_ms"),
        &field(payload, stored, "remove_filler_words"),
        &field(payload, stored, "filtered_words"),
    )
}

/// Whether any cleanup step is enabled for a clip.
pub fn clip_cleanup_enabled(settings: Option<&ClipCleanupSettings>) -> bool {
    settings.is_some_and(|settings| {
        settings.cut_long_pauses
            || settings.remove_filler_words
            || !settings.filtered_words.is_empty()
    })
}

/// Whether a raw settings object enables any cleanup step.
pub fn clip_cleanup_enabled_value(settings: Option<&Map<String, Value>>) -> bool {
    settings.is_some_and(|settings| {
        ["cut_long_pauses", "remove_filler_words", "filtered_words"]
            .iter()
            .filter_map(|key| settings.get(*key))
            .any(truthy)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn object(value: Value) -> Map<String, Value> {
        value.as_object().cloned().expect("a JSON object")
    }

    #[test]
    fn new_task_defaults_cleanup_on_when_fields_are_omitted() {
        let settings =
            new_task_cleanup_settings(&object(json!({"source": {"url": "https://example.com"}})));

        assert_eq!(
            settings,
            ClipCleanupSettings {
                cut_long_pauses: true,
                pause_threshold_ms: DEFAULT_PAUSE_THRESHOLD_MS,
                remove_filler_words: true,
                filtered_words: Vec::new(),
            }
        );
        assert_eq!(DEFAULT_PAUSE_THRESHOLD_MS, 1200);
    }

    #[test]
    fn new_task_explicit_false_turns_cleanup_off() {
        let settings = new_task_cleanup_settings(&object(
            json!({"cut_long_pauses": false, "remove_filler_words": false}),
        ));

        assert!(!settings.cut_long_pauses);
        assert!(!settings.remove_filler_words);
    }

    #[test]
    fn stored_settings_without_values_stay_off() {
        let settings = ClipCleanupSettings::default();

        assert!(!settings.cut_long_pauses);
        assert!(!settings.remove_filler_words);
    }

    #[test]
    fn task_update_keeps_stored_cleanup_for_omitted_fields() {
        let stored = object(json!({
            "cut_long_pauses": true,
            "pause_threshold_ms": 800,
            "remove_filler_words": true,
            "filtered_words": ["basically"],
        }));
        let expected = ClipCleanupSettings {
            cut_long_pauses: true,
            pause_threshold_ms: 800,
            remove_filler_words: true,
            filtered_words: vec!["basically".to_string()],
        };

        assert_eq!(
            updated_cleanup_settings(&object(json!({"font_size": 30})), Some(&stored)),
            expected
        );
        assert!(
            !updated_cleanup_settings(&object(json!({"cut_long_pauses": false})), Some(&stored))
                .cut_long_pauses
        );
        assert!(!updated_cleanup_settings(&object(json!({})), None).cut_long_pauses);
    }

    #[test]
    fn default_fillers_are_pure_disfluencies() {
        for phrase in ["you know", "i mean", "sort of", "kind of", "like"] {
            assert!(!DEFAULT_FILTERED_WORDS.contains(&phrase));
        }
        assert!(DEFAULT_FILTERED_WORDS.contains(&"um"));
        assert!(DEFAULT_FILTERED_WORDS.contains(&"uh"));
    }

    #[test]
    fn default_fillers_depend_on_transcript_language() {
        assert!(default_filtered_words(Some("en_us")).contains(&"um".to_string()));
        assert!(default_filtered_words(Some("en")).contains(&"um".to_string()));
        for language in [Some("de"), Some("fr"), Some("es"), None, Some("")] {
            let words = default_filtered_words(language);
            assert!(!words.contains(&"um".to_string()));
            assert!(!words.contains(&"er".to_string()));
            assert!(words.contains(&"uh".to_string()));
        }
        assert!(default_filtered_words(Some("de")).contains(&"ähm".to_string()));
        assert!(default_filtered_words(Some("fr")).contains(&"euh".to_string()));
    }

    #[test]
    fn pause_thresholds_are_clamped_and_parsed() {
        assert_eq!(
            normalize_pause_threshold_ms(&json!(100), DEFAULT_PAUSE_THRESHOLD_MS),
            250
        );
        assert_eq!(
            normalize_pause_threshold_ms(&json!(9999), DEFAULT_PAUSE_THRESHOLD_MS),
            3000
        );
        assert_eq!(
            normalize_pause_threshold_ms(&json!("800"), DEFAULT_PAUSE_THRESHOLD_MS),
            800
        );
        assert_eq!(
            normalize_pause_threshold_ms(&json!("nope"), DEFAULT_PAUSE_THRESHOLD_MS),
            1200
        );
        assert_eq!(
            normalize_pause_threshold_ms(&json!(null), DEFAULT_PAUSE_THRESHOLD_MS),
            1200
        );
        assert_eq!(
            normalize_pause_threshold_ms(&json!(3.9), DEFAULT_PAUSE_THRESHOLD_MS),
            250
        );
    }

    #[test]
    fn filler_words_accept_a_string_and_deduplicate() {
        assert_eq!(
            normalize_filtered_words(&json!("  Basically , basically, You  Know ,, ")),
            vec!["basically".to_string(), "you know".to_string()]
        );
        assert_eq!(
            normalize_filtered_words(&json!(["like", 3, null])),
            vec!["like".to_string()]
        );
        assert!(normalize_filtered_words(&json!(null)).is_empty());
    }

    #[test]
    fn cleanup_enabled_when_any_step_is_on() {
        assert!(!clip_cleanup_enabled(None));
        assert!(!clip_cleanup_enabled(Some(&ClipCleanupSettings::default())));
        assert!(clip_cleanup_enabled(Some(&ClipCleanupSettings {
            filtered_words: vec!["honestly".to_string()],
            ..ClipCleanupSettings::default()
        })));
        assert!(clip_cleanup_enabled_value(Some(&object(json!({
            "cut_long_pauses": true
        })))));
        assert!(!clip_cleanup_enabled_value(Some(&object(
            json!({"pause_threshold_ms": 800})
        ))));
    }
}
