//! Helpers for persisting a clip's mapping back to source-video time ranges.
//!
//! The FX read path (`load_clip_edit_fx`) validates against the `edit_fx`
//! contracts and is ported separately; the write/clear helpers and the
//! range/sidecar logic here are pure JSON and file work.

use serde_json::{json, Map, Value};
use std::fs;
use std::path::{Path, PathBuf};

pub type SourceRange = (f64, f64);

pub const SOURCE_MAP_VERSION: i64 = 1;
pub const MIN_RANGE_SECONDS: f64 = 0.05;

/// Generated filters are a few KB; anything far larger is not a plan we wrote.
pub const MAX_VERTICAL_FILTER_CHARS: usize = 200_000;
/// A stored filter is only replayed when it reads no other file.
const FILTER_FILE_INPUTS: [&str; 5] = ["movie=", "amovie=", "sendcmd", "filename=", "file="];

pub const MAX_LAYOUT_SEGMENTS: usize = 500;
pub const LAYOUT_SEGMENT_KINDS: [&str; 3] = ["pair", "single", "fit"];

/// Keys written only by the FX render path.
pub const FX_SIDECAR_KEYS: [&str; 6] = [
    "edit_style",
    "edit_beats",
    "edit_fx",
    "face_track",
    "fx_level",
    "edit_fx_warp",
];
pub const FX_LEVELS: [&str; 3] = ["full", "safe", "none"];
pub const FACE_TRACK_MAX_FPS: f64 = 6.0;
pub const FACE_TRACK_DECIMALS: i32 = 3;

pub const CROSSFADE_MAX_SECONDS: f64 = 0.15;

#[derive(Debug, thiserror::Error)]
pub enum SidecarError {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error("{0}")]
    Invalid(String),
}

pub type SidecarResult<T> = Result<T, SidecarError>;

/// Sidecar path next to a clip: `clip.mp4` -> `clip.source_map.json`.
pub fn clip_source_map_path(clip_path: &Path) -> PathBuf {
    clip_path.with_extension("source_map.json")
}

/// Drop non-finite/short ranges.
pub fn normalize_source_ranges(ranges: Option<&[SourceRange]>) -> Vec<SourceRange> {
    ranges
        .unwrap_or(&[])
        .iter()
        .copied()
        .filter(|(start, end)| end - start > MIN_RANGE_SECONDS)
        .collect()
}

pub fn total_source_duration(ranges: Option<&[SourceRange]>) -> f64 {
    normalize_source_ranges(ranges)
        .iter()
        .map(|(start, end)| end - start)
        .sum()
}

/// Ranges play in list order and may be non-monotonic, so the bounds are the
/// extremes.
pub fn source_range_bounds(ranges: Option<&[SourceRange]>) -> Option<SourceRange> {
    let normalized = normalize_source_ranges(ranges);
    if normalized.is_empty() {
        return None;
    }
    let start = normalized
        .iter()
        .map(|(start, _)| *start)
        .fold(f64::INFINITY, f64::min);
    let end = normalized
        .iter()
        .map(|(_, end)| *end)
        .fold(f64::NEG_INFINITY, f64::max);
    Some((start, end))
}

fn round_to(value: f64, decimals: i32) -> f64 {
    let factor = 10f64.powi(decimals);
    (value * factor).round() / factor
}

fn read_payload(path: &Path) -> Map<String, Value> {
    fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|value| match value {
            Value::Object(map) => Some(map),
            _ => None,
        })
        .unwrap_or_default()
}

fn payload_with_version(path: &Path) -> Map<String, Value> {
    let mut payload = read_payload(path);
    payload
        .entry("version".to_string())
        .or_insert_with(|| json!(SOURCE_MAP_VERSION));
    payload
}

fn write_payload(path: &Path, payload: &Map<String, Value>) -> SidecarResult<()> {
    fs::write(path, serde_json::to_string(payload)?)?;
    Ok(())
}

fn value_to_f64(value: &Value) -> Option<f64> {
    match value {
        Value::Bool(flag) => Some(if *flag { 1.0 } else { 0.0 }),
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
}

fn value_to_i64(value: &Value) -> Option<i64> {
    match value {
        Value::Bool(flag) => Some(i64::from(*flag)),
        Value::Number(number) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|value| value.trunc() as i64)),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
}

fn py_str(value: &Value) -> String {
    match value {
        Value::Null => "None".to_string(),
        Value::Bool(flag) => {
            if *flag {
                "True".to_string()
            } else {
                "False".to_string()
            }
        }
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// Store the clip's source ranges and (optionally) their output offsets.
pub fn save_clip_source_ranges(
    clip_path: &Path,
    ranges: Option<&[SourceRange]>,
    output_offsets: Option<&[f64]>,
) -> SidecarResult<()> {
    let normalized = normalize_source_ranges(ranges);
    let path = clip_source_map_path(clip_path);
    if normalized.is_empty() {
        if path.exists() {
            fs::remove_file(&path)?;
        }
        return Ok(());
    }

    let mut payload = read_payload(&path);
    payload.insert("version".to_string(), json!(SOURCE_MAP_VERSION));
    payload.insert(
        "source_ranges".to_string(),
        Value::Array(
            normalized
                .iter()
                .map(|(start, end)| json!({"start": round_to(*start, 6), "end": round_to(*end, 6)}))
                .collect(),
        ),
    );

    let offsets: Vec<f64> = match output_offsets {
        Some(offsets) => offsets.to_vec(),
        None => {
            let mut cursor = 0.0;
            let mut offsets = Vec::with_capacity(normalized.len());
            for (start, end) in &normalized {
                offsets.push(cursor);
                cursor += end - start;
            }
            offsets
        }
    };
    payload.insert(
        "output_offsets".to_string(),
        Value::Array(
            offsets
                .iter()
                .map(|value| json!(round_to(*value, 6)))
                .collect(),
        ),
    );
    write_payload(&path, &payload)
}

pub fn load_clip_source_ranges(clip_path: &Path) -> Option<Vec<SourceRange>> {
    let path = clip_source_map_path(clip_path);
    if !path.exists() {
        return None;
    }
    let payload = read_payload(&path);
    let raw_ranges = payload.get("source_ranges")?.as_array()?;

    let parsed: Vec<SourceRange> = raw_ranges
        .iter()
        .filter_map(|item| {
            let item = item.as_object()?;
            let start = item.get("start").and_then(value_to_f64)?;
            let end = item.get("end").and_then(value_to_f64)?;
            Some((start, end))
        })
        .collect();

    let normalized = normalize_source_ranges(Some(&parsed));
    if normalized.is_empty() {
        None
    } else {
        Some(normalized)
    }
}

pub fn copy_clip_source_ranges(source_path: &Path, target_path: &Path) -> SidecarResult<()> {
    let ranges = load_clip_source_ranges(source_path);
    let target_map = clip_source_map_path(target_path);
    let Some(ranges) = ranges else {
        if target_map.exists() {
            fs::remove_file(target_map)?;
        }
        return Ok(());
    };
    let offsets = load_clip_output_offsets(source_path, &ranges);
    save_clip_source_ranges(target_path, Some(&ranges), Some(&offsets))
}

/// Store editor settings alongside the existing source mapping.
pub fn save_clip_caption_settings(
    clip_path: &Path,
    settings: &Map<String, Value>,
) -> SidecarResult<()> {
    let path = clip_source_map_path(clip_path);
    let mut payload = if path.exists() {
        read_payload(&path)
    } else {
        let mut payload = Map::new();
        payload.insert("version".to_string(), json!(SOURCE_MAP_VERSION));
        payload
    };
    payload.insert(
        "caption_settings".to_string(),
        Value::Object(settings.clone()),
    );
    write_payload(&path, &payload)
}

pub fn load_clip_caption_settings(clip_path: &Path) -> Option<Map<String, Value>> {
    let payload = read_payload(&clip_source_map_path(clip_path));
    match payload.get("caption_settings") {
        Some(Value::Object(settings)) => Some(settings.clone()),
        _ => None,
    }
}

/// Store the clip's B-roll placements (clip seconds) next to its source map.
pub fn save_clip_broll(clip_path: &Path, placements: Option<&[Value]>) -> SidecarResult<()> {
    let path = clip_source_map_path(clip_path);
    let has_placements = placements.is_some_and(|placements| !placements.is_empty());
    if !has_placements && !path.exists() {
        return Ok(());
    }
    let mut payload = payload_with_version(&path);
    if has_placements {
        payload.insert(
            "broll".to_string(),
            Value::Array(placements.unwrap_or(&[]).to_vec()),
        );
    } else {
        payload.remove("broll");
    }
    write_payload(&path, &payload)
}

pub fn load_clip_broll(clip_path: &Path) -> Vec<Value> {
    let payload = read_payload(&clip_source_map_path(clip_path));
    let Some(Value::Array(placements)) = payload.get("broll") else {
        return Vec::new();
    };
    placements
        .iter()
        .filter(|placement| {
            placement
                .as_object()
                .is_some_and(|map| map.contains_key("start") && map.contains_key("duration"))
        })
        .cloned()
        .collect()
}

/// Where each kept range starts on the rendered clip timeline.
pub fn output_offsets_for_ranges(ranges: &[SourceRange]) -> Vec<f64> {
    let normalized = normalize_source_ranges(Some(ranges));
    let fade = crossfade_fade_for_ranges(&normalized);
    let mut offsets = Vec::with_capacity(normalized.len());
    let mut cursor = 0.0;
    for (index, (start, end)) in normalized.iter().enumerate() {
        if index > 0 {
            cursor -= fade;
        }
        offsets.push(cursor);
        cursor += end - start;
    }
    offsets
}

/// Crossfade duration the renderer uses, or 0.0 for hard concat.
pub fn crossfade_fade_for_ranges(ranges: &[SourceRange]) -> f64 {
    let normalized = normalize_source_ranges(Some(ranges));
    if normalized.len() < 2 || normalized.len() > 8 {
        return 0.0;
    }
    if normalized.windows(2).any(|pair| pair[1].0 < pair[0].0) {
        return 0.0;
    }
    let min_duration = normalized
        .iter()
        .map(|(start, end)| end - start)
        .fold(f64::INFINITY, f64::min);
    if min_duration < 0.45 {
        return 0.0;
    }
    let fade = CROSSFADE_MAX_SECONDS.min(min_duration * 0.5);
    if fade >= 0.06 {
        fade
    } else {
        0.0
    }
}

/// Actual source contributions on the rendered timeline, including crossfades.
pub fn load_clip_output_offsets(clip_path: &Path, ranges: &[SourceRange]) -> Vec<f64> {
    let normalized = normalize_source_ranges(Some(ranges));
    let payload = read_payload(&clip_source_map_path(clip_path));
    if let Some(Value::Array(values)) = payload.get("output_offsets") {
        if values.len() == normalized.len() {
            let offsets: Option<Vec<f64>> = values.iter().map(value_to_f64).collect();
            if let Some(offsets) = offsets {
                let valid = !offsets.is_empty()
                    && offsets[0].abs() < 1e-6
                    && offsets
                        .iter()
                        .all(|value| value.is_finite() && *value >= 0.0)
                    && (1..offsets.len()).all(|index| {
                        offsets[index] >= offsets[index - 1]
                            && offsets[index]
                                <= offsets[index - 1]
                                    + (normalized[index - 1].1 - normalized[index - 1].0)
                                    + 1e-6
                    });
                if valid {
                    return offsets;
                }
            }
        }
    }
    output_offsets_for_ranges(&normalized)
}

/// Slice ranges against the rendered timeline using explicit output offsets.
pub fn slice_source_timeline(
    ranges: &[SourceRange],
    output_start: f64,
    output_end: f64,
    output_offsets: &[f64],
) -> (Vec<SourceRange>, Vec<f64>) {
    let normalized = normalize_source_ranges(Some(ranges));
    let total = normalized
        .iter()
        .zip(output_offsets.iter())
        .map(|((start, end), offset)| offset + end - start)
        .fold(0.0, f64::max);
    let window_start = output_start.min(total).max(0.0);
    let window_end = output_end.min(total).max(0.0);

    let mut sliced = Vec::new();
    let mut mapped = Vec::new();
    for ((source_start, source_end), offset) in normalized.iter().zip(output_offsets.iter()) {
        let a = window_start.max(*offset);
        let b = window_end.min(offset + source_end - source_start);
        if b - a > MIN_RANGE_SECONDS {
            sliced.push((source_start + a - offset, source_start + b - offset));
            mapped.push(a - window_start);
        }
    }
    (sliced, mapped)
}

/// Slice normalized ranges to an output-timeline window.
pub fn slice_source_ranges(
    ranges: Option<&[SourceRange]>,
    output_start: f64,
    output_end: f64,
) -> Vec<SourceRange> {
    let normalized = normalize_source_ranges(ranges);
    if normalized.is_empty() {
        return Vec::new();
    }

    let total_duration = total_source_duration(Some(&normalized));
    let window_start = output_start.min(total_duration).max(0.0);
    let window_end = output_end.min(total_duration).max(window_start);

    let mut sliced = Vec::new();
    let mut timeline_cursor = 0.0;
    for (source_start, source_end) in &normalized {
        let segment_duration = source_end - source_start;
        let timeline_start = timeline_cursor;
        let timeline_end = timeline_cursor + segment_duration;

        let overlap_start = window_start.max(timeline_start);
        let overlap_end = window_end.min(timeline_end);
        if overlap_end - overlap_start > MIN_RANGE_SECONDS {
            let relative_start = overlap_start - timeline_start;
            let relative_end = overlap_end - timeline_start;
            sliced.push((source_start + relative_start, source_start + relative_end));
        }

        timeline_cursor = timeline_end;
    }

    normalize_source_ranges(Some(&sliced))
}

pub fn trim_source_ranges(
    ranges: Option<&[SourceRange]>,
    start_offset: f64,
    end_offset: f64,
) -> Vec<SourceRange> {
    let total_duration = total_source_duration(ranges);
    slice_source_ranges(
        ranges,
        start_offset.max(0.0),
        total_duration - end_offset.max(0.0),
    )
}

pub fn split_source_ranges(
    ranges: Option<&[SourceRange]>,
    split_time: f64,
) -> (Vec<SourceRange>, Vec<SourceRange>) {
    let total_duration = total_source_duration(ranges);
    let split_point = split_time.min(total_duration).max(0.0);
    (
        slice_source_ranges(ranges, 0.0, split_point),
        slice_source_ranges(ranges, split_point, total_duration),
    )
}

fn layout_segments(raw: Option<&Value>) -> Option<Vec<Value>> {
    let raw = raw?.as_array()?;
    if raw.is_empty() || raw.len() > MAX_LAYOUT_SEGMENTS {
        return None;
    }
    let mut out = Vec::with_capacity(raw.len());
    for item in raw {
        let item = item.as_object()?;
        let kind = item.get("kind")?;
        let kind = py_str(kind);
        if !LAYOUT_SEGMENT_KINDS.contains(&kind.as_str()) {
            return None;
        }
        let start = item.get("start").and_then(value_to_f64)?;
        let end = item.get("end").and_then(value_to_f64)?;
        if !(start.is_finite() && end.is_finite()) || start < 0.0 || end <= start {
            return None;
        }
        out.push(json!({
            "start": round_to(start, 3),
            "end": round_to(end, 3),
            "kind": kind,
        }));
    }
    Some(out)
}

fn layout_band(raw: Option<&Value>) -> Option<[f64; 2]> {
    let raw = raw?.as_array()?;
    if raw.len() != 2 {
        return None;
    }
    let top = value_to_f64(&raw[0])?;
    let bottom = value_to_f64(&raw[1])?;
    if !(top.is_finite() && bottom.is_finite()) || !(0.0 <= top && top < bottom && bottom <= 1.0) {
        return None;
    }
    Some([round_to(top, 4), round_to(bottom, 4)])
}

/// Store the 9:16 plan the clip was rendered with.
pub fn save_clip_vertical_layout(
    clip_path: &Path,
    layout: Option<&Map<String, Value>>,
) -> SidecarResult<()> {
    let path = clip_source_map_path(clip_path);
    let layout = layout.filter(|layout| !layout.is_empty());
    if layout.is_none() && !path.exists() {
        return Ok(());
    }
    let mut payload = payload_with_version(&path);

    match layout {
        None => {
            payload.remove("vertical_layout");
        }
        Some(layout) => {
            let invalid = || SidecarError::Invalid("vertical layout is missing fields".to_string());
            let kind = layout.get("kind").map(py_str).ok_or_else(invalid)?;
            let video_filter = layout.get("video_filter").map(py_str).ok_or_else(invalid)?;
            let mode = layout.get("mode").map(py_str).ok_or_else(invalid)?;
            let width = layout
                .get("width")
                .and_then(value_to_i64)
                .ok_or_else(invalid)?;
            let height = layout
                .get("height")
                .and_then(value_to_i64)
                .ok_or_else(invalid)?;
            let duration = layout
                .get("duration")
                .and_then(value_to_f64)
                .ok_or_else(invalid)?;

            let mut stored = Map::new();
            stored.insert("kind".to_string(), json!(kind));
            stored.insert("video_filter".to_string(), json!(video_filter));
            stored.insert("mode".to_string(), json!(mode));
            stored.insert("width".to_string(), json!(width));
            stored.insert("height".to_string(), json!(height));
            stored.insert("duration".to_string(), json!(round_to(duration, 3)));
            if let Some(segments) = layout_segments(layout.get("segments")) {
                stored.insert("segments".to_string(), Value::Array(segments));
            }
            if let Some([top, bottom]) = layout_band(layout.get("caption_band")) {
                stored.insert("caption_band".to_string(), json!([top, bottom]));
            }
            if let Some(Value::Object(framing)) = layout.get("framing") {
                stored.insert("framing".to_string(), Value::Object(framing.clone()));
            }
            payload.insert("vertical_layout".to_string(), Value::Object(stored));
        }
    }

    write_payload(&path, &payload)
}

/// The stored vertical plan, or `None` when absent or not safe to replay.
pub fn load_clip_vertical_layout(clip_path: &Path) -> Option<Map<String, Value>> {
    let payload = read_payload(&clip_source_map_path(clip_path));
    let layout = payload.get("vertical_layout")?.as_object()?;

    let kind = layout.get("kind").map(py_str)?;
    let video_filter = layout.get("video_filter").map(py_str)?;
    let mode = layout.get("mode").map(py_str)?;
    let width = layout.get("width").and_then(value_to_i64)?;
    let height = layout.get("height").and_then(value_to_i64)?;
    let duration = layout.get("duration").and_then(value_to_f64)?;

    let lowered = video_filter.to_lowercase();
    if !matches!(mode.as_str(), "vf" | "complex")
        || video_filter.is_empty()
        || video_filter.len() > MAX_VERTICAL_FILTER_CHARS
        || FILTER_FILE_INPUTS
            .iter()
            .any(|marker| lowered.contains(marker))
        || width <= 0
        || height <= 0
    {
        return None;
    }

    let mut plan = Map::new();
    plan.insert("kind".to_string(), json!(kind));
    plan.insert("video_filter".to_string(), json!(video_filter));
    plan.insert("mode".to_string(), json!(mode));
    plan.insert("width".to_string(), json!(width));
    plan.insert("height".to_string(), json!(height));
    plan.insert("duration".to_string(), json!(duration));
    if let Some(segments) = layout_segments(layout.get("segments")) {
        plan.insert("segments".to_string(), Value::Array(segments));
    }
    if let Some([top, bottom]) = layout_band(layout.get("caption_band")) {
        plan.insert("caption_band".to_string(), json!([top, bottom]));
    }
    Some(plan)
}

/// Decimate a face track to at most 6 fps and 3 decimals, or drop it.
pub fn compact_face_track(track: Option<&Value>) -> Option<Value> {
    let track = track?.as_object()?;

    let fps_value = track.get("fps").filter(|value| is_truthy(value));
    let mut fps = fps_value
        .and_then(value_to_f64)
        .filter(|fps| fps.is_finite() && *fps > 0.0)?;

    let samples: Vec<Value> = match track.get("samples") {
        Some(Value::Array(samples)) => samples.clone(),
        _ => Vec::new(),
    };
    let mut step = 1usize;
    if fps > FACE_TRACK_MAX_FPS + 1e-9 {
        // ceil, not round: 15 fps must become 5 fps (step 3).
        step = (fps / FACE_TRACK_MAX_FPS - 1e-9).ceil() as usize;
        fps /= step as f64;
    }

    let mut compact = Vec::new();
    for sample in samples.iter().step_by(step) {
        let pair = sample.as_array()?;
        if pair.len() < 2 {
            return None;
        }
        let t = value_to_f64(&pair[0])?;
        let faces = pair[1].as_array()?;
        let mut compact_faces = Vec::with_capacity(faces.len());
        for face in faces {
            let face = face.as_array()?;
            let mut values = Vec::with_capacity(face.len());
            for value in face {
                values.push(json!(round_to(value_to_f64(value)?, FACE_TRACK_DECIMALS)));
            }
            compact_faces.push(Value::Array(values));
        }
        compact.push(json!([round_to(t, FACE_TRACK_DECIMALS), compact_faces]));
    }

    let mut result = track.clone();
    result.insert("fps".to_string(), json!(fps));
    result.insert("samples".to_string(), Value::Array(compact));
    Some(Value::Object(result))
}

fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|value| value != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

/// Record how an FX clip was made. Other sidecar keys are kept.
pub fn save_clip_edit_fx(
    clip_path: &Path,
    style: &Map<String, Value>,
    beats: Option<&Value>,
    plan: &Value,
    face_track: Option<&Value>,
    fx_level: &str,
    applied_warp: &[Value],
) -> SidecarResult<()> {
    if !FX_LEVELS.contains(&fx_level) {
        return Err(SidecarError::Invalid(format!(
            "fx_level must be one of {FX_LEVELS:?}, not {fx_level:?}"
        )));
    }
    let path = clip_source_map_path(clip_path);
    let mut payload = payload_with_version(&path);
    payload.insert("edit_style".to_string(), Value::Object(style.clone()));
    payload.insert("edit_fx".to_string(), plan.clone());
    payload.insert("fx_level".to_string(), json!(fx_level));
    payload.insert(
        "edit_fx_warp".to_string(),
        Value::Array(applied_warp.to_vec()),
    );
    match beats {
        Some(beats) => {
            payload.insert("edit_beats".to_string(), beats.clone());
        }
        None => {
            payload.remove("edit_beats");
        }
    }
    match compact_face_track(face_track) {
        Some(track) => {
            payload.insert("face_track".to_string(), track);
        }
        None => {
            payload.remove("face_track");
        }
    }
    write_payload(&path, &payload)
}

/// Remove the FX keys. Never creates a sidecar.
pub fn clear_clip_edit_fx(clip_path: &Path) -> SidecarResult<()> {
    let path = clip_source_map_path(clip_path);
    if !path.exists() {
        return Ok(());
    }
    let mut payload = read_payload(&path);
    if !FX_SIDECAR_KEYS.iter().any(|key| payload.contains_key(*key)) {
        return Ok(());
    }
    for key in FX_SIDECAR_KEYS {
        payload.remove(key);
    }
    write_payload(&path, &payload)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp_clip(dir: &std::path::Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, b"").unwrap();
        path
    }

    fn payload(clip: &Path) -> Map<String, Value> {
        read_payload(&clip_source_map_path(clip))
    }

    #[test]
    fn trim_source_ranges_preserves_non_contiguous_mapping() {
        let trimmed = trim_source_ranges(Some(&[(10.0, 11.0), (13.0, 15.0)]), 1.0, 0.0);
        assert_eq!(trimmed, vec![(13.0, 15.0)]);
    }

    #[test]
    fn split_source_ranges_preserves_non_contiguous_mapping() {
        let (first, second) = split_source_ranges(Some(&[(10.0, 11.0), (13.0, 15.0)]), 1.0);
        assert_eq!(first, vec![(10.0, 11.0)]);
        assert_eq!(second, vec![(13.0, 15.0)]);
    }

    #[test]
    fn save_and_load_clip_source_ranges() {
        let dir = tempfile::tempdir().unwrap();
        let clip = temp_clip(dir.path(), "clip.mp4");
        save_clip_source_ranges(&clip, Some(&[(10.0, 11.0), (13.0, 15.0)]), None).unwrap();
        assert_eq!(
            load_clip_source_ranges(&clip),
            Some(vec![(10.0, 11.0), (13.0, 15.0)])
        );
        let stored = payload(&clip);
        assert_eq!(stored["output_offsets"], json!([0.0, 1.0]));
    }

    #[test]
    fn empty_ranges_remove_the_sidecar() {
        let dir = tempfile::tempdir().unwrap();
        let clip = temp_clip(dir.path(), "clip.mp4");
        save_clip_source_ranges(&clip, Some(&[(10.0, 11.0)]), None).unwrap();
        assert!(clip_source_map_path(&clip).exists());
        save_clip_source_ranges(&clip, None, None).unwrap();
        assert!(!clip_source_map_path(&clip).exists());
        assert_eq!(load_clip_source_ranges(&clip), None);
    }

    #[test]
    fn short_ranges_are_dropped() {
        assert_eq!(
            normalize_source_ranges(Some(&[(1.0, 1.01), (2.0, 3.0)])),
            vec![(2.0, 3.0)]
        );
        assert_eq!(source_range_bounds(Some(&[(1.0, 1.01)])), None);
        assert_eq!(
            source_range_bounds(Some(&[(5.0, 6.0), (1.0, 3.0)])),
            Some((1.0, 6.0))
        );
    }

    #[test]
    fn caption_settings_are_stored_alongside_ranges() {
        let dir = tempfile::tempdir().unwrap();
        let clip = temp_clip(dir.path(), "clip.mp4");
        save_clip_source_ranges(&clip, Some(&[(10.0, 16.0)]), None).unwrap();
        save_clip_caption_settings(&clip, json!({"font_size": 30}).as_object().unwrap()).unwrap();
        assert_eq!(
            load_clip_caption_settings(&clip).unwrap()["font_size"],
            json!(30)
        );
        assert_eq!(load_clip_source_ranges(&clip), Some(vec![(10.0, 16.0)]));
    }

    #[test]
    fn broll_round_trips_and_requires_timing_keys() {
        let dir = tempfile::tempdir().unwrap();
        let clip = temp_clip(dir.path(), "clip.mp4");
        let placements = vec![json!({"start": 1.0, "duration": 2.0, "footage": {"id": 1}})];
        save_clip_broll(&clip, Some(&placements)).unwrap();
        assert_eq!(load_clip_broll(&clip), placements);
        save_clip_broll(&clip, Some(&[json!({"start": 1.0})])).unwrap();
        assert!(load_clip_broll(&clip).is_empty());
        save_clip_broll(&clip, None).unwrap();
        assert!(!payload(&clip).contains_key("broll"));
    }

    #[test]
    fn vertical_layout_round_trips_valid_plans() {
        let dir = tempfile::tempdir().unwrap();
        let clip = temp_clip(dir.path(), "clip.mp4");
        let layout = json!({
            "kind": "crop",
            "video_filter": "crop=1:1",
            "mode": "vf",
            "width": 1080,
            "height": 1920,
            "duration": 6.0,
            "segments": [
                {"start": 0.0, "end": 1.5, "kind": "pair"},
                {"start": 1.5, "end": 3.0, "kind": "single"}
            ],
            "caption_band": [0.1, 0.4]
        });
        save_clip_vertical_layout(&clip, layout.as_object()).unwrap();
        let loaded = load_clip_vertical_layout(&clip).unwrap();
        assert_eq!(loaded["kind"], json!("crop"));
        assert_eq!(loaded["width"], json!(1080));
        assert_eq!(loaded["segments"].as_array().unwrap().len(), 2);
        assert_eq!(loaded["caption_band"], json!([0.1, 0.4]));
    }

    #[test]
    fn vertical_layout_rejects_unsafe_filters() {
        let dir = tempfile::tempdir().unwrap();
        let clip = temp_clip(dir.path(), "clip.mp4");
        let unsafe_layout = json!({
            "kind": "crop",
            "video_filter": "movie=/etc/passwd",
            "mode": "vf",
            "width": 1080,
            "height": 1920,
            "duration": 6.0
        });
        save_clip_vertical_layout(&clip, unsafe_layout.as_object()).unwrap();
        assert!(load_clip_vertical_layout(&clip).is_none());

        let bad_mode = json!({
            "kind": "crop",
            "video_filter": "crop=1:1",
            "mode": "something",
            "width": 1080,
            "height": 1920,
            "duration": 6.0
        });
        save_clip_vertical_layout(&clip, bad_mode.as_object()).unwrap();
        assert!(load_clip_vertical_layout(&clip).is_none());
    }

    #[test]
    fn output_offsets_fall_back_to_the_crossfade_timeline() {
        let dir = tempfile::tempdir().unwrap();
        let clip = temp_clip(dir.path(), "clip.mp4");
        // No stored offsets yet: the renderer timeline is recomputed.
        assert_eq!(load_clip_output_offsets(&clip, &[(10.0, 16.0)]), vec![0.0]);

        // A stored but invalid list is ignored.
        let mut stored = Map::new();
        stored.insert("output_offsets".to_string(), json!([5.0]));
        write_payload(&clip_source_map_path(&clip), &stored).unwrap();
        assert_eq!(load_clip_output_offsets(&clip, &[(10.0, 16.0)]), vec![0.0]);
    }

    #[test]
    fn crossfade_shortens_multi_range_offsets() {
        assert_eq!(crossfade_fade_for_ranges(&[(0.0, 2.0)]), 0.0);
        let offsets = output_offsets_for_ranges(&[(0.0, 2.0), (3.0, 5.0)]);
        assert_eq!(offsets.len(), 2);
        assert!(offsets[1] < 2.0);
    }

    #[test]
    fn slice_source_timeline_maps_back_to_source_seconds() {
        let (sliced, mapped) =
            slice_source_timeline(&[(10.0, 11.0), (13.0, 15.0)], 0.5, 2.5, &[0.0, 1.0]);
        assert_eq!(sliced, vec![(10.5, 11.0), (13.0, 14.5)]);
        assert_eq!(mapped, vec![0.0, 0.5]);
    }

    #[test]
    fn face_track_is_decimated_to_at_most_six_fps() {
        for (fps, expected_fps, kept) in [
            (30.0, 6.0, 12),
            (15.0, 5.0, 20),
            (12.0, 6.0, 30),
            (6.0, 6.0, 60),
        ] {
            let track = json!({
                "version": 1,
                "space": "picture",
                "fps": fps,
                "samples": (0..60).map(|i| json!([
                    i as f64 / fps,
                    [[0.4, 0.3, 0.2, 0.2, 0.9]]
                ])).collect::<Vec<_>>()
            });
            let compact = compact_face_track(Some(&track)).unwrap();
            assert_eq!(compact["fps"], json!(expected_fps));
            assert_eq!(compact["samples"].as_array().unwrap().len(), kept);
        }
    }

    #[test]
    fn malformed_face_track_is_dropped() {
        let track = json!({"fps": 6, "samples": [[0.0, [["x"]]]]});
        assert!(compact_face_track(Some(&track)).is_none());
    }

    #[test]
    fn edit_fx_save_and_clear_keep_other_keys() {
        let dir = tempfile::tempdir().unwrap();
        let clip = temp_clip(dir.path(), "clip.mp4");
        save_clip_source_ranges(&clip, Some(&[(10.0, 16.0)]), None).unwrap();
        save_clip_caption_settings(&clip, json!({"font_size": 30}).as_object().unwrap()).unwrap();
        save_clip_broll(
            &clip,
            Some(&[json!({"start": 1.0, "duration": 2.0, "footage": {"id": 1}})]),
        )
        .unwrap();
        save_clip_vertical_layout(
            &clip,
            json!({"kind": "crop", "video_filter": "crop=1:1", "mode": "vf", "width": 1, "height": 1, "duration": 6})
                .as_object(),
        )
        .unwrap();

        let style = json!({"intensity": "bold"}).as_object().unwrap().clone();
        let track = json!({
            "version": 1,
            "space": "picture",
            "fps": 30,
            "samples": (0..60).map(|i| json!([i as f64 / 30.0, [[0.412345, 0.3, 0.2, 0.2, 0.987654]]])).collect::<Vec<_>>()
        });
        save_clip_edit_fx(
            &clip,
            &style,
            Some(&json!({"words_hash": "abc", "beats": []})),
            &json!({"template": "slam"}),
            Some(&track),
            "full",
            &[json!({"e0": 0, "e1": 1})],
        )
        .unwrap();

        let data = payload(&clip);
        for key in FX_SIDECAR_KEYS {
            assert!(data.contains_key(key), "missing {key}");
        }
        assert_eq!(data["face_track"]["fps"], json!(6.0));
        assert_eq!(data["face_track"]["samples"].as_array().unwrap().len(), 12);
        assert_eq!(
            data["face_track"]["samples"][1][1][0],
            json!([0.412, 0.3, 0.2, 0.2, 0.988])
        );
        assert_eq!(load_clip_source_ranges(&clip), Some(vec![(10.0, 16.0)]));
        assert!(!load_clip_broll(&clip).is_empty());

        // A resave with no beats/track removes the stale ones.
        save_clip_edit_fx(
            &clip,
            &style,
            None,
            &json!({"template": "slam"}),
            None,
            "safe",
            &[],
        )
        .unwrap();
        let data = payload(&clip);
        assert!(!data.contains_key("edit_beats"));
        assert!(!data.contains_key("face_track"));

        clear_clip_edit_fx(&clip).unwrap();
        let data = payload(&clip);
        for key in FX_SIDECAR_KEYS {
            assert!(!data.contains_key(key), "still has {key}");
        }
        assert!(data.contains_key("source_ranges"));
        assert!(data.contains_key("caption_settings"));
        assert!(data.contains_key("broll"));
        assert!(data.contains_key("vertical_layout"));
    }

    #[test]
    fn clear_never_creates_a_sidecar() {
        let dir = tempfile::tempdir().unwrap();
        let clip = dir.path().join("missing.mp4");
        clear_clip_edit_fx(&clip).unwrap();
        assert!(!clip_source_map_path(&clip).exists());
    }

    #[test]
    fn bad_fx_level_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let clip = temp_clip(dir.path(), "clip.mp4");
        let error = save_clip_edit_fx(&clip, &Map::new(), None, &json!({}), None, "extreme", &[])
            .unwrap_err();
        assert!(matches!(error, SidecarError::Invalid(_)));
    }
}
