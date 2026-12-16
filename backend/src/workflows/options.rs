//! Validate workflow requests at the API, and describe what is available.
//!
//! Everything here runs before a task is created or charged, so a rejected
//! request never costs minutes. Text is normalized once, on the way in: the
//! stored options, the fingerprint and the model prompt all read the same
//! string.
//!
//! The account gates (`workflows_enabled_for`, `workflow_allowed_for`,
//! `allowed_workflows`) need the database and feature-flag layer; they land
//! with that layer. The pure checks and the published schema are here.

use std::collections::BTreeSet;

use serde_json::{json, Map, Value};
use unicode_general_category::{get_general_category, GeneralCategory};
use unicode_normalization::UnicodeNormalization;

use crate::workflows::contracts::{Workflow, WorkflowOptions, WorkflowSpec};
use crate::workflows::durations::{
    max_series_parts, part_budget, recap_lengths, series_lengths, trailer_lengths,
    MIN_SOURCE_SECONDS, SERIES_MAX_PARTS, SERIES_MIN_PARTS, SERIES_SOURCE_HEADROOM,
};
use crate::workflows::errors::{WorkflowError, WorkflowErrorCode, WorkflowRequestError};
use crate::workflows::settings::{parse_settings, settings_schema};

pub const TOPIC_MIN_CHARS: usize = 2;
pub const TOPIC_MAX_CHARS: usize = 120;
pub const INSTRUCTIONS_MAX_CHARS: usize = 500;

const NOT_AVAILABLE_MESSAGE: &str = "This option isn't available on your account yet.";

/// Bidi embeddings, overrides and isolates can make stored text display
/// differently from what the model reads. Invisible characters hide inside
/// words the topic search must match. ZWJ (emoji) and ZWNJ (Persian, Indic)
/// carry meaning and stay.
fn is_invisible(ch: char) -> bool {
    matches!(
        ch,
        '\u{00ad}'
            | '\u{180e}'
            | '\u{200b}'
            | '\u{2060}'
            | '\u{feff}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}'
    )
}

/// `NFC`; strip; remove control characters (keep `\n` if requested); collapse
/// runs of spaces/tabs to one space; collapse 3+ newlines to 2.
pub fn normalize_text(value: Option<&Value>, keep_newlines: bool) -> String {
    let Some(text) = value.and_then(Value::as_str) else {
        return String::new();
    };
    let nfc: String = text.nfc().collect();

    // \r\n and the Unicode line/paragraph separators all become \n.
    let mut lines = String::with_capacity(nfc.len());
    let mut chars = nfc.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                lines.push('\n');
            }
            '\u{2028}' | '\u{2029}' | '\u{0085}' | '\u{000b}' | '\u{000c}' => lines.push('\n'),
            '\t' => lines.push(' '),
            _ => lines.push(ch),
        }
    }
    if !keep_newlines {
        lines = lines.replace('\n', " ");
    }

    // Lone surrogates cannot appear in a Rust String; JSON's \uXXXX pairs are
    // decoded by serde_json. Dropping Cc here also removes NUL and DEL.
    lines.retain(|ch| {
        ch == '\n' || (!is_invisible(ch) && get_general_category(ch) != GeneralCategory::Control)
    });

    let mut collapsed = String::with_capacity(lines.len());
    let mut in_space = false;
    for ch in lines.chars() {
        if ch != '\n' && ch.is_whitespace() {
            if !in_space {
                collapsed.push(' ');
                in_space = true;
            }
        } else {
            collapsed.push(ch);
            in_space = false;
        }
    }

    if keep_newlines {
        collapsed = tighten_newlines(&collapsed);
    }
    collapsed.trim().to_string()
}

/// ` ?\n ?` -> `\n`, then `\n{3,}` -> `\n\n`.
fn tighten_newlines(value: &str) -> String {
    let chars: Vec<char> = value.chars().collect();
    let mut out = String::with_capacity(value.len());
    let mut index = 0;
    while index < chars.len() {
        if chars[index] == '\n' {
            if out.ends_with(' ') {
                out.pop();
            }
            index += 1;
            if index < chars.len() && chars[index] == ' ' {
                index += 1;
            }
            out.push('\n');
        } else {
            out.push(chars[index]);
            index += 1;
        }
    }

    let mut final_out = String::with_capacity(out.len());
    let mut run = 0;
    for ch in out.chars() {
        if ch == '\n' {
            run += 1;
            if run <= 2 {
                final_out.push('\n');
            }
        } else {
            run = 0;
            final_out.push(ch);
        }
    }
    final_out
}

/// A topic names something: a letter or digit, and two characters unless the
/// one character is a Han, kana or Hangul word.
pub fn topic_is_searchable(topic: &str) -> bool {
    if !topic.chars().any(char::is_alphanumeric) {
        return false;
    }
    topic.chars().count() >= TOPIC_MIN_CHARS
        || topic.chars().count() == 1 && topic.chars().next().is_some_and(is_one_character_word)
}

fn is_one_character_word(ch: char) -> bool {
    matches!(ch,
        '\u{3040}'..='\u{30ff}'
        | '\u{3400}'..='\u{4dbf}'
        | '\u{4e00}'..='\u{9fff}'
        | '\u{f900}'..='\u{faff}'
        | '\u{ac00}'..='\u{d7af}'
        | '\u{20000}'..='\u{3134f}'
    )
}

fn invalid_part_count() -> WorkflowRequestError {
    WorkflowRequestError::new("INVALID_PART_COUNT", "Choose Auto or 2 to 10 parts.")
}

/// `null`, `"auto"` and a missing value are auto. An int 2-10, also as a
/// numeric string. Everything else is a 422.
// The client-facing error carries a details map, so it is larger than clippy's
// threshold. That shape is the API contract.
#[allow(clippy::result_large_err)]
pub fn parse_part_count(value: Option<&Value>) -> Result<Option<usize>, WorkflowRequestError> {
    let Some(value) = value else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    let parsed = match value {
        Value::String(text) => {
            let trimmed = text.trim();
            if trimmed.to_lowercase() == "auto" {
                return Ok(None);
            }
            if trimmed.is_empty()
                || trimmed.len() > 2
                || !trimmed.chars().all(|ch| ch.is_ascii_digit())
            {
                return Err(invalid_part_count());
            }
            trimmed.parse::<usize>().ok()
        }
        Value::Number(number) if number.is_i64() || number.is_u64() => number
            .as_u64()
            .and_then(|value| usize::try_from(value).ok()),
        Value::Number(number) => number.as_f64().and_then(|number| {
            (number.is_finite()
                && number.fract() == 0.0
                && number >= 0.0
                && number <= SERIES_MAX_PARTS as f64)
                .then_some(number as usize)
        }),
        _ => None,
    };
    match parsed {
        Some(count) if (SERIES_MIN_PARTS..=SERIES_MAX_PARTS).contains(&count) => Ok(Some(count)),
        _ => Err(invalid_part_count()),
    }
}

fn details(entries: &[(&str, Value)]) -> Map<String, Value> {
    entries
        .iter()
        .map(|(key, value)| ((*key).to_string(), value.clone()))
        .collect()
}

/// Read `workflow`, `workflow_options` and `instructions` from a create body.
/// Options that do not apply to the chosen workflow are dropped, not validated.
// See the note on `parse_part_count` about the size of the API error.
#[allow(clippy::result_large_err)]
pub fn parse_workflow_request(
    data: &Value,
    clip_length: &str,
) -> Result<WorkflowSpec, WorkflowRequestError> {
    let empty = Map::new();
    let data = data.as_object().unwrap_or(&empty);

    let workflow = match data.get("workflow") {
        None | Some(Value::Null) => Workflow::Highlights,
        Some(Value::String(name)) => Workflow::from_id(name).ok_or_else(|| {
            WorkflowRequestError::new(
                "INVALID_WORKFLOW",
                "Unknown workflow. Use highlights, series, topic, recap or trailer.",
            )
        })?,
        Some(_) => {
            return Err(WorkflowRequestError::new(
                "INVALID_WORKFLOW",
                "Unknown workflow. Use highlights, series, topic, recap or trailer.",
            ));
        }
    };

    let empty_options = Map::new();
    let options_value = match data.get("workflow_options") {
        None | Some(Value::Null) => &empty_options,
        Some(Value::Object(options)) => options,
        Some(_) => {
            return Err(WorkflowRequestError::new(
                "INVALID_WORKFLOW_OPTIONS",
                "workflow_options must be an object.",
            ));
        }
    };

    let topic = if workflow == Workflow::Topic {
        let topic = normalize_text(options_value.get("topic"), false);
        if !topic_is_searchable(&topic) {
            return Err(WorkflowRequestError::new(
                "TOPIC_REQUIRED",
                "Enter a topic to look for.",
            ));
        }
        if topic.chars().count() > TOPIC_MAX_CHARS {
            return Err(WorkflowRequestError::new(
                "TOPIC_TOO_LONG",
                "Keep the topic under 120 characters.",
            ));
        }
        topic
    } else {
        String::new()
    };

    let part_count = if workflow == Workflow::Series {
        parse_part_count(options_value.get("part_count"))?
    } else {
        None
    };

    // Top level wins; workflow_options.instructions is for MCP and older clients.
    let mut instructions = normalize_text(data.get("instructions"), true);
    if instructions.is_empty() {
        instructions = normalize_text(options_value.get("instructions"), true);
    }
    if instructions.chars().count() > INSTRUCTIONS_MAX_CHARS {
        return Err(WorkflowRequestError::new(
            "INSTRUCTIONS_TOO_LONG",
            "Keep instructions under 500 characters.",
        ));
    }

    Ok(WorkflowSpec {
        workflow,
        options: WorkflowOptions {
            topic,
            part_count,
            instructions,
            advanced: parse_settings(workflow.as_str(), options_value.get("advanced"))?,
        },
        clip_length: clip_length.to_string(),
    })
}

fn source_minimum(workflow: Workflow) -> u32 {
    MIN_SOURCE_SECONDS
        .iter()
        .find(|(name, _)| *name == workflow.as_str())
        .map(|(_, minimum)| *minimum)
        .unwrap_or(0)
}

fn source_minimum_message(workflow: Workflow) -> &'static str {
    match workflow {
        Workflow::Series => {
            "This video is too short to split into a series. Try Highlights instead."
        }
        Workflow::Recap => "This video is already short. Recaps work on videos over 3 minutes.",
        Workflow::Trailer => "Trailers work on videos over 3 minutes.",
        Workflow::Topic => "This video is too short to search by topic. Try Highlights instead.",
        Workflow::Highlights => "",
    }
}

fn below_minimum(spec: &WorkflowSpec, source_seconds: f64) -> bool {
    source_seconds < source_minimum(spec.workflow) as f64
}

/// Reject a source too short for the workflow (422). No-op without a duration.
// See the note on `parse_part_count` about the size of the API error.
#[allow(clippy::result_large_err)]
pub fn check_source_duration(
    spec: &WorkflowSpec,
    duration_seconds: Option<f64>,
) -> Result<(), WorkflowRequestError> {
    let Some(duration) = duration_seconds else {
        return Ok(());
    };
    if spec.workflow == Workflow::Highlights {
        return Ok(());
    }
    if below_minimum(spec, duration) {
        return Err(WorkflowRequestError::new(
            format!(
                "SOURCE_TOO_SHORT_FOR_{}",
                spec.workflow.as_str().to_uppercase()
            ),
            source_minimum_message(spec.workflow),
        )
        .with_details(details(&[(
            "min_source_seconds",
            json!(source_minimum(spec.workflow)),
        )])));
    }
    let Some(requested) = spec.options.part_count else {
        return Ok(());
    };
    if spec.workflow != Workflow::Series {
        return Ok(());
    }
    // The clip length was validated when the task was created; an unknown
    // stored preset simply skips the extra part-count check.
    let Ok(most) = max_series_parts(duration, &spec.clip_length) else {
        return Ok(());
    };
    if requested <= most {
        return Ok(());
    }
    if most < SERIES_MIN_PARTS {
        // Report what two parts of this length actually need, so the hint
        // matches the video rather than quoting the generic series minimum.
        let Ok(budget) = part_budget(&spec.clip_length) else {
            return Ok(());
        };
        let two_parts = (SERIES_MIN_PARTS as f64 * budget.min * SERIES_SOURCE_HEADROOM).ceil();
        let minimum = (source_minimum(Workflow::Series) as f64).max(two_parts);
        return Err(WorkflowRequestError::new(
            "SOURCE_TOO_SHORT_FOR_SERIES",
            source_minimum_message(Workflow::Series),
        )
        .with_details(details(&[("min_source_seconds", json!(minimum as u32))])));
    }
    Err(WorkflowRequestError::new(
        "TOO_MANY_PARTS",
        format!("This video fits at most {most} parts. Choose fewer parts or Auto."),
    )
    .with_details(details(&[("max_parts", json!(most))])))
}

/// The worker's source-length check when the API had no duration.
///
/// Only the per-workflow minimum applies here. An explicit part count that no
/// longer fits is reduced by the partitioner (note PART_COUNT_REDUCED) instead
/// of failing a task that is already running.
pub fn workflow_runtime_minimum_error(
    spec: &WorkflowSpec,
    source_seconds: f64,
) -> Option<WorkflowError> {
    if spec.workflow == Workflow::Highlights || !below_minimum(spec, source_seconds) {
        return None;
    }
    Some(
        WorkflowError::new(
            WorkflowErrorCode::SourceTooShort,
            source_minimum_message(spec.workflow),
        )
        .with_details(details(&[(
            "min_source_seconds",
            json!(source_minimum(spec.workflow)),
        )])),
    )
}

pub fn workflow_not_available() -> WorkflowRequestError {
    WorkflowRequestError::new("WORKFLOW_NOT_AVAILABLE", NOT_AVAILABLE_MESSAGE).with_status(403)
}

/// `GET /tasks/workflows`. Nothing allowed: highlights without instructions
/// only. Plain highlights are always available; `customizable` says whether a
/// workflow also takes instructions and advanced settings.
pub fn workflows_info(allowed: &BTreeSet<Workflow>) -> Value {
    let entry = |workflow: Workflow| -> Map<String, Value> {
        let enabled = allowed.contains(&workflow);
        let mut entry = Map::new();
        entry.insert("id".to_string(), json!(workflow.as_str()));
        entry.insert(
            "available".to_string(),
            json!(enabled || workflow == Workflow::Highlights),
        );
        entry.insert("customizable".to_string(), json!(enabled));
        entry.insert(
            "min_source_seconds".to_string(),
            json!(source_minimum(workflow)),
        );
        entry.insert(
            "settings".to_string(),
            if enabled {
                json!(settings_schema(workflow.as_str()))
            } else {
                json!([])
            },
        );
        match workflow {
            Workflow::Series => {
                entry.insert(
                    "part_count".to_string(),
                    json!({"min": SERIES_MIN_PARTS, "max": SERIES_MAX_PARTS}),
                );
                entry.insert(
                    "lengths".to_string(),
                    Value::Object(
                        series_lengths()
                            .into_iter()
                            .map(|(name, bounds)| (name.to_string(), json!(bounds)))
                            .collect(),
                    ),
                );
            }
            Workflow::Recap => {
                entry.insert(
                    "lengths".to_string(),
                    Value::Object(
                        recap_lengths()
                            .into_iter()
                            .map(|(name, target)| (name.to_string(), json!(target)))
                            .collect(),
                    ),
                );
            }
            Workflow::Trailer => {
                entry.insert(
                    "lengths".to_string(),
                    Value::Object(
                        trailer_lengths()
                            .into_iter()
                            .map(|(name, target)| (name.to_string(), json!(target)))
                            .collect(),
                    ),
                );
            }
            Workflow::Highlights | Workflow::Topic => {}
        }
        entry
    };

    let mut info = Map::new();
    info.insert("enabled".to_string(), json!(!allowed.is_empty()));
    info.insert(
        "workflows".to_string(),
        Value::Array(
            Workflow::ALL
                .into_iter()
                .map(|workflow| Value::Object(entry(workflow)))
                .collect(),
        ),
    );
    info.insert("topic_max_chars".to_string(), json!(TOPIC_MAX_CHARS));
    info.insert(
        "instructions_max_chars".to_string(),
        json!(INSTRUCTIONS_MAX_CHARS),
    );
    Value::Object(info)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(body: &Value, clip_length: &str) -> WorkflowSpec {
        parse_workflow_request(body, clip_length).unwrap()
    }

    fn rejected(body: &Value) -> WorkflowRequestError {
        parse_workflow_request(body, "auto").unwrap_err()
    }

    fn spec(workflow: Workflow, clip_length: &str, part_count: Option<usize>) -> WorkflowSpec {
        WorkflowSpec {
            workflow,
            options: WorkflowOptions {
                part_count,
                ..WorkflowOptions::default()
            },
            clip_length: clip_length.to_string(),
        }
    }

    fn all_allowed() -> BTreeSet<Workflow> {
        Workflow::ALL.into_iter().collect()
    }

    #[test]
    fn missing_workflow_is_plain_highlights() {
        let spec = parse(&json!({"source": {"url": "https://example.com/x"}}), "auto");
        assert_eq!(spec.workflow, Workflow::Highlights);
        assert_eq!(spec.clip_length, "auto");
        assert!(spec.legacy());
        assert!(spec.options.to_json().is_empty());

        assert!(parse(&json!({"workflow": null}), "auto").legacy());
    }

    #[test]
    fn unknown_workflows_and_options_are_rejected() {
        for value in [
            json!("Series"),
            json!("series "),
            json!("bogus"),
            json!(1),
            json!(true),
            json!([]),
            json!({"id": "series"}),
            json!(""),
        ] {
            let error = rejected(&json!({"workflow": value}));
            assert_eq!(error.code, "INVALID_WORKFLOW");
            assert_eq!(error.status, 422);
            assert_eq!(
                error.message,
                "Unknown workflow. Use highlights, series, topic, recap or trailer."
            );
        }
        for value in [json!("topic"), json!(3), json!(["a"])] {
            let error = rejected(&json!({"workflow": "series", "workflow_options": value}));
            assert_eq!(error.code, "INVALID_WORKFLOW_OPTIONS");
        }
    }

    #[test]
    fn every_workflow_parses_and_only_the_right_ones_use_performance_context() {
        for workflow in Workflow::ALL {
            let mut body = Map::new();
            body.insert("workflow".to_string(), json!(workflow.as_str()));
            if workflow == Workflow::Topic {
                body.insert("workflow_options".to_string(), json!({"topic": "pricing"}));
            }
            let spec = parse(&Value::Object(body), "medium");
            assert_eq!(spec.workflow, workflow);
            assert_eq!(spec.clip_length, "medium");
            assert_eq!(
                spec.uses_performance_context(),
                matches!(workflow, Workflow::Highlights | Workflow::Topic)
            );
        }
    }

    #[test]
    fn a_topic_workflow_needs_a_searchable_topic() {
        for options in [
            json!({}),
            json!({"topic": ""}),
            json!({"topic": "  "}),
            json!({"topic": "a"}),
            json!({"topic": 42}),
            json!({"topic": null}),
            json!({"topic": "!!"}),
            json!({"topic": "?"}),
            json!({"topic": "\u{200b}\u{200b}"}),
            json!({"topic": "\u{feff}\u{ad}"}),
        ] {
            let error = rejected(&json!({"workflow": "topic", "workflow_options": options}));
            assert_eq!(error.code, "TOPIC_REQUIRED", "{error}");
            assert_eq!(error.message, "Enter a topic to look for.");
        }
        for topic in ["钱", "猫", "お", "돈", "\u{20000}", "AI", "C#", "5G", "धन"] {
            let spec = parse(
                &json!({"workflow": "topic", "workflow_options": {"topic": topic}}),
                "auto",
            );
            assert_eq!(spec.options.topic, topic);
        }
    }

    #[test]
    fn invisible_characters_are_dropped_before_hashing() {
        let spec = parse(
            &json!({
                "workflow": "topic",
                "workflow_options": {"topic": "pric\u{ad}ing\u{200b} stra\u{feff}tegy"},
                "instructions": "calm\u{7f}",
            }),
            "auto",
        );
        assert_eq!(spec.options.topic, "pricing strategy");
        assert_eq!(spec.options.instructions, "calm");
        assert_eq!(spec.fingerprint().len(), 64);
    }

    #[test]
    fn topic_limits_count_after_normalization() {
        let long = "x".repeat(TOPIC_MAX_CHARS);
        let spec = parse(
            &json!({"workflow": "topic", "workflow_options": {"topic": long}}),
            "auto",
        );
        assert_eq!(spec.options.topic.chars().count(), 120);

        let padded = format!("  {}  ", "word  ".repeat(20).trim_end());
        let spec = parse(
            &json!({"workflow": "topic", "workflow_options": {"topic": padded}}),
            "auto",
        );
        assert_eq!(spec.options.topic.chars().count(), 99);

        let too_long = "x".repeat(TOPIC_MAX_CHARS + 1);
        let error =
            rejected(&json!({"workflow": "topic", "workflow_options": {"topic": too_long}}));
        assert_eq!(error.code, "TOPIC_TOO_LONG");
        assert_eq!(error.message, "Keep the topic under 120 characters.");
    }

    #[test]
    fn a_topic_is_dropped_for_other_workflows() {
        let spec = parse(
            &json!({"workflow": "topic", "workflow_options": {
                "topic": " building\n\ta\u{0} business\u{202e} "
            }}),
            "auto",
        );
        assert_eq!(spec.options.topic, "building a business");
        for workflow in [
            Workflow::Highlights,
            Workflow::Series,
            Workflow::Recap,
            Workflow::Trailer,
        ] {
            let other = parse(
                &json!({"workflow": workflow.as_str(), "workflow_options": {"topic": "pricing"}}),
                "auto",
            );
            assert_eq!(other.options.topic, "");
            assert!(!other.options.to_json().contains_key("topic"));
        }
    }

    #[test]
    fn part_counts_accept_auto_and_whole_numbers() {
        for (value, expected) in [
            (json!(null), None),
            (json!("auto"), None),
            (json!("AUTO"), None),
            (json!(" auto "), None),
            (json!(2), Some(2)),
            (json!(10), Some(10)),
            (json!("4"), Some(4)),
            (json!(" 6 "), Some(6)),
            (json!(5.0), Some(5)),
        ] {
            let spec = parse(
                &json!({"workflow": "series", "workflow_options": {"part_count": value}}),
                "auto",
            );
            assert_eq!(spec.options.part_count, expected, "{value}");
        }
        assert_eq!(
            parse(&json!({"workflow": "series"}), "auto")
                .options
                .part_count,
            None
        );
    }

    #[test]
    fn invalid_part_counts_are_rejected_only_for_series() {
        for value in [
            json!(1),
            json!(11),
            json!(0),
            json!(-2),
            json!("11"),
            json!("two"),
            json!("4.5"),
            json!(4.5),
            json!(true),
            json!(false),
            json!([]),
            json!({}),
            json!(""),
        ] {
            let error =
                rejected(&json!({"workflow": "series", "workflow_options": {"part_count": value}}));
            assert_eq!(error.code, "INVALID_PART_COUNT", "{value}");
            assert_eq!(error.message, "Choose Auto or 2 to 10 parts.");
        }
        for workflow in [
            Workflow::Highlights,
            Workflow::Topic,
            Workflow::Recap,
            Workflow::Trailer,
        ] {
            let spec = parse(
                &json!({"workflow": workflow.as_str(), "workflow_options": {
                    "part_count": "nonsense", "topic": "pricing"
                }}),
                "auto",
            );
            assert_eq!(spec.options.part_count, None);
        }
    }

    #[test]
    fn instructions_are_normalized_and_capped() {
        let raw = "  Focus on\tthe   hiring story.\r\n\r\n\r\n\r\nSkip the\u{7} sponsor read.  \n  Keep it calm. ";
        let spec = parse(&json!({"workflow": "recap", "instructions": raw}), "auto");
        assert_eq!(
            spec.options.instructions,
            "Focus on the hiring story.\n\nSkip the sponsor read.\nKeep it calm."
        );
        let spec = parse(&json!({"instructions": "x".repeat(500)}), "auto");
        assert_eq!(spec.options.instructions.chars().count(), 500);
        let error = rejected(&json!({"instructions": "x".repeat(501)}));
        assert_eq!(error.code, "INSTRUCTIONS_TOO_LONG");
        assert_eq!(error.message, "Keep instructions under 500 characters.");

        let mut body = json!({
            "workflow": "series",
            "instructions": "top",
            "workflow_options": {"instructions": "nested"},
        });
        assert_eq!(parse(&body, "auto").options.instructions, "top");
        body["instructions"] = json!("   ");
        assert_eq!(parse(&body, "auto").options.instructions, "nested");
        body.as_object_mut().unwrap().remove("instructions");
        assert_eq!(parse(&body, "auto").options.instructions, "nested");
        body["workflow_options"]["instructions"] = json!("y".repeat(501));
        assert_eq!(rejected(&body).code, "INSTRUCTIONS_TOO_LONG");
        assert_eq!(
            parse(&json!({"instructions": 12}), "auto")
                .options
                .instructions,
            ""
        );
        assert!(parse(&json!({"instructions": ["focus"]}), "auto").legacy());
    }

    #[test]
    fn text_normalization_matches_the_api_rules() {
        for (raw, keep, expected) in [
            (json!(null), true, ""),
            (json!(42), false, ""),
            (json!("  a  b  "), false, "a b"),
            (json!("a\tb\u{000b}c"), false, "a b c"),
            (json!("a\u{0}b\u{1f}c\u{7f}"), false, "abc"),
            (json!("line\none"), false, "line one"),
            (json!("line\none"), true, "line\none"),
            (json!("a\r\nb\rc\u{2028}d"), true, "a\nb\nc\nd"),
            (json!("a\n\n\n\nb"), true, "a\n\nb"),
            (json!("a \n  b"), true, "a\nb"),
            (json!("evil\u{202e}gnp.exe\u{2066}"), false, "evilgnp.exe"),
            (json!("cafe\u{301}"), false, "café"),
            (json!("نم\u{200c}ا"), false, "نم\u{200c}ا"),
            (json!("a\u{00a0}\u{3000}b"), false, "a b"),
        ] {
            assert_eq!(
                normalize_text(Some(&raw), keep),
                expected,
                "{raw} keep={keep}"
            );
        }
    }

    #[test]
    fn not_available_is_a_403() {
        let error = workflow_not_available();
        assert_eq!(error.code, "WORKFLOW_NOT_AVAILABLE");
        assert_eq!(error.status, 403);
        assert_eq!(
            error.to_detail(),
            json!({
                "code": "WORKFLOW_NOT_AVAILABLE",
                "message": "This option isn't available on your account yet.",
            })
        );
    }

    #[test]
    fn every_workflow_has_a_source_minimum() {
        for (workflow, minimum, code, message) in [
            (
                Workflow::Series,
                120,
                "SOURCE_TOO_SHORT_FOR_SERIES",
                "This video is too short to split into a series. Try Highlights instead.",
            ),
            (
                Workflow::Recap,
                180,
                "SOURCE_TOO_SHORT_FOR_RECAP",
                "This video is already short. Recaps work on videos over 3 minutes.",
            ),
            (
                Workflow::Trailer,
                180,
                "SOURCE_TOO_SHORT_FOR_TRAILER",
                "Trailers work on videos over 3 minutes.",
            ),
            (
                Workflow::Topic,
                60,
                "SOURCE_TOO_SHORT_FOR_TOPIC",
                "This video is too short to search by topic. Try Highlights instead.",
            ),
        ] {
            let spec = spec(workflow, "auto", None);
            check_source_duration(&spec, Some(minimum as f64)).unwrap();
            check_source_duration(&spec, None).unwrap();
            let error = check_source_duration(&spec, Some(minimum as f64 - 0.5)).unwrap_err();
            assert_eq!(error.code, code);
            assert_eq!(error.message, message);
            assert_eq!(error.status, 422);
            assert_eq!(error.to_detail()["min_source_seconds"], json!(minimum));
        }
        check_source_duration(&spec(Workflow::Highlights, "auto", None), Some(1.0)).unwrap();
    }

    #[test]
    fn an_explicit_part_count_needs_room_in_the_source() {
        for (clip_length, parts, seconds, fits) in [
            ("auto", 4, 225.0, true),
            ("auto", 4, 224.9, false),
            ("short", 10, 375.0, true),
            ("short", 10, 374.0, false),
            ("long", 2, 225.0, true),
            ("medium", 3, 168.75, true),
        ] {
            let spec = spec(Workflow::Series, clip_length, Some(parts));
            assert_eq!(
                check_source_duration(&spec, Some(seconds)).is_ok(),
                fits,
                "{clip_length}"
            );
        }
        let error = check_source_duration(&spec(Workflow::Series, "auto", Some(8)), Some(300.0))
            .unwrap_err();
        assert_eq!(error.code, "TOO_MANY_PARTS");
        assert_eq!(
            error.message,
            "This video fits at most 5 parts. Choose fewer parts or Auto."
        );
        assert_eq!(
            error.to_detail(),
            json!({
                "code": "TOO_MANY_PARTS",
                "message": "This video fits at most 5 parts. Choose fewer parts or Auto.",
                "max_parts": 5,
            })
        );

        let error = check_source_duration(&spec(Workflow::Series, "long", Some(3)), Some(200.0))
            .unwrap_err();
        assert_eq!(error.code, "SOURCE_TOO_SHORT_FOR_SERIES");
        assert_eq!(error.to_detail()["min_source_seconds"], json!(225));
        check_source_duration(&spec(Workflow::Series, "long", Some(2)), Some(225.0)).unwrap();
        check_source_duration(&spec(Workflow::Series, "long", None), Some(120.0)).unwrap();
    }

    #[test]
    fn the_worker_only_checks_the_workflow_minimum() {
        assert_eq!(
            workflow_runtime_minimum_error(&spec(Workflow::Highlights, "auto", None), 5.0),
            None
        );
        assert_eq!(
            workflow_runtime_minimum_error(&spec(Workflow::Recap, "auto", None), 180.0),
            None
        );
        let error =
            workflow_runtime_minimum_error(&spec(Workflow::Trailer, "auto", None), 179.0).unwrap();
        assert_eq!(error.code_str(), "source_too_short");
        assert_eq!(error.to_string(), "Trailers work on videos over 3 minutes.");
        assert_eq!(
            error.details.as_ref().unwrap()["min_source_seconds"],
            json!(180)
        );
        assert_eq!(
            workflow_runtime_minimum_error(&spec(Workflow::Series, "auto", Some(10)), 200.0),
            None
        );
    }

    #[test]
    fn workflows_info_publishes_the_contract() {
        let info = workflows_info(&all_allowed());
        assert_eq!(info["enabled"], json!(true));
        assert_eq!(info["topic_max_chars"], json!(120));
        assert_eq!(info["instructions_max_chars"], json!(500));
        let entries = info["workflows"].as_array().unwrap();
        assert_eq!(entries.len(), 5);

        let highlights = &entries[0];
        assert_eq!(highlights["id"], json!("highlights"));
        assert_eq!(highlights["available"], json!(true));
        assert_eq!(highlights["customizable"], json!(true));
        assert_eq!(highlights["min_source_seconds"], json!(0));
        assert!(!highlights["settings"].as_array().unwrap().is_empty());

        let series = &entries[1];
        assert_eq!(series["part_count"], json!({"min": 2, "max": 10}));
        assert_eq!(series["lengths"]["auto"], json!([45.0, 150.0]));
        assert_eq!(entries[3]["lengths"]["auto"], json!(null));
        assert_eq!(entries[3]["lengths"]["medium"], json!(75.0));
        assert_eq!(entries[4]["lengths"]["long"], json!(60.0));
    }

    #[test]
    fn workflows_without_access_only_offer_plain_highlights() {
        let info = workflows_info(&BTreeSet::new());
        assert_eq!(info["enabled"], json!(false));
        let entries = info["workflows"].as_array().unwrap();
        assert_eq!(entries[0]["available"], json!(true));
        assert_eq!(entries[0]["customizable"], json!(false));
        assert!(entries[0]["settings"].as_array().unwrap().is_empty());
        for entry in &entries[1..] {
            assert_eq!(entry["available"], json!(false));
            assert_eq!(entry["customizable"], json!(false));
            assert!(entry["settings"].as_array().unwrap().is_empty());
        }
    }
}
