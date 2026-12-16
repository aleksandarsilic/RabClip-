//! Clip part of a long video: the source range a task processes.
//!
//! A creator whose video is longer than the plan's per-video limit can pick one
//! part of it (`source.start_seconds` / `source.end_seconds` on `POST /tasks/`).
//! The pure validation and metadata helpers live here so the API and worker can
//! share them. A task without a range is untouched: no metadata key, and every
//! cache key stays byte-identical to before.

use std::collections::BTreeMap;

use serde_json::{Map, Value};

pub const METADATA_KEY: &str = "source_range";
/// Shortest part worth clipping. Highlights need room for several 15-60 s clips.
pub const MIN_SOURCE_RANGE_SECONDS: i64 = 60;
/// A client that sends the probed length as `end` may be a fraction past it.
pub const END_TOLERANCE_SECONDS: f64 = 2.0;
pub const INVALID_SOURCE_RANGE: &str = "INVALID_SOURCE_RANGE";
pub const RANGE_WORKFLOWS: [&str; 1] = ["highlights"];

/// A requested range the API rejects with 422 `INVALID_SOURCE_RANGE`.
#[derive(Debug, Clone, PartialEq)]
pub struct SourceRangeError {
    pub message: String,
    pub detail: BTreeMap<String, Value>,
}

impl SourceRangeError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            detail: BTreeMap::new(),
        }
    }

    pub fn with_detail(message: impl Into<String>, detail: BTreeMap<String, Value>) -> Self {
        Self {
            message: message.into(),
            detail,
        }
    }

    pub fn to_detail(&self) -> Value {
        let mut payload = Map::new();
        payload.insert(
            "code".to_string(),
            Value::String(INVALID_SOURCE_RANGE.to_string()),
        );
        payload.insert("message".to_string(), Value::String(self.message.clone()));
        payload.insert(
            "min_range_seconds".to_string(),
            Value::from(MIN_SOURCE_RANGE_SECONDS),
        );
        for (key, value) in &self.detail {
            payload.insert(key.clone(), value.clone());
        }
        Value::Object(payload)
    }
}

impl std::fmt::Display for SourceRangeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SourceRangeError {}

/// What the client asked for, before the duration is known.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RequestedRange {
    pub start: Option<f64>,
    pub end: Option<f64>,
}

impl RequestedRange {
    pub fn new(start: Option<f64>, end: Option<f64>) -> Self {
        Self { start, end }
    }

    /// Stable text for dedupe keys: two different parts are two jobs.
    pub fn key(&self) -> String {
        let start = whole(self.start.unwrap_or(0.0));
        let end = match self.end {
            None => "end".to_string(),
            Some(end) => whole(end).to_string(),
        };
        format!("{start}-{end}")
    }
}

/// A validated part of the source, in whole seconds from its start.
#[derive(Debug, Clone, PartialEq)]
pub struct SourceRange {
    pub start: i64,
    pub end: f64,
    pub source_duration: Option<f64>,
    /// Captured from a stream that was still live: the recording kept growing
    /// after `source_duration` was measured, so that length is a floor.
    pub live: bool,
    /// Continuous live clipping: moments ending before this second were already
    /// in the previous part and are dropped.
    pub fresh_after: Option<f64>,
}

impl SourceRange {
    pub fn new(start: i64, end: f64, source_duration: Option<f64>) -> Self {
        Self {
            start,
            end,
            source_duration,
            live: false,
            fresh_after: None,
        }
    }

    pub fn length(&self) -> f64 {
        self.end - self.start as f64
    }

    pub fn to_metadata(&self) -> Value {
        let mut payload = Map::new();
        payload.insert("start_seconds".to_string(), Value::from(self.start));
        payload.insert("end_seconds".to_string(), Value::from(self.end));
        if let Some(duration) = self.source_duration.filter(|value| *value != 0.0) {
            payload.insert("source_duration_seconds".to_string(), Value::from(duration));
        }
        if self.live {
            payload.insert("live".to_string(), Value::Bool(true));
        }
        if let Some(fresh_after) = self.fresh_after {
            payload.insert("fresh_after_seconds".to_string(), Value::from(fresh_after));
        }
        Value::Object(payload)
    }

    pub fn from_metadata(metadata: Option<&Map<String, Value>>) -> Option<Self> {
        let raw = metadata?.get(METADATA_KEY)?.as_object()?;
        let start = int_value(raw.get("start_seconds")?)?;
        let end = float_value(raw.get("end_seconds")?)?;
        if start < 0 || end <= start as f64 {
            return None;
        }
        let duration = raw
            .get("source_duration_seconds")
            .and_then(float_value)
            .filter(|value| value.is_finite());
        let fresh_after = raw
            .get("fresh_after_seconds")
            .and_then(float_value)
            .filter(|value| value.is_finite());
        Some(Self {
            start,
            end,
            source_duration: duration,
            live: raw.get("live") == Some(&Value::Bool(true)),
            fresh_after,
        })
    }

    /// Appended to cache and checkpoint inputs; whole-video keys never carry it.
    pub fn cache_suffix(&self) -> String {
        format!("|range:{}-{:.3}", self.start, self.end)
    }
}

fn int_value(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|v| v as i64)),
        Value::String(text) => text.trim().parse::<f64>().ok().map(|v| v as i64),
        _ => None,
    }
}

fn float_value(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse::<f64>().ok(),
        _ => None,
    }
}

fn whole(value: f64) -> i64 {
    (value + 0.5).floor() as i64
}

fn number(value: Option<&Value>, name: &str) -> Result<Option<f64>, SourceRangeError> {
    let Some(value) = value else {
        return Ok(None);
    };
    match value {
        Value::Null => Ok(None),
        Value::String(text) if text.trim().is_empty() => Ok(None),
        Value::Bool(_) => Err(SourceRangeError::new(format!(
            "{name} must be a number of seconds."
        ))),
        Value::Number(number) => {
            let number = number.as_f64().unwrap_or(f64::NAN);
            if !number.is_finite() || number < 0.0 {
                Err(SourceRangeError::new(format!(
                    "{name} must be zero or more seconds."
                )))
            } else {
                Ok(Some(number))
            }
        }
        Value::String(text) => match text.trim().parse::<f64>() {
            Ok(number) if number.is_finite() && number >= 0.0 => Ok(Some(number)),
            Ok(_) => Err(SourceRangeError::new(format!(
                "{name} must be zero or more seconds."
            ))),
            Err(_) => Err(SourceRangeError::new(format!(
                "{name} must be a number of seconds."
            ))),
        },
        _ => Err(SourceRangeError::new(format!(
            "{name} must be a number of seconds."
        ))),
    }
}

/// Read `start_seconds`/`end_seconds` from the request's `source`.
///
/// Either may be omitted (start defaults to 0, end to the video's end).
/// Checks that need the duration happen in [`resolve_source_range`].
pub fn parse_requested_range(
    source: &Map<String, Value>,
) -> Result<Option<RequestedRange>, SourceRangeError> {
    let start = number(source.get("start_seconds"), "start_seconds")?;
    let end = number(source.get("end_seconds"), "end_seconds")?;
    if start.is_none() && end.is_none() {
        return Ok(None);
    }
    if let (Some(start), Some(end)) = (start, end) {
        if end <= start {
            return Err(SourceRangeError::new(
                "The end of the part must come after its start.",
            ));
        }
    }
    Ok(Some(RequestedRange { start, end }))
}

/// Format minutes the way Python's `:g` does for the values we use (whole or
/// one-decimal counts).
fn minutes(seconds: f64) -> String {
    let value = seconds / 60.0;
    if value == value.trunc() {
        format!("{}", value as i64)
    } else {
        let text = format!("{value:.6}");
        text.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

fn clock(seconds: f64) -> String {
    let total = seconds.max(0.0) as i64;
    let hours = total / 3600;
    let rest = total % 3600;
    let minutes = rest / 60;
    let secs = rest % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{secs:02}")
    } else {
        format!("{minutes}:{secs:02}")
    }
}

/// Validate a requested part against the real duration and the plan limit.
///
/// Returns `None` when nothing was requested or the part is the whole video
/// (which then processes exactly like a request without a range).
/// `keep_whole` keeps the range even then: a live recording keeps growing.
pub fn resolve_source_range(
    requested: Option<&RequestedRange>,
    duration: f64,
    max_duration: Option<f64>,
    keep_whole: bool,
) -> Result<Option<SourceRange>, SourceRangeError> {
    let Some(requested) = requested else {
        return Ok(None);
    };

    let mut detail = BTreeMap::new();
    detail.insert("duration_seconds".to_string(), Value::from(duration));
    if let Some(max_duration) = max_duration {
        detail.insert(
            "max_duration_seconds".to_string(),
            Value::from(max_duration),
        );
    }

    let start = whole(requested.start.unwrap_or(0.0));
    let mut end = requested.end.unwrap_or(duration);

    if start as f64 >= duration {
        return Err(SourceRangeError::with_detail(
            format!(
                "The part starts after the video ends ({}). No minutes were used.",
                clock(duration)
            ),
            detail,
        ));
    }
    if end > duration + END_TOLERANCE_SECONDS {
        return Err(SourceRangeError::with_detail(
            format!(
                "The part ends after the video ends ({}). No minutes were used.",
                clock(duration)
            ),
            detail,
        ));
    }
    end = end.min(duration);
    if end > start as f64 + 1.0 && (end - end.round()).abs() < 1e-6 {
        end = end.round();
    }
    let length = end - start as f64;
    if length < MIN_SOURCE_RANGE_SECONDS as f64 && length < duration {
        return Err(SourceRangeError::with_detail(
            format!(
                "Pick a part at least {} minute long. No minutes were used.",
                MIN_SOURCE_RANGE_SECONDS / 60
            ),
            detail,
        ));
    }
    if let Some(max_duration) = max_duration {
        if max_duration > 0.0 && length > max_duration {
            return Err(SourceRangeError::with_detail(
                format!(
                    "This part is {:.1} minutes long. Your plan allows up to {} minutes per video. Pick a shorter part. No minutes were used.",
                    length / 60.0,
                    minutes(max_duration)
                ),
                detail,
            ));
        }
    }
    if start <= 0 && end >= duration - 0.5 && !keep_whole {
        return Ok(None);
    }
    Ok(Some(SourceRange::new(start, end, Some(duration))))
}

/// 422 `VIDEO_TOO_LONG` for a whole video over the limit: the client offers a range.
pub fn video_too_long_detail(
    duration: f64,
    max_duration: f64,
    platform: &str,
    upload: bool,
) -> Value {
    let noun = if platform.is_empty() {
        "This video".to_string()
    } else {
        format!("This {platform} video")
    };
    let noun_plural = if upload { "uploads" } else { "videos" };
    let mut payload = Map::new();
    payload.insert(
        "code".to_string(),
        Value::String("VIDEO_TOO_LONG".to_string()),
    );
    payload.insert(
        "message".to_string(),
        Value::String(format!(
            "{noun} is {:.1} minutes long. Your plan allows {noun_plural} up to {} minutes. Pick a part up to {} minutes to clip, or choose a shorter video. No minutes were used.",
            duration / 60.0,
            minutes(max_duration),
            minutes(max_duration)
        )),
    );
    payload.insert("duration_seconds".to_string(), Value::from(duration));
    payload.insert(
        "max_duration_seconds".to_string(),
        Value::from(max_duration),
    );
    payload.insert("range_allowed".to_string(), Value::Bool(true));
    payload.insert(
        "min_range_seconds".to_string(),
        Value::from(MIN_SOURCE_RANGE_SECONDS),
    );
    Value::Object(payload)
}

pub fn workflow_supports_range(workflow: &str) -> bool {
    RANGE_WORKFLOWS.contains(&workflow)
}

/// Move one selected segment from the range's timeline onto the source's.
pub fn shift_segment(segment: &Map<String, Value>, offset: f64) -> Map<String, Value> {
    let mut shifted = segment.clone();
    if offset == 0.0 {
        return shifted;
    }
    for key in ["start_time", "end_time", "hook_start_time", "hook_end_time"] {
        let Some(parsed) = parse_clock(segment.get(key)) else {
            continue;
        };
        let value = match segment.get(key) {
            Some(Value::Number(_)) => Value::from(parsed + offset),
            _ => Value::String(seconds_to_mmss(parsed + offset)),
        };
        shifted.insert(key.to_string(), value);
    }
    for key in ["keep_ranges", "source_ranges"] {
        if let Some(Value::Array(ranges)) = segment.get(key) {
            if ranges.is_empty() {
                continue;
            }
            let mut moved = Vec::with_capacity(ranges.len());
            for range in ranges {
                if let Value::Array(pair) = range {
                    if pair.len() >= 2 {
                        let start = pair[0].as_f64().unwrap_or(0.0);
                        let end = pair[1].as_f64().unwrap_or(0.0);
                        moved.push(Value::Array(vec![
                            Value::from(start + offset),
                            Value::from(end + offset),
                        ]));
                    }
                }
            }
            shifted.insert(key.to_string(), Value::Array(moved));
        }
    }
    shifted
}

/// Parse `MM:SS` or `HH:MM:SS` (or a bare number of seconds).
pub fn parse_clock(value: Option<&Value>) -> Option<f64> {
    let value = value?;
    match value {
        Value::Null | Value::Bool(_) => None,
        Value::Number(number) => number.as_f64(),
        Value::String(text) => {
            let text = text.trim();
            if text.is_empty() {
                return None;
            }
            if !text.contains(':') {
                return text.parse::<f64>().ok();
            }
            let numbers: Option<Vec<f64>> = text
                .split(':')
                .map(|part| part.parse::<f64>().ok())
                .collect();
            match numbers.as_deref() {
                Some([minutes, seconds]) => Some(minutes * 60.0 + seconds),
                Some([hours, minutes, seconds]) => Some(hours * 3600.0 + minutes * 60.0 + seconds),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Format seconds as MM:SS with integer-second precision.
pub fn seconds_to_mmss(seconds: f64) -> String {
    let total = seconds.round().max(0.0) as i64;
    format!("{:02}:{:02}", total / 60, total % 60)
}

/// Where a selected segment ends, in seconds (its last kept range, else `end_time`).
pub fn segment_end_seconds(segment: &Map<String, Value>) -> f64 {
    let mut ends = Vec::new();
    for key in ["keep_ranges", "source_ranges"] {
        if let Some(Value::Array(ranges)) = segment.get(key) {
            for pair in ranges {
                if let Value::Array(pair) = pair {
                    if let Some(end) = pair.get(1).and_then(Value::as_f64) {
                        ends.push(end);
                    }
                }
            }
        }
    }
    if let Some(max) = ends.into_iter().reduce(f64::max) {
        return max;
    }
    parse_clock(segment.get("end_time")).unwrap_or(0.0)
}

/// Length of the whole source. `source_duration_seconds` is the charged part
/// for a range.
pub fn media_duration(
    task: &Map<String, Value>,
    metadata: Option<&Map<String, Value>>,
) -> Option<f64> {
    if let Some(source_range) = SourceRange::from_metadata(metadata) {
        return source_range.source_duration;
    }
    task.get("source_duration_seconds").and_then(Value::as_f64)
}

/// Public task fields describing the picked part of the source.
pub fn public_range_fields(metadata: Option<&Map<String, Value>>) -> Value {
    let source_range = SourceRange::from_metadata(metadata);
    let mut payload = Map::new();
    payload.insert(
        "source_start_seconds".to_string(),
        source_range
            .as_ref()
            .map(|range| Value::from(range.start))
            .unwrap_or(Value::Null),
    );
    payload.insert(
        "source_end_seconds".to_string(),
        source_range
            .as_ref()
            .map(|range| Value::from(range.end))
            .unwrap_or(Value::Null),
    );
    Value::Object(payload)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const EIGHT_HOURS: f64 = 28800.0;

    fn object(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    fn source_range(value: Value) -> Map<String, Value> {
        let mut metadata = Map::new();
        metadata.insert(METADATA_KEY.to_string(), value);
        metadata
    }

    #[test]
    fn no_range_requested_is_none() {
        assert_eq!(parse_requested_range(&object(json!({}))).unwrap(), None);
        assert_eq!(
            parse_requested_range(&object(json!({
                "url": "https://youtu.be/abcdefghijk",
                "start_seconds": null,
                "end_seconds": ""
            })))
            .unwrap(),
            None
        );
    }

    #[test]
    fn malformed_ranges_are_rejected() {
        for (source, message) in [
            (json!({"start_seconds": "abc"}), "must be a number"),
            (json!({"start_seconds": true}), "must be a number"),
            (json!({"end_seconds": -5}), "zero or more"),
            (
                json!({"start_seconds": 600, "end_seconds": 600}),
                "must come after",
            ),
        ] {
            let error = parse_requested_range(&object(source)).unwrap_err();
            assert!(error.message.contains(message), "{}", error.message);
            let detail = error.to_detail();
            assert_eq!(detail["code"], "INVALID_SOURCE_RANGE");
            assert_eq!(detail["min_range_seconds"], 60);
        }
    }

    #[test]
    fn nan_is_treated_as_not_finite() {
        let source = object(json!({ "start_seconds": "nan" }));
        let error = parse_requested_range(&source).unwrap_err();
        assert!(error.message.contains("zero or more"));
    }

    #[test]
    fn range_defaults_and_rounds_to_whole_seconds() {
        let error = resolve_source_range(
            Some(&RequestedRange::new(Some(3600.4), None)),
            EIGHT_HOURS,
            Some(7200.0),
            false,
        )
        .unwrap_err();
        assert!(error.message.contains("Your plan allows up to 120 minutes"));

        let part = resolve_source_range(
            Some(&RequestedRange::new(None, Some(5400.0))),
            EIGHT_HOURS,
            Some(7200.0),
            false,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            (part.start, part.end, part.length(), part.source_duration),
            (0, 5400.0, 5400.0, Some(EIGHT_HOURS))
        );

        let part = resolve_source_range(
            Some(&RequestedRange::new(Some(3600.4), Some(9000.0))),
            EIGHT_HOURS,
            Some(7200.0),
            false,
        )
        .unwrap()
        .unwrap();
        assert_eq!(part.start, 3600);
    }

    #[test]
    fn ranges_are_checked_against_duration_and_plan() {
        for (requested, message) in [
            (
                RequestedRange::new(Some(EIGHT_HOURS + 10.0), None),
                "starts after the video ends",
            ),
            (
                RequestedRange::new(Some(0.0), Some(EIGHT_HOURS + 60.0)),
                "ends after the video ends",
            ),
            (
                RequestedRange::new(Some(100.0), Some(130.0)),
                "at least 1 minute",
            ),
            (
                RequestedRange::new(Some(0.0), Some(7300.0)),
                "Pick a shorter part",
            ),
        ] {
            let error = resolve_source_range(Some(&requested), EIGHT_HOURS, Some(7200.0), false)
                .unwrap_err();
            assert!(error.message.contains(message), "{}", error.message);
            let detail = error.to_detail();
            assert_eq!(detail["duration_seconds"], EIGHT_HOURS);
            assert_eq!(detail["max_duration_seconds"], 7200.0);
        }
    }

    #[test]
    fn end_a_little_past_the_probed_length_is_clamped() {
        let part = resolve_source_range(
            Some(&RequestedRange::new(Some(3600.0), Some(7201.5))),
            7200.2,
            Some(7200.0),
            false,
        )
        .unwrap()
        .unwrap();
        assert!((part.end - 7200.2).abs() < 1e-9);
    }

    #[test]
    fn whole_video_range_is_no_range() {
        assert_eq!(
            resolve_source_range(
                Some(&RequestedRange::new(Some(0.0), Some(3000.0))),
                3000.3,
                Some(7200.0),
                false
            )
            .unwrap(),
            None
        );
    }

    #[test]
    fn live_keeps_a_whole_video_part_when_uncapped() {
        // A live recording keeps growing, so `keep_whole` returns the part
        // instead of collapsing it to "no range".
        let part = resolve_source_range(
            Some(&RequestedRange::new(Some(0.0), Some(28800.0))),
            EIGHT_HOURS,
            None,
            true,
        )
        .unwrap()
        .unwrap();
        assert_eq!(part.length(), EIGHT_HOURS);
    }

    #[test]
    fn metadata_round_trip_and_cache_suffix() {
        let part = SourceRange::new(3600, 9000.0, Some(EIGHT_HOURS));
        let stored = part.to_metadata();
        assert_eq!(
            stored,
            json!({
                "start_seconds": 3600,
                "end_seconds": 9000.0,
                "source_duration_seconds": EIGHT_HOURS
            })
        );
        assert_eq!(
            SourceRange::from_metadata(Some(&source_range(stored))),
            Some(part.clone())
        );
        assert_eq!(SourceRange::from_metadata(Some(&Map::new())), None);
        assert_eq!(
            SourceRange::from_metadata(Some(&source_range(json!({
                "start_seconds": 10,
                "end_seconds": 5
            })))),
            None
        );
        assert_ne!(
            part.cache_suffix(),
            SourceRange::new(3600, 9001.0, None).cache_suffix()
        );
        assert_eq!(part.cache_suffix(), "|range:3600-9000.000");
    }

    #[test]
    fn metadata_carries_live_and_fresh_after() {
        let mut part = SourceRange::new(60, 120.0, Some(120.0));
        part.live = true;
        part.fresh_after = Some(90.0);
        let stored = part.to_metadata();
        assert_eq!(stored["live"], true);
        assert_eq!(stored["fresh_after_seconds"], 90.0);
        assert_eq!(
            SourceRange::from_metadata(Some(&source_range(stored))),
            Some(part)
        );
    }

    #[test]
    fn public_fields_and_media_duration() {
        let metadata = source_range(SourceRange::new(60, 7260.0, Some(EIGHT_HOURS)).to_metadata());
        assert_eq!(
            public_range_fields(Some(&metadata)),
            json!({"source_start_seconds": 60, "source_end_seconds": 7260.0})
        );
        assert_eq!(
            public_range_fields(Some(&Map::new())),
            json!({"source_start_seconds": null, "source_end_seconds": null})
        );
        let task = object(json!({"source_duration_seconds": 7200.0}));
        assert_eq!(media_duration(&task, Some(&metadata)), Some(EIGHT_HOURS));
        assert_eq!(media_duration(&task, Some(&Map::new())), Some(7200.0));
    }

    #[test]
    fn shift_segment_moves_every_time_onto_the_source() {
        let shifted = shift_segment(
            &object(json!({
                "start_time": "01:05",
                "end_time": "01:40",
                "hook_start_time": "01:10",
                "hook_end_time": null,
                "source_ranges": [[0.0, 45.0]],
                "text": "x"
            })),
            3600.0,
        );
        assert_eq!(shifted["start_time"], "61:05");
        assert_eq!(shifted["end_time"], "61:40");
        assert_eq!(shifted["hook_start_time"], "61:10");
        assert_eq!(shifted["hook_end_time"], Value::Null);
        assert_eq!(shifted["source_ranges"], json!([[3600.0, 3645.0]]));
        assert_eq!(shifted["text"], "x");
    }

    #[test]
    fn numeric_times_stay_numeric_when_shifted() {
        let shifted = shift_segment(&object(json!({"start_time": 10.0, "end_time": 20.0})), 5.0);
        assert_eq!(shifted["start_time"], 15.0);
        assert_eq!(shifted["end_time"], 25.0);
    }

    #[test]
    fn segment_end_uses_last_kept_range() {
        assert_eq!(
            segment_end_seconds(&object(json!({"keep_ranges": [[0, 12.5], [12.5, 30.0]]}))),
            30.0
        );
        assert_eq!(
            segment_end_seconds(&object(json!({"end_time": "00:45"}))),
            45.0
        );
        assert_eq!(segment_end_seconds(&object(json!({}))), 0.0);
    }

    #[test]
    fn clock_parsing_and_formatting() {
        assert_eq!(parse_clock(Some(&json!("01:05"))), Some(65.0));
        assert_eq!(parse_clock(Some(&json!("1:02:03"))), Some(3723.0));
        assert_eq!(parse_clock(Some(&json!(42))), Some(42.0));
        assert_eq!(parse_clock(Some(&json!(null))), None);
        assert_eq!(parse_clock(Some(&json!(true))), None);
        assert_eq!(parse_clock(Some(&json!("1:2:3:4"))), None);
        assert_eq!(seconds_to_mmss(65.0), "01:05");
        assert_eq!(seconds_to_mmss(3723.0), "62:03");
    }

    #[test]
    fn video_too_long_message_offers_a_range() {
        let detail = video_too_long_detail(EIGHT_HOURS, 7200.0, "twitch", false);
        assert_eq!(detail["code"], "VIDEO_TOO_LONG");
        assert_eq!(detail["duration_seconds"], EIGHT_HOURS);
        assert_eq!(detail["max_duration_seconds"], 7200.0);
        assert_eq!(detail["range_allowed"], true);
        assert_eq!(detail["min_range_seconds"], 60);
        assert!(detail["message"]
            .as_str()
            .unwrap()
            .contains("This twitch video is 480.0 minutes long"));
        assert!(detail["message"]
            .as_str()
            .unwrap()
            .contains("Pick a part up to 120 minutes"));
    }

    #[test]
    fn only_highlights_support_a_range() {
        assert!(workflow_supports_range("highlights"));
        assert!(!workflow_supports_range("recap"));
    }

    #[test]
    fn requested_range_key_is_stable() {
        assert_eq!(
            RequestedRange::new(Some(3600.4), Some(9000.0)).key(),
            "3600-9000"
        );
        assert_eq!(RequestedRange::new(None, None).key(), "0-end");
    }
}
