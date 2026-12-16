//! B-roll planning helpers ported from `backend/src/broll.py`.
//!
//! This slice covers the pure parts: choosing a rendition from a provider's
//! result, judging whether footage fits a cue, planning cutaway times, and
//! converting between stored placements and editor clips. The Pexels client,
//! download cache and ffprobe validation arrive with the network/media layers.

use regex::Regex;
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashSet};
use std::sync::LazyLock;

/// Cutaway placement. The opening seconds stay on the speaker (and the hook
/// title), and the clip ends on the speaker too.
pub const EARLIEST_START_SECONDS: f64 = 3.0;
pub const END_GUARD_SECONDS: f64 = 1.0;
pub const MIN_CUE_SECONDS: f64 = 1.5;
pub const MAX_CUE_SECONDS: f64 = 4.0;
pub const MIN_GAP_SECONDS: f64 = 2.0;
pub const MAX_COVERAGE: f64 = 0.4;
pub const SECONDS_PER_CUE: f64 = 12.0;
pub const MAX_CUES_PER_CLIP: usize = 4;
pub const WORD_SNAP_SECONDS: f64 = 1.0;
/// Spoken words around a cutaway that its footage is judged against.
pub const CONTEXT_BEFORE_SECONDS: f64 = 5.0;
pub const CONTEXT_AFTER_SECONDS: f64 = 2.0;

/// Editor cutaway limits, mirrored from `editor_document` until that module is
/// ported.
pub const BROLL_MIN_SECONDS: f64 = 0.2;
pub const BROLL_CONTINUATION_MIN_SECONDS: f64 = 0.04;
pub const TIME_EPSILON: f64 = 1e-9;

const PEXELS_CDN_PREFIX: &str = "https://videos.pexels.com/";

static TOKEN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[a-z0-9]+").expect("valid token regex"));
static VIDEO_SLUG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"/video/([^/?#]+)").expect("valid Pexels video regex"));
static SLUG_NUMBER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"-?[0-9]+$").expect("valid Pexels id regex"));

/// A cue as the planning model returns it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BrollCue {
    pub start: f64,
    pub duration: f64,
    pub query: String,
    pub fallback_query: String,
}

// --------------------------------------------------------------------------
// Pexels result choice
// --------------------------------------------------------------------------

fn json_f64(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
}

fn json_i64(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|value| value as i64)),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
}

fn field_f64(value: &Value, key: &str) -> Option<f64> {
    value.get(key).and_then(json_f64)
}

/// `float(value or 0)`: a missing or null field reads as zero.
fn optional_f64(value: &Value, key: &str) -> Option<f64> {
    match value.get(key) {
        None | Some(Value::Null) => Some(0.0),
        Some(field) => json_f64(field),
    }
}

fn string_value(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn text_field(value: &Value, key: &str) -> String {
    value.get(key).map(string_value).unwrap_or_default()
}

fn truncate_chars(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

fn round_to(value: f64, decimals: i32) -> f64 {
    let factor = 10f64.powi(decimals);
    (value * factor).round_ties_even() / factor
}

/// Whether a rendition's real dimensions fit the requested orientation.
pub fn matches_orientation(width: i64, height: i64, orientation: &str) -> bool {
    match orientation {
        "portrait" => height > width,
        "landscape" => width > height,
        _ => true,
    }
}

struct VideoFile {
    width: i64,
    height: i64,
    link: String,
}

fn video_files(video: &Value) -> Vec<VideoFile> {
    let mut files = Vec::new();
    let Some(items) = video.get("video_files").and_then(Value::as_array) else {
        return files;
    };
    for item in items {
        let Some(link) = item
            .get("link")
            .map(string_value)
            .filter(|link| !link.is_empty())
        else {
            continue;
        };
        let width = item.get("width").and_then(json_i64).unwrap_or(0);
        let height = item.get("height").and_then(json_i64).unwrap_or(0);
        if width <= 0 || height <= 0 {
            continue;
        }
        let file_type_ok = match item.get("file_type") {
            None | Some(Value::Null) => true,
            Some(Value::String(file_type)) => file_type == "video/mp4",
            Some(_) => false,
        };
        if !file_type_ok {
            continue;
        }
        files.push(VideoFile {
            width,
            height,
            link,
        });
    }
    files
}

/// The smallest MP4 rendition that still covers the output resolution.
///
/// The provider's `quality` label is unreliable, so this goes by the real
/// dimensions. Falls back to the largest rendition when none is big enough.
pub fn pick_video_file(video: &Value, target_short_side: i64, orientation: &str) -> Option<Value> {
    let files = video_files(video);
    let oriented: Vec<&VideoFile> = files
        .iter()
        .filter(|file| matches_orientation(file.width, file.height, orientation))
        .collect();
    let candidates = if oriented.is_empty() {
        files.iter().collect::<Vec<_>>()
    } else {
        oriented
    };
    if candidates.is_empty() {
        return None;
    }

    let large_enough: Vec<&&VideoFile> = candidates
        .iter()
        .filter(|file| file.width.min(file.height) >= target_short_side)
        .collect();
    let chosen = if large_enough.is_empty() {
        let mut best: Option<&VideoFile> = None;
        for file in candidates {
            if best.is_none_or(|current| file.width * file.height > current.width * current.height)
            {
                best = Some(file);
            }
        }
        best?
    } else {
        let mut best: Option<&VideoFile> = None;
        for file in large_enough {
            if best.is_none_or(|current| file.width * file.height < current.width * current.height)
            {
                best = Some(file);
            }
        }
        best?
    };

    Some(json!({
        "link": chosen.link,
        "width": chosen.width,
        "height": chosen.height,
    }))
}

// --------------------------------------------------------------------------
// Relevance and tone
// --------------------------------------------------------------------------

/// Footage whose description carries one of these themes is used only when the
/// spoken context is about the same theme. Terms ending in `*` match any word
/// they start.
const SENSITIVE_THEMES: &[(&str, &[&str])] = &[
    (
        "distress",
        &[
            "depress*",
            "anxi*",
            "lonel*",
            "grief",
            "griev*",
            "cry",
            "cries",
            "crying",
            "tears",
            "sad",
            "sadness",
            "sorrow*",
            "despair*",
            "stress",
            "stressed",
            "upset",
            "panic*",
            "suicid*",
            "frustrat*",
            "heartbr*",
            "mourn*",
        ],
    ),
    (
        "medical",
        &[
            "pill",
            "pills",
            "medic*",
            "drug*",
            "hospital",
            "hospitals",
            "hospitalized",
            "patient",
            "patients",
            "syringe*",
            "inject*",
            "surgery",
            "surgical",
            "sick*",
            "illness",
            "disease*",
            "overdos*",
            "ambulance*",
            "injur*",
            "wound*",
            "therapist*",
            "psychiatr*",
        ],
    ),
    (
        "substances",
        &[
            "alcohol*",
            "drunk*",
            "cigarett*",
            "smoking",
            "vape",
            "vaping",
            "cocaine",
            "heroin",
            "marijuana",
            "cannabis",
            "addict*",
            "hangover*",
        ],
    ),
    (
        "violence",
        &[
            "violen*",
            "blood*",
            "gun",
            "guns",
            "weapon*",
            "knife",
            "knives",
            "assault*",
            "abus*",
            "murder*",
            "kill*",
            "crime*",
            "criminal*",
            "arrest*",
            "prison*",
            "explosion*",
            "war",
            "fighting",
        ],
    ),
    (
        "death",
        &[
            "death", "dead", "die", "dying", "funeral*", "coffin*", "grave", "graves", "cemetery",
            "corpse*",
        ],
    ),
    ("accident", &["accident*", "crash*", "disaster*", "wreck*"]),
    (
        "adult",
        &["sexy", "lingerie", "naked", "nude", "erotic*", "seductive*"],
    ),
];

/// Words that say nothing about what footage shows, so sharing one is no match.
const GENERIC_WORDS: &[&str] = &[
    "a",
    "an",
    "and",
    "are",
    "as",
    "at",
    "be",
    "by",
    "for",
    "from",
    "in",
    "into",
    "is",
    "it",
    "its",
    "of",
    "on",
    "or",
    "over",
    "the",
    "this",
    "to",
    "under",
    "up",
    "with",
    "while",
    "near",
    "off",
    "out",
    "close",
    "shot",
    "view",
    "video",
    "footage",
    "stock",
    "clip",
    "scene",
    "background",
    "person",
    "people",
    "man",
    "men",
    "woman",
    "women",
    "guy",
    "girl",
    "boy",
    "someone",
    "wearing",
    "holding",
    "using",
    "doing",
    "looking",
];

/// Second halves of compounds that still show their first word (`bed` -> `bedroom`).
const COMPOUND_TAILS: &[&str] = &["room", "time", "side", "light", "shine", "rise", "set"];

fn tokens(text: &str) -> Vec<String> {
    TOKEN_RE
        .find_iter(&text.to_lowercase())
        .map(|found| found.as_str().to_string())
        .collect()
}

fn content_words(text: &str) -> BTreeSet<String> {
    let mut words = BTreeSet::new();
    for mut token in tokens(text) {
        if GENERIC_WORDS.contains(&token.as_str()) || token.chars().all(|ch| ch.is_ascii_digit()) {
            continue;
        }
        for suffix in ["ing", "ed", "s", "y"] {
            if let Some(stem) = token.strip_suffix(suffix) {
                if stem.len() >= 3 {
                    token = stem.to_string();
                    break;
                }
            }
        }
        words.insert(token);
    }
    words
}

fn same_word(first: &str, second: &str) -> bool {
    if first == second {
        return true;
    }
    let (short, long) = if first.len() <= second.len() {
        (first, second)
    } else {
        (second, first)
    };
    if short.len() < 3 || !long.starts_with(short) {
        return false;
    }
    let tail = &long[short.len()..];
    (short.len() >= 4 && tail.len() <= 2) || COMPOUND_TAILS.contains(&tail)
}

/// What a stock result shows: its title/alt/tags, else the slug of its page URL.
///
/// Pexels page URLs read like
/// `/video/a-depressed-woman-lying-on-bed-with-pills-7279741/`.
pub fn footage_description(video: &Value) -> String {
    let mut parts: Vec<String> = ["title", "alt", "description"]
        .iter()
        .map(|key| text_field(video, key))
        .collect();
    if let Some(tags) = video.get("tags").and_then(Value::as_array) {
        for tag in tags {
            let text = if tag.is_object() {
                tag.get("name").map(string_value).unwrap_or_default()
            } else {
                string_value(tag)
            };
            if !text.is_empty() {
                parts.push(text);
            }
        }
    }
    if let Some(url) = video.get("url") {
        if let Some(captures) = VIDEO_SLUG_RE.captures(&string_value(url)) {
            let slug = SLUG_NUMBER_RE.replace(&captures[1], "");
            parts.push(slug.replace('-', " "));
        }
    }
    parts
        .into_iter()
        .filter(|part| !part.trim().is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The sensitive themes a piece of text mentions.
pub fn sensitive_themes(text: &str) -> BTreeSet<String> {
    let tokens = tokens(text);
    let mut themes = BTreeSet::new();
    for (theme, terms) in SENSITIVE_THEMES {
        for term in *terms {
            let hit = if let Some(prefix) = term.strip_suffix('*') {
                tokens.iter().any(|token| token.starts_with(prefix))
            } else {
                tokens.iter().any(|token| token == term)
            };
            if hit {
                themes.insert((*theme).to_string());
                break;
            }
        }
    }
    themes
}

/// How many of the query's descriptive words the footage's description shares.
pub fn footage_relevance(video: &Value, query: &str) -> usize {
    let described = content_words(&footage_description(video));
    content_words(query)
        .iter()
        .filter(|word| {
            described
                .iter()
                .any(|candidate| same_word(word.as_str(), candidate.as_str()))
        })
        .count()
}

/// Why a stock result does not fit the cue, or `None` when it does.
///
/// Footage is rejected when its description brings a sensitive theme that
/// neither the query nor the spoken context is about, or when it is described
/// and shares no descriptive word with the query. Results without a
/// description cannot be judged and are allowed.
pub fn footage_mismatch(video: &Value, query: &str, context: &str) -> Option<String> {
    let description = footage_description(video);
    if description.is_empty() {
        return None;
    }
    let wanted_themes = sensitive_themes(&format!("{query} {context}"));
    let unwanted: Vec<String> = sensitive_themes(&description)
        .into_iter()
        .filter(|theme| !wanted_themes.contains(theme))
        .collect();
    if !unwanted.is_empty() {
        return Some(format!("implies {}", unwanted.join(", ")));
    }
    let described = content_words(&description);
    let wanted = content_words(query);
    if !described.is_empty()
        && !wanted.is_empty()
        && !wanted.iter().any(|word| {
            described
                .iter()
                .any(|candidate| same_word(word.as_str(), candidate.as_str()))
        })
    {
        return Some("off-topic".to_string());
    }
    None
}

/// The most on-topic result that is long enough, oriented right and unused.
///
/// With a `query`, results whose description is off-topic or carries a tone the
/// spoken `context` does not are skipped, and the one sharing the most words
/// with the query wins; ties keep the provider's order.
pub fn choose_video(
    videos: &[Value],
    min_duration: f64,
    orientation: &str,
    used_ids: &HashSet<i64>,
    query: &str,
    context: &str,
) -> Option<Value> {
    let mut best: Option<&Value> = None;
    let mut best_score: i64 = -1;
    for video in videos {
        if video
            .get("id")
            .and_then(json_i64)
            .is_some_and(|id| used_ids.contains(&id))
        {
            continue;
        }
        let duration = field_f64(video, "duration").unwrap_or(0.0);
        let width = video.get("width").and_then(json_i64).unwrap_or(0);
        let height = video.get("height").and_then(json_i64).unwrap_or(0);
        if duration < min_duration {
            continue;
        }
        if width != 0 && height != 0 && !matches_orientation(width, height, orientation) {
            continue;
        }
        if query.is_empty() {
            return Some(video.clone());
        }
        if footage_mismatch(video, query, context).is_some() {
            continue;
        }
        let score = footage_relevance(video, query) as i64;
        if score > best_score {
            best = Some(video);
            best_score = score;
        }
    }
    best.cloned()
}

// --------------------------------------------------------------------------
// Planning
// --------------------------------------------------------------------------

pub fn max_cues_for_duration(clip_duration: f64) -> usize {
    let wanted = (clip_duration / SECONDS_PER_CUE).round_ties_even() as i64;
    wanted.clamp(1, MAX_CUES_PER_CLIP as i64) as usize
}

/// Clip transcript as short phrases, each prefixed with its start second.
pub fn timed_lines_from_words(words: &[Value], max_words: usize) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut current: Vec<String> = Vec::new();
    let mut line_start = 0.0;
    let mut previous_end: Option<f64> = None;
    for word in words {
        let text = text_field(word, "text").trim().to_string();
        if text.is_empty() {
            continue;
        }
        let start = field_f64(word, "start").unwrap_or(0.0);
        let breaks = !current.is_empty()
            && (current.len() >= max_words
                || previous_end.is_some_and(|end| start - end > 0.6)
                || current
                    .last()
                    .is_some_and(|last| matches!(last.chars().last(), Some('.' | '?' | '!'))));
        if breaks {
            lines.push(format!("[{line_start:.1}] {}", current.join(" ")));
            current.clear();
        }
        if current.is_empty() {
            line_start = start.max(0.0);
        }
        current.push(text);
        previous_end = Some(field_f64(word, "end").unwrap_or(start));
    }
    if !current.is_empty() {
        lines.push(format!("[{line_start:.1}] {}", current.join(" ")));
    }
    lines.join("\n")
}

fn normalize_query(value: &str) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(80)
        .collect()
}

struct CueCandidate {
    start: f64,
    duration: f64,
    query: String,
    fallback_query: String,
}

/// Validate the model's cues against the clip: snap, clamp, space, cap.
pub fn select_cues(
    cues: &[BrollCue],
    words: &[Value],
    clip_duration: f64,
    max_cues: usize,
) -> Vec<Value> {
    let mut word_starts: Vec<f64> = words
        .iter()
        .filter_map(|word| word.get("start").and_then(json_f64))
        .collect();
    word_starts.sort_by(|first, second| first.total_cmp(second));
    let latest_end = clip_duration - END_GUARD_SECONDS;

    let mut candidates: Vec<CueCandidate> = Vec::new();
    for cue in cues {
        let query = normalize_query(&cue.query);
        if query.is_empty() || !cue.start.is_finite() || !cue.duration.is_finite() {
            continue;
        }
        let mut start = cue.start;
        // Land on the spoken word the model pointed at, a beat before it.
        let nearest = word_starts
            .iter()
            .copied()
            .min_by(|first, second| (*first - start).abs().total_cmp(&(*second - start).abs()));
        if let Some(nearest) =
            nearest.filter(|nearest| (nearest - start).abs() <= WORD_SNAP_SECONDS)
        {
            start = nearest - 0.1;
        }
        start = start.max(EARLIEST_START_SECONDS);
        let duration = cue.duration.clamp(MIN_CUE_SECONDS, MAX_CUE_SECONDS);
        let end = (start + duration).min(latest_end);
        if end - start < MIN_CUE_SECONDS {
            continue;
        }
        candidates.push(CueCandidate {
            start: round_to(start, 3),
            duration: round_to(end - start, 3),
            query,
            fallback_query: normalize_query(&cue.fallback_query),
        });
    }

    candidates.sort_by(|first, second| first.start.total_cmp(&second.start));
    let mut selected: Vec<CueCandidate> = Vec::new();
    let mut covered = 0.0;
    for candidate in candidates {
        if selected.len() >= max_cues {
            break;
        }
        if let Some(previous) = selected.last() {
            if candidate.start < previous.start + previous.duration + MIN_GAP_SECONDS {
                continue;
            }
        }
        if covered + candidate.duration > clip_duration * MAX_COVERAGE {
            continue;
        }
        covered += candidate.duration;
        selected.push(candidate);
    }

    selected
        .into_iter()
        .map(|cue| {
            json!({
                "start": cue.start,
                "duration": cue.duration,
                "query": cue.query,
                "fallback_query": cue.fallback_query,
            })
        })
        .collect()
}

/// What the speaker says around a cutaway, for judging its footage.
pub fn cue_context(words: &[Value], start: f64, duration: f64) -> String {
    let first = start - CONTEXT_BEFORE_SECONDS;
    let last = start + duration + CONTEXT_AFTER_SECONDS;
    words
        .iter()
        .filter(|word| {
            word.get("start")
                .and_then(json_f64)
                .is_some_and(|at| first <= at && at <= last)
        })
        .map(|word| text_field(word, "text").trim().to_string())
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Placements for a cut of the clip that starts `offset` seconds in.
///
/// Cutaways that end up mostly outside the new clip are dropped; the rest are
/// clipped to it. A cutaway cut at its head resumes its footage where the cut
/// falls (`footage_offset`) instead of replaying it from the start.
pub fn shift_broll_placements(
    placements: Option<&[Value]>,
    offset: f64,
    duration: f64,
) -> Vec<Value> {
    let mut shifted = Vec::new();
    for placement in placements.unwrap_or(&[]) {
        let Some(start) = field_f64(placement, "start") else {
            continue;
        };
        let Some(placement_duration) = field_f64(placement, "duration") else {
            continue;
        };
        let Some(existing_offset) = optional_f64(placement, "footage_offset") else {
            continue;
        };
        let raw_start = start - offset;
        let raw_end = raw_start + placement_duration;
        let footage_offset = existing_offset + (-raw_start).max(0.0);
        let start = raw_start.max(0.0);
        let end = raw_end.min(duration);
        if end - start < MIN_CUE_SECONDS {
            continue;
        }
        let mut moved = placement.clone();
        let Some(object) = moved.as_object_mut() else {
            continue;
        };
        object.insert("start".to_string(), json!(round_to(start, 3)));
        object.insert("duration".to_string(), json!(round_to(end - start, 3)));
        if footage_offset > 0.0 {
            object.insert(
                "footage_offset".to_string(),
                json!(round_to(footage_offset, 3)),
            );
        }
        shifted.push(moved);
    }
    shifted
}

// --------------------------------------------------------------------------
// Editor: search, lookup and conversion between placements and editor clips
// --------------------------------------------------------------------------

/// Editor footage (`BRollFootage` fields) for a Pexels video, or `None`.
pub fn footage_from_video(
    video: &Value,
    target_short_side: i64,
    orientation: &str,
) -> Option<Value> {
    let chosen = pick_video_file(video, target_short_side, orientation)?;
    let link = chosen.get("link").map(string_value)?;
    if !link.starts_with(PEXELS_CDN_PREFIX) {
        return None;
    }
    let duration = field_f64(video, "duration").unwrap_or(0.0);
    if duration <= 0.0 {
        return None;
    }
    let user_name = video
        .get("user")
        .and_then(Value::as_object)
        .and_then(|user| user.get("name"))
        .map(string_value)
        .unwrap_or_default();
    Some(json!({
        "provider": "pexels",
        "id": video.get("id").and_then(json_i64)?,
        "width": chosen.get("width").and_then(json_i64)?,
        "height": chosen.get("height").and_then(json_i64)?,
        "duration": duration,
        "fileUrl": link,
        "pageUrl": truncate_chars(&text_field(video, "url"), 500),
        "thumbnail": truncate_chars(&text_field(video, "image"), 500),
        "credit": truncate_chars(&user_name, 200),
    }))
}

/// An editor B-roll clip from a generated clip's stored placement.
///
/// The editor's clean clip is rendered from the same ranges as the generated
/// clip, so placement seconds are already on its timeline.
pub fn placement_to_editor_clip(
    placement: &Value,
    index: usize,
    clip_duration: f64,
) -> Option<Value> {
    let start = field_f64(placement, "start")?.max(0.0);
    let end = (start + field_f64(placement, "duration")?).min(clip_duration);
    let offset = optional_f64(placement, "footage_offset")?;
    let file_url = text_field(placement, "file_url");
    let footage_duration = optional_f64(placement, "footage_duration")?;
    let duration = if footage_duration != 0.0 {
        footage_duration
    } else {
        offset + end - start
    };
    let fade_in = placement
        .get("fade_in")
        .is_none_or(|value| value != &Value::Bool(false));
    let fade_out = placement
        .get("fade_out")
        .is_none_or(|value| value != &Value::Bool(false));
    let minimum = if fade_in && fade_out {
        BROLL_MIN_SECONDS
    } else {
        BROLL_CONTINUATION_MIN_SECONDS
    };
    if end - start < minimum - TIME_EPSILON || !file_url.starts_with(PEXELS_CDN_PREFIX) {
        return None;
    }
    let pexels_id = placement.get("pexels_id").and_then(json_i64)?;
    Some(json!({
        "id": format!("broll-{index}-{pexels_id}"),
        "start": round_to(start, 3),
        "end": round_to(end, 3),
        "offset": round_to(offset, 3),
        "query": truncate_chars(&text_field(placement, "query"), 120),
        "fadeIn": fade_in,
        "fadeOut": fade_out,
        "fadeDuration": placement.get("fade_duration").cloned().unwrap_or(Value::Null),
        "footage": {
            "provider": "pexels",
            "id": pexels_id,
            "width": placement.get("width").and_then(json_i64)?,
            "height": placement.get("height").and_then(json_i64)?,
            "duration": round_to(duration, 3),
            "fileUrl": file_url,
            "pageUrl": truncate_chars(&text_field(placement, "pexels_url"), 500),
            "thumbnail": truncate_chars(&text_field(placement, "thumbnail"), 500),
            "credit": truncate_chars(&text_field(placement, "credit"), 200),
        },
    }))
}

/// A clip placement (sidecar format) for a rendered editor B-roll piece.
pub fn editor_piece_to_placement(piece: &Value) -> Option<Value> {
    let footage = piece.get("footage")?;
    let file_url = footage.get("fileUrl").cloned()?;
    let footage_duration = footage.get("duration").and_then(json_f64)?;
    Some(json!({
        "start": round_to(field_f64(piece, "start")?, 3),
        "duration": round_to(field_f64(piece, "duration")?, 3),
        "footage_offset": round_to(optional_f64(piece, "offset")?, 3),
        "query": text_field(piece, "query"),
        "provider": "pexels",
        "pexels_id": footage.get("id").and_then(json_i64)?,
        "pexels_url": footage.get("pageUrl").cloned().unwrap_or(Value::Null),
        "file_url": file_url,
        "width": footage.get("width").and_then(json_i64)?,
        "height": footage.get("height").and_then(json_i64)?,
        "footage_duration": footage_duration,
        "thumbnail": footage.get("thumbnail").cloned().unwrap_or(Value::Null),
        "credit": footage.get("credit").cloned().unwrap_or(Value::Null),
        "fade_in": piece.get("fade_in").cloned().unwrap_or(Value::Bool(true)),
        "fade_out": piece.get("fade_out").cloned().unwrap_or(Value::Bool(true)),
        "fade_duration": piece.get("fade_duration").cloned().unwrap_or(Value::Null),
    }))
}

/// Cache file name for a placement's footage.
pub fn broll_file_name(entry: &Value) -> Option<String> {
    let pexels_id = entry.get("pexels_id").and_then(json_i64)?;
    let width = entry.get("width").and_then(json_i64)?;
    let height = entry.get("height").and_then(json_i64)?;
    Some(format!("pexels_{pexels_id}_{width}x{height}.mp4"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(width: i64, height: i64, link: Option<&str>) -> Value {
        json!({
            "quality": Value::Null,
            "width": width,
            "height": height,
            "file_type": "video/mp4",
            "link": link.map_or_else(
                || format!("https://videos.example/{width}x{height}.mp4"),
                |link| link.to_string(),
            ),
        })
    }

    fn video(video_id: i64) -> Value {
        json!({
            "id": video_id,
            "duration": 10,
            "width": 1080,
            "height": 1920,
            "url": format!("https://www.pexels.com/video/{video_id}/"),
            "user": {"name": "Some Filmmaker"},
            "video_files": [file(1080, 1920, None)],
        })
    }

    fn described(video_id: i64, url: &str) -> Value {
        let mut value = video(video_id);
        value["url"] = json!(url);
        value
    }

    fn words(text: &str, start: f64, step: f64) -> Vec<Value> {
        text.split_whitespace()
            .enumerate()
            .map(|(index, token)| {
                let at = start + index as f64 * step;
                json!({"text": token, "start": at, "end": at + 0.3})
            })
            .collect()
    }

    fn cue(start: f64, duration: f64, query: &str, fallback_query: &str) -> BrollCue {
        BrollCue {
            start,
            duration,
            query: query.to_string(),
            fallback_query: fallback_query.to_string(),
        }
    }

    // --- file and video choice --------------------------------------------

    #[test]
    fn pick_video_file_uses_real_dimensions_not_quality_labels() {
        let mut value = video(1);
        value["video_files"] = json!([
            file(720, 1280, None),
            file(360, 640, None),
            file(2160, 3840, None),
            file(1080, 1920, None),
        ]);

        let chosen = pick_video_file(&value, 1080, "portrait").unwrap();

        assert_eq!(chosen["width"], json!(1080));
        assert_eq!(chosen["height"], json!(1920));
    }

    #[test]
    fn pick_video_file_matches_a_720p_plan_and_falls_back_to_largest() {
        let mut value = video(1);
        value["video_files"] = json!([
            file(540, 960, None),
            file(720, 1280, None),
            file(1080, 1920, None),
        ]);
        assert_eq!(
            pick_video_file(&value, 720, "portrait").unwrap()["height"],
            json!(1280)
        );

        let mut small_only = video(2);
        small_only["video_files"] = json!([file(360, 640, None), file(540, 960, None)]);
        assert_eq!(
            pick_video_file(&small_only, 1080, "portrait").unwrap()["height"],
            json!(960)
        );
    }

    #[test]
    fn pick_video_file_prefers_the_requested_orientation() {
        let mut value = video(1);
        value["video_files"] = json!([file(1920, 1080, None), file(1080, 1920, None)]);
        assert_eq!(
            pick_video_file(&value, 1080, "landscape").unwrap()["width"],
            json!(1920)
        );
        assert_eq!(
            pick_video_file(&value, 1080, "portrait").unwrap()["width"],
            json!(1080)
        );
    }

    #[test]
    fn choose_video_skips_used_short_and_misoriented_results() {
        let mut landscape = video(3);
        landscape["width"] = json!(1920);
        landscape["height"] = json!(1080);
        let mut short = video(2);
        short["duration"] = json!(2);
        let videos = [video(1), short, landscape, video(4)];

        let chosen = choose_video(&videos, 3.0, "portrait", &HashSet::from([1]), "", "").unwrap();
        assert_eq!(chosen["id"], json!(4));
    }

    // --- planning -----------------------------------------------------------

    #[test]
    fn timed_lines_break_on_sentences_and_pauses() {
        let mut timed = words("I was stuck. So I tried", 0.0, 0.4);
        timed.extend(words("biking to work", 5.0, 0.4));

        let lines = timed_lines_from_words(&timed, 8);
        let lines: Vec<&str> = lines.split('\n').collect();

        assert_eq!(
            lines,
            vec![
                "[0.0] I was stuck.",
                "[1.2] So I tried",
                "[5.0] biking to work"
            ]
        );
    }

    #[test]
    fn select_cues_snaps_spaces_and_caps() {
        let words = words(
            &"one two three four five six seven eight nine ten ".repeat(8),
            0.0,
            0.4,
        );
        let selected = select_cues(
            &[
                cue(0.5, 3.0, "mountain summit", "mountain"),
                cue(4.0, 3.0, "mountain summit", "mountain"),
                cue(12.15, 9.0, "mountain summit", "mountain"),
                cue(30.0, 3.0, "mountain summit", "mountain"),
                cue(20.0, 3.0, "  ", "mountain"),
            ],
            &words,
            32.0,
            3,
        );

        let starts: Vec<f64> = selected
            .iter()
            .map(|cue| cue["start"].as_f64().unwrap())
            .collect();
        assert_eq!(starts, vec![3.0, 12.0 - 0.1]);
        assert_eq!(selected[1]["duration"], json!(4.0));
        assert!(selected.iter().all(|cue| cue["query"] == "mountain summit"));
    }

    #[test]
    fn select_cues_limits_total_coverage() {
        let words = words(&"word ".repeat(40), 0.0, 0.4);
        let cues: Vec<BrollCue> = [3.0, 9.0, 15.0]
            .into_iter()
            .map(|start| cue(start, 4.0, "city", ""))
            .collect();

        let selected = select_cues(&cues, &words, 16.0, 3);

        let covered: f64 = selected
            .iter()
            .map(|cue| cue["duration"].as_f64().unwrap())
            .sum();
        assert!(covered <= 16.0 * MAX_COVERAGE);
    }

    #[test]
    fn max_cues_scales_with_clip_length() {
        assert_eq!(max_cues_for_duration(10.0), 1);
        assert_eq!(max_cues_for_duration(36.0), 3);
        assert_eq!(max_cues_for_duration(90.0), MAX_CUES_PER_CLIP);
    }

    // --- relevance and tone --------------------------------------------------

    const DEPRESSED_ON_BED: &str =
        "https://www.pexels.com/video/a-depressed-woman-lying-on-bed-with-pills-7279741/";
    const ORANGE_HAT: &str =
        "https://www.pexels.com/video/a-stylish-man-in-street-fashion-wear-8126383/";
    const THERAPIST: &str = "https://www.pexels.com/video/therapist-writing-notes-7698897/";
    const TREES: &str =
        "https://www.pexels.com/video/sunlight-streaming-through-lush-green-tree-branches-32109629/";
    const MELATONIN_LINE: &str = "inhibits the pineal. It prevents it from releasing melatonin. Darkness allows the pineal to release melatonin. So the pineal is not";

    #[test]
    fn footage_description_reads_the_pexels_slug_and_tags() {
        let mut value = described(7279741, DEPRESSED_ON_BED);
        value["tags"] = json!(["bed", {"name": "night"}]);

        assert_eq!(
            footage_description(&value),
            "bed night a depressed woman lying on bed with pills"
        );
        assert_eq!(footage_description(&video(5)), "");
    }

    #[test]
    fn footage_with_a_sensitive_tone_is_rejected_for_a_neutral_line() {
        let value = described(7279741, DEPRESSED_ON_BED);

        assert_eq!(
            footage_mismatch(&value, "dark bedroom at night bed", MELATONIN_LINE),
            Some("implies distress, medical".to_string())
        );
    }

    #[test]
    fn sensitive_footage_is_allowed_when_the_speaker_talks_about_it() {
        let value = described(7279741, DEPRESSED_ON_BED);
        let context =
            "when I was depressed I could not sleep and the doctor gave me sleeping pills";

        assert_eq!(
            footage_mismatch(&value, "woman lying on bed", context),
            None
        );
    }

    #[test]
    fn footage_sharing_no_descriptive_word_with_the_query_is_off_topic() {
        let hat = described(8126383, ORANGE_HAT);
        let therapist = described(7698897, THERAPIST);

        assert_eq!(
            footage_mismatch(&hat, "person wearing orange glasses", ""),
            Some("off-topic".to_string())
        );
        assert!(footage_mismatch(&therapist, "bright light therapy lamp", "").is_some());
        assert_eq!(
            footage_mismatch(&described(1, TREES), "sunlight through trees", ""),
            None
        );
        // Results without a description cannot be judged and stay usable.
        assert_eq!(
            footage_mismatch(&video(2), "sunlight through trees", ""),
            None
        );
    }

    #[test]
    fn choose_video_skips_wrong_tone_and_prefers_the_closest_match() {
        let videos = [
            described(7279741, DEPRESSED_ON_BED),
            described(2, "https://www.pexels.com/video/cozy-bedroom-2/"),
            described(
                3,
                "https://www.pexels.com/video/dark-bedroom-at-night-with-lamp-off-3/",
            ),
        ];

        let chosen = choose_video(
            &videos,
            3.0,
            "portrait",
            &HashSet::new(),
            "dark bedroom at night",
            MELATONIN_LINE,
        )
        .unwrap();
        assert_eq!(chosen["id"], json!(3));
        assert!(choose_video(
            &videos[..1],
            3.0,
            "portrait",
            &HashSet::new(),
            "dark bedroom at night",
            "",
        )
        .is_none());
    }

    #[test]
    fn everyday_words_sharing_a_sensitive_stem_are_not_flagged() {
        let pillow = described(
            9,
            "https://www.pexels.com/video/woman-sleeping-on-a-white-pillow-9/",
        );
        let hotel = described(
            10,
            "https://www.pexels.com/video/hospitality-staff-at-a-hotel-desk-10/",
        );

        assert!(sensitive_themes("woman sleeping on a white pillow").is_empty());
        assert_eq!(
            footage_mismatch(&pillow, "person sleeping pillow", MELATONIN_LINE),
            None
        );
        assert_eq!(footage_mismatch(&hotel, "hotel desk", ""), None);
    }

    #[test]
    fn a_compound_still_matches_its_first_word() {
        let texting = described(
            11,
            "https://www.pexels.com/video/a-woman-texting-while-lying-on-the-bed-11/",
        );

        assert_eq!(
            footage_mismatch(&texting, "bedroom night phone scrolling", ""),
            None
        );
        assert_eq!(
            footage_mismatch(&described(1, TREES), "sun through trees", ""),
            None
        );
    }

    #[test]
    fn cue_context_is_the_speech_around_the_cutaway() {
        let words = words("one two three four five six seven eight nine ten", 0.0, 1.0);

        assert_eq!(
            cue_context(&words, 6.0, 1.0),
            "two three four five six seven eight nine ten"
        );
    }

    // --- persistence ---------------------------------------------------------

    #[test]
    fn shift_broll_placements_for_trims_and_splits() {
        let placements = vec![
            json!({"start": 4.0, "duration": 3.0}),
            json!({"start": 15.0, "duration": 3.0}),
        ];

        let shifted = shift_broll_placements(Some(&placements), 2.0, 10.0);
        assert_eq!(shifted.len(), 1);
        assert_eq!(shifted[0]["start"], json!(2.0));
        assert_eq!(shifted[0]["duration"], json!(3.0));

        // The second cutaway now starts at 0 and the first no longer fits.
        let shifted = shift_broll_placements(Some(&placements), 15.0, 10.0);
        assert_eq!(shifted.len(), 1);
        assert_eq!(shifted[0]["start"], json!(0.0));
        assert_eq!(shifted[0]["duration"], json!(3.0));

        // Merge offsets move placements later.
        let shifted = shift_broll_placements(Some(&placements), -10.0, 40.0);
        assert_eq!(shifted[0]["start"], json!(14.0));
    }

    #[test]
    fn trimming_into_a_cutaway_resumes_its_footage() {
        let placements = vec![json!({"start": 3.0, "duration": 4.0})];

        let trimmed = shift_broll_placements(Some(&placements), 4.0, 20.0);
        assert_eq!(trimmed[0]["start"], json!(0.0));
        assert_eq!(trimmed[0]["duration"], json!(3.0));
        assert_eq!(trimmed[0]["footage_offset"], json!(1.0));

        // A second trim adds to the offset.
        let trimmed_again = shift_broll_placements(Some(&trimmed), 0.5, 20.0);
        assert_eq!(trimmed_again[0]["footage_offset"], json!(1.5));
    }

    #[test]
    fn broll_file_names_follow_the_placement() {
        let entry = json!({"pexels_id": 5, "width": 1080, "height": 1920});
        assert_eq!(
            broll_file_name(&entry),
            Some("pexels_5_1080x1920.mp4".to_string())
        );
        assert_eq!(broll_file_name(&json!({"pexels_id": 5})), None);
    }

    // --- generated clips <-> editor ------------------------------------------

    fn placement(start: f64, duration: f64, extra: Value) -> Value {
        let mut value = json!({
            "start": start,
            "duration": duration,
            "query": "mountain summit",
            "provider": "pexels",
            "pexels_id": 42,
            "pexels_url": "https://www.pexels.com/video/42/",
            "file_url": "https://videos.pexels.com/video-files/42/42-hd_1080_1920_25fps.mp4",
            "width": 1080,
            "height": 1920,
            "footage_duration": 10.0,
            "thumbnail": "https://images.pexels.com/videos/42/pictures/preview-0.jpg",
            "credit": "Some Filmmaker",
        });
        if let Value::Object(extra) = extra {
            let object = value.as_object_mut().unwrap();
            for (key, item) in extra {
                object.insert(key, item);
            }
        }
        value
    }

    #[test]
    fn footage_from_video_keeps_the_provider_fields() {
        let mut value = video(42);
        value["video_files"] = json!([file(
            1080,
            1920,
            Some("https://videos.pexels.com/video-files/42/42.mp4")
        )]);

        let footage = footage_from_video(&value, 1080, "portrait").unwrap();

        assert_eq!(footage["id"], json!(42));
        assert_eq!(footage["width"], json!(1080));
        assert_eq!(footage["credit"], json!("Some Filmmaker"));
        assert_eq!(
            footage["fileUrl"],
            json!("https://videos.pexels.com/video-files/42/42.mp4")
        );
        // A rendition outside the Pexels CDN is not importable.
        assert!(footage_from_video(&video(42), 1080, "portrait").is_none());
    }

    #[test]
    fn generated_broll_opens_as_editable_clips() {
        let clips: Vec<Value> = [
            placement(4.0, 3.0, json!({})),
            placement(12.0, 3.0, json!({"footage_offset": 1.5})),
        ]
        .iter()
        .enumerate()
        .filter_map(|(index, item)| placement_to_editor_clip(item, index, 20.0))
        .collect();

        assert_eq!(clips.len(), 2);
        let timeline: Vec<(f64, f64, f64)> = clips
            .iter()
            .map(|clip| {
                (
                    clip["start"].as_f64().unwrap(),
                    clip["end"].as_f64().unwrap(),
                    clip["offset"].as_f64().unwrap(),
                )
            })
            .collect();
        assert_eq!(timeline, vec![(4.0, 7.0, 0.0), (12.0, 15.0, 1.5)]);
        assert_eq!(
            clips[0]["footage"]["fileUrl"],
            json!("https://videos.pexels.com/video-files/42/42-hd_1080_1920_25fps.mp4")
        );
    }

    #[test]
    fn placements_with_foreign_urls_are_not_imported() {
        let foreign = placement(4.0, 3.0, json!({"file_url": "https://evil.example/x.mp4"}));
        assert!(placement_to_editor_clip(&foreign, 0, 20.0).is_none());
    }

    #[test]
    fn short_placements_need_continuation_fades() {
        let short = placement(1.0, 0.1, json!({}));
        assert!(placement_to_editor_clip(&short, 0, 20.0).is_none());

        let continuation = placement(1.0, 0.1, json!({"fade_in": false}));
        assert!(placement_to_editor_clip(&continuation, 0, 20.0).is_some());
    }

    #[test]
    fn editor_pieces_round_trip_to_placements() {
        let piece = json!({
            "start": 1.0,
            "duration": 3.0,
            "offset": 0.5,
            "query": "mountain summit",
            "fade_in": true,
            "fade_out": true,
            "fade_duration": 0.25,
            "footage": {
                "provider": "pexels",
                "id": 42,
                "width": 1080,
                "height": 1920,
                "duration": 10.0,
                "fileUrl": "https://videos.pexels.com/video-files/42/42-hd_1080_1920_25fps.mp4",
                "pageUrl": "https://www.pexels.com/video/42/",
                "thumbnail": "https://images.pexels.com/videos/42/pictures/preview-0.jpg",
                "credit": "Some Filmmaker"
            }
        });

        let placement = editor_piece_to_placement(&piece).unwrap();
        assert_eq!(placement["start"], json!(1.0));
        assert_eq!(placement["duration"], json!(3.0));
        assert_eq!(placement["footage_offset"], json!(0.5));

        let clip = placement_to_editor_clip(&placement, 0, 6.0).unwrap();
        assert_eq!(clip["start"], json!(1.0));
        assert_eq!(clip["end"], json!(4.0));
        assert_eq!(clip["offset"], json!(0.5));
        assert_eq!(clip["fadeDuration"], json!(0.25));
    }
}
