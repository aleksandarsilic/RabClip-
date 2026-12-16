//! What every planner shares: the plan language and segment building.
//!
//! The LLM planners themselves (outline, series/topic/recap/trailer) are still
//! in Python. This module ports the parts that do not need an LLM or a DB: the
//! language choice, the creator's instruction assembly, the settings applied
//! to finished segments, and the locked segment shape the renderer plays.

use serde_json::{json, Map, Value};

use crate::source_range::seconds_to_mmss;
use crate::workflows::contracts::WorkflowSpec;
use crate::workflows::language::{is_known_language, normalize_language_code};

type Range = (f64, f64);

/// The language titles are written in and part labels use.
///
/// The transcription's own language code wins (it is measured, not guessed);
/// then the outline's answer; then what the script alone tells.
pub fn plan_language(
    index_language: Option<&str>,
    transcript_data: Option<&Value>,
    outline_language: &str,
) -> Option<String> {
    let measured = transcript_data
        .and_then(|data| data.get("language_code"))
        .and_then(Value::as_str);
    if let Some(code) = normalize_language_code(measured) {
        return Some(code);
    }
    let stated = normalize_language_code(Some(outline_language));
    if is_known_language(stated.as_deref()) {
        return stated;
    }
    index_language.map(str::to_string)
}

/// Settings the prompts must know about, said the way a creator would.
const SETTING_WISHES: [(&str, &str, &str, &str); 3] = [
    (
        "series",
        "endings",
        "natural",
        "End each part where a thought is complete. Don't chase cliffhangers or question endings.",
    ),
    (
        "trailer",
        "ending",
        "question",
        "The trailer must end on a question.",
    ),
    (
        "trailer",
        "spoilers",
        "relaxed",
        "You may use lines that give the ending away when they make the strongest trailer.",
    ),
];

/// The creator's words, then what their advanced settings ask of the editor.
pub fn instructions_with_settings(spec: &WorkflowSpec, instructions: &str) -> String {
    let mut parts = vec![instructions.to_string()];
    for (workflow, key, wanted, wish) in SETTING_WISHES {
        if spec.workflow.as_str() == workflow
            && spec
                .setting(key)
                .is_some_and(|value| value == json!(wanted))
        {
            parts.push(wish.to_string());
        }
    }
    parts
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// What `junction_style` means when it isn't auto.
pub const SOFT_JUNCTION_SECONDS: f64 = 0.12;

/// The settings every planned workflow shares, applied to its finished segments.
///
/// A hidden title stays the clip's name in the app; only the burn-in goes.
/// A cold open's junction stays a hard cut whatever the style: it is a jump in
/// time.
pub fn apply_output_settings(spec: &WorkflowSpec, segments: &mut [Value]) {
    if spec.options.advanced.is_empty() {
        return;
    }
    let hide_title = !matches!(spec.setting("hook_title"), Some(Value::Bool(true)));
    let style = spec
        .setting("junction_style")
        .and_then(|value| value.as_str().map(str::to_string))
        .unwrap_or_default();
    if style == "auto" {
        // Still apply hook_title; only the fades are left alone.
        for segment in segments {
            if let Some(meta) = segment
                .as_object_mut()
                .and_then(|object| object.get_mut("workflow_meta"))
                .and_then(Value::as_object_mut)
            {
                if hide_title {
                    meta.insert("burn_hook_title".to_string(), Value::Bool(false));
                }
            }
        }
        return;
    }

    let fade = if style == "soft" {
        SOFT_JUNCTION_SECONDS
    } else {
        0.0
    };
    for segment in segments {
        let Some(object) = segment.as_object_mut() else {
            continue;
        };
        let junction_count = object
            .get("junction_fades")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        let cold_open_junction = object
            .get("workflow_meta")
            .and_then(|meta| meta.get("cold_open"))
            .and_then(|cold| cold.get("range_count"))
            .and_then(Value::as_u64)
            .and_then(|count| count.checked_sub(1))
            .map(|index| index as usize);

        if let Some(meta) = object
            .get_mut("workflow_meta")
            .and_then(Value::as_object_mut)
        {
            if hide_title {
                meta.insert("burn_hook_title".to_string(), Value::Bool(false));
            }
        }

        let mut fades = vec![json!(fade); junction_count];
        if let Some(index) = cold_open_junction {
            if let Some(value) = fades.get_mut(index) {
                *value = json!(0.0);
            }
        }
        object.insert("junction_fades".to_string(), Value::Array(fades.clone()));
        if let Some(meta) = object
            .get_mut("workflow_meta")
            .and_then(Value::as_object_mut)
        {
            meta.insert("junction_fades".to_string(), Value::Array(fades));
        }
    }
}

/// Python `round(value, decimals)`: ties go to the even digit.
fn round_to(value: f64, decimals: i32) -> f64 {
    let factor = 10_f64.powi(decimals);
    (value * factor).round_ties_even() / factor
}

pub fn rounded_ranges(ranges: &[Range]) -> Vec<[f64; 2]> {
    ranges
        .iter()
        .map(|(start, end)| [round_to(*start, 3), round_to(*end, 3)])
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PlannedSegmentError {
    #[error("junction_fades must have one entry per junction")]
    JunctionFades,
    #[error("a segment needs at least one source range")]
    NoRanges,
}

/// The inputs to a locked `PlannedSegment` (§2.3). Named fields keep the
/// renderer's contract readable; `Default` lets callers leave out optional
/// fields the way Python's keyword defaults do.
#[derive(Debug, Clone, Default)]
pub struct SegmentInput {
    pub ranges: Vec<Range>,
    pub junction_fades: Vec<f64>,
    pub max_seconds: f64,
    pub required: bool,
    pub text: String,
    pub hook_title: Option<String>,
    pub reasoning: String,
    pub workflow_role: String,
    pub meta: Map<String, Value>,
    pub part_number: Option<i64>,
    pub relevance_score: f64,
    pub scores: Map<String, Value>,
    pub hook_type: Option<String>,
}

fn score_int(scores: &Map<String, Value>, key: &str) -> i64 {
    match scores.get(key) {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(0.0) as i64,
        Some(Value::String(text)) => text.trim().parse::<i64>().unwrap_or(0),
        Some(Value::Bool(flag)) => i64::from(*flag),
        _ => 0,
    }
}

/// A locked PlannedSegment: the renderer plays exactly these ranges.
pub fn planned_segment(input: &SegmentInput) -> Result<Value, PlannedSegmentError> {
    let source_ranges = rounded_ranges(&input.ranges);
    let fades: Vec<f64> = input
        .junction_fades
        .iter()
        .map(|fade| round_to(*fade, 3))
        .collect();
    if fades.len() != source_ranges.len().saturating_sub(1) {
        return Err(PlannedSegmentError::JunctionFades);
    }
    let first = source_ranges.first().ok_or(PlannedSegmentError::NoRanges)?;
    let max_seconds = round_to(input.max_seconds, 1);

    let mut meta = Map::new();
    meta.insert("planned".to_string(), Value::Bool(true));
    meta.insert(
        "ranges".to_string(),
        Value::Array(source_ranges.iter().map(|range| json!(range)).collect()),
    );
    meta.insert(
        "junction_fades".to_string(),
        Value::Array(fades.iter().map(|fade| json!(fade)).collect()),
    );
    meta.insert("max_seconds".to_string(), json!(max_seconds));
    // The caller's metadata wins over these defaults, like Python's `**meta`.
    for (key, value) in &input.meta {
        meta.insert(key.clone(), value.clone());
    }

    let value = json!({
        "start_time": seconds_to_mmss(first[0]),
        "end_time": seconds_to_mmss(first[1]),
        "source_ranges": source_ranges,
        "planned": true,
        "junction_fades": fades,
        "max_seconds": max_seconds,
        "required": input.required,
        "text": input.text,
        "hook_title": input.hook_title,
        "relevance_score": round_to(input.relevance_score, 3),
        "virality_score": score_int(&input.scores, "total"),
        "hook_score": score_int(&input.scores, "hook"),
        "engagement_score": score_int(&input.scores, "engagement"),
        "value_score": score_int(&input.scores, "value"),
        "shareability_score": score_int(&input.scores, "shareability"),
        "hook_type": input.hook_type,
        "workflow_role": input.workflow_role,
        "part_number": input.part_number,
        "workflow_meta": meta,
    });
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workflows::contracts::{Workflow, WorkflowOptions, WorkflowResult};
    use serde_json::Map;

    fn spec(workflow: Workflow, advanced: &[(&str, Value)]) -> WorkflowSpec {
        WorkflowSpec {
            workflow,
            options: WorkflowOptions {
                advanced: advanced
                    .iter()
                    .map(|(key, value)| ((*key).to_string(), value.clone()))
                    .collect(),
                ..WorkflowOptions::default()
            },
            clip_length: "auto".to_string(),
        }
    }

    fn segment(fades: &[f64], extra: &[(&str, Value)]) -> Value {
        let mut meta = Map::new();
        meta.insert("junction_fades".to_string(), json!(fades));
        for (key, value) in extra {
            meta.insert((*key).to_string(), value.clone());
        }
        json!({
            "junction_fades": fades,
            "hook_title": "Title",
            "workflow_meta": meta,
        })
    }

    #[test]
    fn the_transcription_language_wins_and_only_known_stated_languages_count() {
        let transcript = json!({"language_code": "pt_BR"});
        assert_eq!(
            plan_language(Some("de"), Some(&transcript), "en"),
            Some("pt".to_string())
        );
        assert_eq!(
            plan_language(Some("de"), None, "en"),
            Some("en".to_string())
        );
        assert_eq!(
            plan_language(Some("de"), None, "bogus"),
            Some("de".to_string())
        );
        assert_eq!(plan_language(None, None, ""), None);
    }

    #[test]
    fn settings_add_the_wishes_only_to_their_workflow() {
        assert_eq!(
            instructions_with_settings(&spec(Workflow::Series, &[("endings", json!("natural"))]), "Mine"),
            "Mine\nEnd each part where a thought is complete. Don't chase cliffhangers or question endings."
        );
        assert_eq!(
            instructions_with_settings(
                &spec(Workflow::Trailer, &[("spoilers", json!("relaxed")), ("ending", json!("question"))]),
                ""
            ),
            "The trailer must end on a question.\nYou may use lines that give the ending away when they make the strongest trailer."
        );
        assert_eq!(
            instructions_with_settings(
                &spec(Workflow::Recap, &[("endings", json!("natural"))]),
                "Mine"
            ),
            "Mine"
        );
        assert_eq!(
            instructions_with_settings(
                &spec(Workflow::Series, &[("endings", json!("cliffhanger"))]),
                "Mine"
            ),
            "Mine"
        );
    }

    #[test]
    fn a_hidden_hook_title_keeps_the_name_but_stops_the_burn_in() {
        let spec = spec(Workflow::Recap, &[("hook_title", json!(false))]);
        let mut segments = [segment(&[], &[])];
        apply_output_settings(&spec, &mut segments);
        assert_eq!(segments[0]["hook_title"], json!("Title"));
        assert_eq!(
            segments[0]["workflow_meta"]["burn_hook_title"],
            json!(false)
        );
    }

    #[test]
    fn junction_style_replaces_the_workflow_fades() {
        for (style, expected) in [("hard", [0.0, 0.0]), ("soft", [0.12, 0.12])] {
            let spec = spec(Workflow::Series, &[("junction_style", json!(style))]);
            let mut segments = [segment(&[0.1, 0.1], &[])];
            apply_output_settings(&spec, &mut segments);
            assert_eq!(segments[0]["junction_fades"], json!(expected));
            assert_eq!(
                segments[0]["workflow_meta"]["junction_fades"],
                json!(expected)
            );
        }
    }

    #[test]
    fn a_cold_open_jump_stays_a_hard_cut_with_soft_junctions() {
        let spec = spec(Workflow::Series, &[("junction_style", json!("soft"))]);
        let mut segments = [segment(
            &[0.0, 0.1],
            &[("cold_open", json!({"range_count": 1}))],
        )];
        apply_output_settings(&spec, &mut segments);
        assert_eq!(segments[0]["junction_fades"], json!([0.0, 0.12]));
        assert_eq!(
            segments[0]["workflow_meta"]["junction_fades"],
            json!([0.0, 0.12])
        );
    }

    #[test]
    fn nothing_set_leaves_segments_alone() {
        let spec = spec(Workflow::Series, &[]);
        let original = segment(&[0.1], &[]);
        let mut segments = [original.clone()];
        apply_output_settings(&spec, &mut segments);
        assert_eq!(segments[0], original);
    }

    #[test]
    fn auto_style_only_touches_the_title() {
        let spec = spec(
            Workflow::Series,
            &[
                ("junction_style", json!("auto")),
                ("hook_title", json!(false)),
            ],
        );
        let mut segments = [segment(&[0.1, 0.2], &[])];
        apply_output_settings(&spec, &mut segments);
        assert_eq!(segments[0]["junction_fades"], json!([0.1, 0.2]));
        assert_eq!(
            segments[0]["workflow_meta"]["burn_hook_title"],
            json!(false)
        );
    }

    #[test]
    fn ranges_and_fades_are_rounded_to_the_rendering_precision() {
        assert_eq!(
            rounded_ranges(&[(1.23456, 5.67891), (0.0, 10.0)]),
            vec![[1.235, 5.679], [0.0, 10.0]]
        );
    }

    #[test]
    fn a_planned_segment_is_the_contract_the_renderer_reads() {
        let mut scores = Map::new();
        for (key, value) in [
            ("total", 7),
            ("hook", 2),
            ("engagement", 3),
            ("value", 4),
            ("shareability", 5),
        ] {
            scores.insert(key.to_string(), json!(value));
        }
        let input = SegmentInput {
            ranges: vec![(1.2345, 65.6), (70.0, 80.0)],
            junction_fades: vec![0.1],
            max_seconds: 30.04,
            required: true,
            text: "Hello".to_string(),
            hook_title: Some("Hook".to_string()),
            reasoning: "why".to_string(),
            workflow_role: "point".to_string(),
            meta: Map::from_iter([("kind".to_string(), json!("point"))]),
            part_number: Some(2),
            relevance_score: 0.8765,
            scores,
            hook_type: Some("question".to_string()),
        };
        let segment = planned_segment(&input).unwrap();
        assert_eq!(segment["start_time"], json!("00:01"));
        assert_eq!(segment["end_time"], json!("01:06"));
        assert_eq!(
            segment["source_ranges"],
            json!([[1.234, 65.6], [70.0, 80.0]])
        );
        assert_eq!(segment["junction_fades"], json!([0.1]));
        assert_eq!(segment["max_seconds"], json!(30.0));
        assert_eq!(segment["required"], json!(true));
        assert_eq!(segment["relevance_score"], json!(0.876));
        assert_eq!(segment["virality_score"], json!(7));
        assert_eq!(segment["hook_score"], json!(2));
        assert_eq!(segment["engagement_score"], json!(3));
        assert_eq!(segment["value_score"], json!(4));
        assert_eq!(segment["shareability_score"], json!(5));
        assert_eq!(segment["part_number"], json!(2));
        assert_eq!(segment["workflow_meta"]["ranges"], segment["source_ranges"]);
        assert_eq!(segment["workflow_meta"]["kind"], json!("point"));
        assert_eq!(segment["workflow_meta"]["max_seconds"], json!(30.0));

        // The finished segment fits the cache contract unchanged.
        let plan = json!({"workflow": "series"}).as_object().unwrap().clone();
        let result = WorkflowResult {
            segments: vec![segment],
            plan,
            summary: None,
            key_topics: vec![],
            units_fingerprint: "units-1".to_string(),
        };
        assert_eq!(
            WorkflowResult::from_cache_json(
                Some(&result.to_cache_json()),
                Workflow::Series,
                "units-1"
            ),
            Some(result)
        );
    }

    #[test]
    fn an_unfinished_segment_is_rejected() {
        let mut input = SegmentInput {
            ranges: vec![(0.0, 5.0), (6.0, 10.0)],
            junction_fades: vec![],
            text: "x".to_string(),
            workflow_role: "point".to_string(),
            ..SegmentInput::default()
        };
        assert_eq!(
            planned_segment(&input).unwrap_err(),
            PlannedSegmentError::JunctionFades
        );
        input.junction_fades = vec![0.1];
        assert!(planned_segment(&input).is_ok());

        let empty = SegmentInput::default();
        assert_eq!(
            planned_segment(&empty).unwrap_err(),
            PlannedSegmentError::NoRanges
        );
    }
}
