//! The sentence-indexed transcript: numbered units every planner cuts on.
//!
//! Planners never address the video by timestamp. They pick unit ids from a
//! listing, and this module turns ids into word-exact cut points in seconds. A
//! unit is a sentence (or, for trailers, a clause) split from the word sidecar,
//! so every cut lands between words by construction.
//!
//! Sidecar words are integer milliseconds. They are repaired with
//! [`crate::media::repair_word_timings`] first (which works in ms) and only then
//! converted to seconds.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, LazyLock, Mutex};

use regex::Regex;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::media::{
    join_transcript_tokens, padded_clip_end, parse_transcript_spans, repair_word_timings,
    start_before_word, WordTiming, CLIP_END_PADDING_SECONDS, CLIP_START_LEAD_IN_SECONDS,
    SENTENCE_PAUSE_BOUNDARY_SECONDS,
};
use crate::workflows::boundaries::{
    boundary_strength, cleanup_key, kept_runs, unit_index_at, CleanupKey, SpeechClock,
    DEAD_AIR_KEEP_AFTER, DEAD_AIR_KEEP_BEFORE, DEAD_AIR_SECONDS,
};
use crate::workflows::errors::{WorkflowError, WorkflowErrorCode};
use crate::workflows::language::{
    detect_script_language, ends_question, ends_sentence, has_clause_mark, is_no_space,
    normalize_language_code, starts_lowercase,
};

/// Part of the fingerprint: bump it whenever the splitting rules change, since
/// cached outlines and plans store unit ids.
pub const UNITS_VERSION: &str = "units-v1";

// Sentence units longer than this are split (at a breath, a clause mark, or by force).
pub const SENTENCE_MAX_WORDS: usize = 40;
pub const SENTENCE_MAX_SECONDS: f64 = 20.0;
// Clause units (trailers) are short enough to stop at a comma or a breath.
pub const CLAUSE_MAX_WORDS: usize = 14;
pub const CLAUSE_MAX_SECONDS: f64 = 7.0;
pub const CLAUSE_MARK_MIN_GAP: f64 = 0.25;
pub const CLAUSE_PAUSE_GAP: f64 = 0.5;
pub const CLAUSE_MIN_WORDS: usize = 3;
// A silence this long ends a unit even when the sentence carries on after it.
pub const CONTINUATION_PAUSE_SECONDS: f64 = 2.5;
// A forced split prefers the widest breath at least this long.
pub const FORCE_SPLIT_MIN_GAP: f64 = 0.3;
// Fragments ("So the", "And") join the next unit when it follows this closely.
pub const FRAGMENT_MAX_WORDS: usize = 2;
pub const FRAGMENT_MIN_CHARS_NO_SPACE: usize = 4;
pub const FRAGMENT_MERGE_MAX_GAP: f64 = 0.3;
// Analysis transcript lines are stamped in whole seconds (MM:SS).
pub const COARSE_LINE_RESOLUTION_SECONDS: f64 = 1.0;
// The listing marks silences at least this long after a unit.
pub const LISTING_PAUSE_SECONDS: f64 = 1.5;

static SPEAKER_PREFIX_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^Speaker (?P<speaker>[^:]{1,40}):\s*")
        .expect("the speaker prefix pattern is valid")
});

/// How finely the transcript is cut.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Granularity {
    Sentence,
    Clause,
}

impl Granularity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sentence => "sentence",
            Self::Clause => "clause",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "sentence" => Some(Self::Sentence),
            "clause" => Some(Self::Clause),
            _ => None,
        }
    }
}

/// Why a unit ends where it does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EndKind {
    Sentence,
    Speaker,
    Pause,
    Clause,
    Forced,
    Line,
    Eof,
}

impl EndKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sentence => "sentence",
            Self::Speaker => "speaker",
            Self::Pause => "pause",
            Self::Clause => "clause",
            Self::Forced => "forced",
            Self::Line => "line",
            Self::Eof => "eof",
        }
    }
}

/// One sidecar word, in seconds, after [`repair_word_timings`].
#[derive(Debug, Clone, PartialEq)]
pub struct Word {
    pub text: String,
    pub start: f64,
    pub end: f64,
    pub speaker: Option<String>,
}

/// A numbered, word-exact piece of transcript.
#[derive(Debug, Clone, PartialEq)]
pub struct Unit {
    /// 1-based, stable for a given sidecar and granularity.
    pub id: usize,
    /// Inclusive indexes into [`UnitIndex::words`]; -1 for coarse units.
    pub w0: i64,
    pub w1: i64,
    /// First word start / last word end, in seconds.
    pub start: f64,
    pub end: f64,
    pub speaker: Option<String>,
    pub text: String,
    pub end_kind: EndKind,
    /// Silence before the next unit's first word (0 for the last).
    pub gap_after: f64,
    pub starts_sentence: bool,
    pub ends_question: bool,
}

/// Raw pieces [`UnitIndex::assemble`] turns into cut points.
#[derive(Debug)]
pub struct UnitIndexParts {
    pub units: Vec<Unit>,
    pub words: Vec<Word>,
    pub granularity: Granularity,
    /// ISO 639-1 from the sidecar, else detected from the script, else `None`.
    pub language: Option<String>,
    pub coarse: bool,
    pub fingerprint: String,
    /// The sidecar's raw `language_code`, as cleanup reads it.
    pub cleanup_language: Option<String>,
    /// Words are written without spaces (Chinese, Japanese, Thai, ...).
    pub no_space: bool,
}

/// A transcript numbered into units, with word-exact cut points.
#[derive(Debug)]
pub struct UnitIndex {
    pub units: Vec<Unit>,
    pub words: Vec<Word>,
    pub granularity: Granularity,
    pub language: Option<String>,
    pub coarse: bool,
    pub fingerprint: String,
    pub cleanup_language: Option<String>,
    pub no_space: bool,
    /// 1-based: where unit u's source range starts and ends (index 0 unused).
    pub cut_in: Vec<f64>,
    pub cut_out: Vec<f64>,
    /// 1-based boundary strength after each unit (index 0 unused).
    strengths: Vec<f64>,
    starts: Vec<f64>,
    clocks: Mutex<HashMap<Option<CleanupKey>, Arc<SpeechClock>>>,
}

type Piece = (usize, usize, EndKind);

fn round_to(value: f64, decimals: i32) -> f64 {
    let factor = 10_f64.powi(decimals);
    (value * factor).round_ties_even() / factor
}

fn python_round(value: f64) -> i64 {
    value.round_ties_even() as i64
}

fn prepare_words(transcript_data: Option<&Value>) -> Vec<Word> {
    let raw = transcript_data
        .and_then(Value::as_object)
        .and_then(|object| object.get("words"))
        .and_then(Value::as_array);
    let Some(raw) = raw else {
        return Vec::new();
    };
    let timed: Vec<WordTiming> = raw.iter().filter_map(WordTiming::from_json).collect();
    // Repair the same list the caption code repairs (blank words included), so
    // both see identical timings; blank words are dropped afterwards.
    let mut words = Vec::with_capacity(timed.len());
    for word in repair_word_timings(&timed) {
        let text = word.text.trim().to_string();
        if text.is_empty() {
            continue;
        }
        let start = word.start_ms as f64 / 1000.0;
        let end = word.end_ms.max(word.start_ms) as f64 / 1000.0;
        words.push(Word {
            text,
            start,
            end,
            speaker: word.speaker,
        });
    }
    words
}

#[derive(Debug, Clone, PartialEq)]
struct Line {
    start: f64,
    end: f64,
    speaker: Option<String>,
    text: String,
}

fn coarse_lines(transcript_text: &str) -> Vec<Line> {
    let mut lines = Vec::new();
    for span in parse_transcript_spans(transcript_text) {
        let raw = span.text.trim();
        let (speaker, text) = if let Some(captures) = SPEAKER_PREFIX_RE.captures(raw) {
            let speaker = captures
                .name("speaker")
                .map(|capture| capture.as_str().trim().to_string());
            let end = captures
                .get(0)
                .map(|capture| capture.end())
                .unwrap_or_default();
            (speaker, raw[end..].trim().to_string())
        } else {
            (None, raw.to_string())
        };
        if !text.is_empty() {
            lines.push(Line {
                start: span.start_seconds as f64,
                end: span.end_seconds as f64,
                speaker,
                text,
            });
        }
    }
    lines
}

fn fingerprint_body(words: &[Word], lines: &[Line]) -> String {
    if words.is_empty() {
        lines
            .iter()
            .map(|line| format!("{}:{:.2}:{:.2}", line.text, line.start, line.end))
            .collect::<Vec<_>>()
            .join("|")
    } else {
        words
            .iter()
            .map(|word| format!("{}:{:.2}:{:.2}", word.text, word.start, word.end))
            .collect::<Vec<_>>()
            .join("|")
    }
}

fn fingerprint(words: &[Word], lines: &[Line]) -> String {
    let body = fingerprint_body(words, lines);
    let mut hasher = Sha256::new();
    hasher.update(format!("{}\n{}", UNITS_VERSION, body).as_bytes());
    hex::encode(hasher.finalize())
}

/// Stable id of the unit source (words, else timed lines), the same for both
/// granularities.
pub fn units_fingerprint(transcript_data: Option<&Value>, transcript_text: &str) -> String {
    let words = prepare_words(transcript_data);
    if words.is_empty() {
        fingerprint(&[], &coarse_lines(transcript_text))
    } else {
        fingerprint(&words, &[])
    }
}

/// Silence between word `position` and the next one (0 at the end or on overlap).
fn gap(words: &[Word], position: usize) -> f64 {
    let Some(following) = words.get(position + 1) else {
        return 0.0;
    };
    (following.start - words[position].end).max(0.0)
}

/// A silence long enough to end a unit.
///
/// A sentence that carries on in lowercase after the silence ("its
/// disruption ⏸ of sleep.") stays one unit unless the silence is very long:
/// the speaker took a breath, and the scrap after it is no place to cut.
fn ends_on_pause(words: &[Word], position: usize) -> bool {
    let silence = gap(words, position);
    if silence < SENTENCE_PAUSE_BOUNDARY_SECONDS {
        return false;
    }
    silence >= CONTINUATION_PAUSE_SECONDS
        || !starts_lowercase(words.get(position + 1).map(|w| w.text.as_str()))
}

fn sentence_pieces(words: &[Word], language: Option<&str>) -> Vec<Piece> {
    let mut pieces = Vec::new();
    let mut start = 0usize;
    for (position, word) in words.iter().enumerate() {
        let kind = match words.get(position + 1) {
            None => EndKind::Eof,
            Some(following)
                if ends_sentence(
                    &word.text,
                    Some(&following.text),
                    gap(words, position),
                    language,
                ) =>
            {
                EndKind::Sentence
            }
            Some(following) if following.speaker.is_some() && following.speaker != word.speaker => {
                EndKind::Speaker
            }
            Some(_) if ends_on_pause(words, position) => EndKind::Pause,
            Some(_) => continue,
        };
        pieces.push((start, position, kind));
        start = position + 1;
    }
    pieces
}

fn too_long(words: &[Word], piece: Piece, max_words: usize, max_seconds: f64) -> bool {
    let (w0, w1, _) = piece;
    w1 - w0 + 1 > max_words || words[w1].end - words[w0].start > max_seconds
}

/// Index of the word after which an over-long piece splits.
fn force_split_point(
    words: &[Word],
    w0: usize,
    w1: usize,
    max_words: usize,
    max_seconds: f64,
) -> usize {
    let count = w1 - w0 + 1;
    let edge = if count >= 2 * CLAUSE_MIN_WORDS {
        CLAUSE_MIN_WORDS
    } else {
        1
    };
    let low = w0 + edge - 1;
    let high = w1.saturating_sub(edge);
    let mut candidates: Vec<usize> = if low <= high {
        (low..=high).collect()
    } else {
        Vec::new()
    };
    if candidates.is_empty() && w0 < w1 {
        candidates.extend(w0..w1);
    }
    let Some(&first) = candidates.first() else {
        return w0;
    };
    let mut widest = first;
    let mut widest_gap = gap(words, widest);
    for &position in &candidates[1..] {
        let candidate_gap = gap(words, position);
        if candidate_gap > widest_gap {
            widest = position;
            widest_gap = candidate_gap;
        }
    }
    if widest_gap >= FORCE_SPLIT_MIN_GAP {
        return widest;
    }
    let early = w0 + ((count * 3) / 4).max(1) - 1;
    let clause = candidates
        .iter()
        .copied()
        .rev()
        .find(|position| *position <= early && has_clause_mark(&words[*position].text));
    if let Some(clause) = clause {
        return clause;
    }
    // Fill the first piece up to the limits, leaving the rest at least `edge`
    // words ("...its disruption" + "of sleep." would strand a scrap).
    let mut position = w0;
    while position < w1.saturating_sub(edge)
        && position + 2 - w0 <= max_words
        && words[position + 1].end - words[w0].start <= max_seconds
    {
        position += 1;
    }
    position
}

fn force_split(words: &[Word], piece: Piece, max_words: usize, max_seconds: f64) -> Vec<Piece> {
    let mut pending = vec![piece];
    let mut done = Vec::new();
    while let Some(current) = pending.pop() {
        let (w0, w1, kind) = current;
        if w0 == w1 || !too_long(words, current, max_words, max_seconds) {
            done.push(current);
            continue;
        }
        let split = force_split_point(words, w0, w1, max_words, max_seconds);
        let left_kind = if has_clause_mark(&words[split].text) {
            EndKind::Clause
        } else {
            EndKind::Forced
        };
        pending.push((split + 1, w1, kind));
        pending.push((w0, split, left_kind));
    }
    done
}

/// Split a sentence piece at commas with a breath, or at any clear pause.
fn clause_pieces(words: &[Word], piece: Piece) -> Vec<Piece> {
    let (w0, w1, kind) = piece;
    let mut pieces = Vec::new();
    let mut start = w0;
    for position in w0..w1 {
        if position - start + 1 < CLAUSE_MIN_WORDS || w1 - position < CLAUSE_MIN_WORDS {
            continue;
        }
        let silence = gap(words, position);
        if (has_clause_mark(&words[position].text) && silence >= CLAUSE_MARK_MIN_GAP)
            || silence >= CLAUSE_PAUSE_GAP
        {
            pieces.push((start, position, EndKind::Clause));
            start = position + 1;
        }
    }
    pieces.push((start, w1, kind));
    pieces
}

fn is_fragment(words: &[Word], piece: Piece, no_space: bool) -> bool {
    let (w0, w1, _) = piece;
    if no_space {
        return (w0..=w1)
            .map(|position| words[position].text.chars().count())
            .sum::<usize>()
            < FRAGMENT_MIN_CHARS_NO_SPACE;
    }
    w1 - w0 < FRAGMENT_MAX_WORDS
}

fn merge_fragments(
    words: &[Word],
    pieces: Vec<Piece>,
    no_space: bool,
    max_words: usize,
    max_seconds: f64,
) -> Vec<Piece> {
    let mut merged = Vec::new();
    let mut position = 0usize;
    while position < pieces.len() {
        let mut current = pieces[position];
        while position + 1 < pieces.len() {
            let (w0, w1, kind) = current;
            let following = pieces[position + 1];
            let candidate = (w0, following.1, following.2);
            if kind == EndKind::Sentence
                || !is_fragment(words, current, no_space)
                || speaker_of(words, current) != speaker_of(words, following)
                || gap(words, w1) >= FRAGMENT_MERGE_MAX_GAP
                || too_long(words, candidate, max_words, max_seconds)
            {
                break;
            }
            current = candidate;
            position += 1;
        }
        merged.push(current);
        position += 1;
    }
    merged
}

fn speaker_of(words: &[Word], piece: Piece) -> Option<&str> {
    (piece.0..=piece.1).find_map(|position| words[position].speaker.as_deref())
}

fn join_piece(words: &[Word], w0: usize, w1: usize, no_space: bool) -> String {
    if no_space {
        return (w0..=w1)
            .map(|position| words[position].text.trim())
            .collect::<String>()
            .trim()
            .to_string();
    }
    let tokens: Vec<String> = (w0..=w1)
        .map(|position| words[position].text.clone())
        .collect();
    join_transcript_tokens(&tokens)
}

/// Whether `position` opens a sentence.
///
/// After a pause it does unless it carries on in lowercase ("I was thinking
/// ⏸ about it", "Hier ⏸ ist das Erste"): the speaker paused mid-sentence.
fn starts_sentence_at(words: &[Word], pieces: &[Piece], position: usize) -> bool {
    if position == 0 {
        return true;
    }
    let previous_kind = pieces[position - 1].2;
    if previous_kind == EndKind::Pause {
        return !starts_lowercase(Some(&words[pieces[position].0].text));
    }
    matches!(
        previous_kind,
        EndKind::Sentence | EndKind::Speaker | EndKind::Eof
    )
}

fn units_from_words(
    words: &[Word],
    granularity: Granularity,
    language: Option<&str>,
    no_space: bool,
) -> Vec<Unit> {
    let mut pieces: Vec<Piece> = Vec::new();
    for piece in sentence_pieces(words, language) {
        pieces.extend(force_split(
            words,
            piece,
            SENTENCE_MAX_WORDS,
            SENTENCE_MAX_SECONDS,
        ));
    }
    let (mut max_words, mut max_seconds) = (SENTENCE_MAX_WORDS, SENTENCE_MAX_SECONDS);
    if granularity == Granularity::Clause {
        max_words = CLAUSE_MAX_WORDS;
        max_seconds = CLAUSE_MAX_SECONDS;
        let mut clause_pieces_all = Vec::new();
        for piece in &pieces {
            for clause in clause_pieces(words, *piece) {
                clause_pieces_all.extend(force_split(words, clause, max_words, max_seconds));
            }
        }
        pieces = clause_pieces_all;
    }
    let pieces = merge_fragments(words, pieces, no_space, max_words, max_seconds);

    let mut units = Vec::with_capacity(pieces.len());
    for (position, (w0, w1, kind)) in pieces.iter().copied().enumerate() {
        let following = pieces.get(position + 1).copied();
        units.push(Unit {
            id: position + 1,
            w0: w0 as i64,
            w1: w1 as i64,
            start: words[w0].start,
            end: words[w1].end,
            speaker: speaker_of(words, (w0, w1, kind)).map(str::to_string),
            text: join_piece(words, w0, w1, no_space),
            end_kind: if following.is_some() {
                kind
            } else {
                EndKind::Eof
            },
            gap_after: following.map_or(0.0, |(next, _, _)| {
                (words[next].start - words[w1].end).max(0.0)
            }),
            starts_sentence: starts_sentence_at(words, &pieces, position),
            ends_question: ends_question(&words[w1].text, language),
        });
    }
    units
}

fn units_from_lines(lines: &[Line], language: Option<&str>) -> Vec<Unit> {
    let mut units = Vec::with_capacity(lines.len());
    for (position, line) in lines.iter().enumerate() {
        let previous = position.checked_sub(1).map(|index| &lines[index]);
        let following = lines.get(position + 1);
        let starts_sentence = match previous {
            None => true,
            Some(previous) => {
                ends_sentence(&previous.text, None, 0.0, language)
                    || (line.speaker.is_some() && line.speaker != previous.speaker)
                    || line.start - previous.end >= SENTENCE_PAUSE_BOUNDARY_SECONDS
            }
        };
        units.push(Unit {
            id: position + 1,
            w0: -1,
            w1: -1,
            start: line.start,
            end: line.end,
            speaker: line.speaker.clone(),
            text: line.text.clone(),
            end_kind: if following.is_some() {
                EndKind::Line
            } else {
                EndKind::Eof
            },
            gap_after: following.map_or(0.0, |next| (next.start - line.end).max(0.0)),
            starts_sentence,
            ends_question: ends_question(&line.text, language),
        });
    }
    units
}

/// Number the transcript into sentence (or clause) units.
///
/// Without a word sidecar (for example YouTube captions) every timed line of
/// the analysis transcript becomes one unit and the index is `coarse`: cuts
/// land on line bounds and clause granularity is not available. With no timed
/// lines either, the transcript can't be cut and this returns
/// [`WorkflowErrorCode::TranscriptUntimed`].
pub fn build_units(
    transcript_data: Option<&Value>,
    transcript_text: &str,
    granularity: Granularity,
) -> Result<UnitIndex, WorkflowError> {
    let cleanup_language = transcript_data
        .and_then(Value::as_object)
        .and_then(|object| object.get("language_code"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let words = prepare_words(transcript_data);
    if !words.is_empty() {
        let source_fingerprint = fingerprint(&words, &[]);
        let sample = words
            .iter()
            .take(2000)
            .map(|word| word.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        let language = normalize_language_code(cleanup_language.as_deref())
            .or_else(|| detect_script_language(&sample).map(str::to_string));
        let no_space = is_no_space(language.as_deref(), &sample);
        let units = units_from_words(&words, granularity, language.as_deref(), no_space);
        return Ok(UnitIndex::assemble(UnitIndexParts {
            units,
            words,
            granularity,
            language,
            coarse: false,
            fingerprint: source_fingerprint,
            cleanup_language,
            no_space,
        }));
    }

    let lines = coarse_lines(transcript_text);
    let source_fingerprint = fingerprint(&[], &lines);
    if lines.is_empty() {
        return Err(WorkflowError::new(
            WorkflowErrorCode::TranscriptUntimed,
            "This video's transcript has no timings, so it can't be cut precisely. Try uploading the file instead.",
        ));
    }
    let sample = lines
        .iter()
        .take(400)
        .map(|line| line.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let language = normalize_language_code(cleanup_language.as_deref())
        .or_else(|| detect_script_language(&sample).map(str::to_string));
    let no_space = is_no_space(language.as_deref(), &sample);
    let units = units_from_lines(&lines, language.as_deref());
    Ok(UnitIndex::assemble(UnitIndexParts {
        units,
        words: Vec::new(),
        granularity: Granularity::Sentence,
        language,
        coarse: true,
        fingerprint: source_fingerprint,
        cleanup_language,
        no_space,
    }))
}

fn compute_cut_in(unit: &Unit, words: &[Word], pairs: &[(f64, f64)], coarse: bool) -> f64 {
    if coarse {
        return unit.start;
    }
    let w0 = unit.w0 as usize;
    let start_ms = python_round(start_before_word(pairs, w0, CLIP_START_LEAD_IN_SECONDS) * 1000.0);
    if w0 > 0 && start_ms <= python_round(words[w0 - 1].end * 1000.0) {
        // Cut in right where the previous word ends: half a millisecond later,
        // so code that truncates seconds to whole ms never counts it again.
        return round_to((start_ms as f64 + 0.5) / 1000.0, 4);
    }
    start_ms as f64 / 1000.0
}

fn compute_cut_out(
    unit: &Unit,
    units: &[Unit],
    words: &[Word],
    cut_in: &[f64],
    coarse: bool,
) -> f64 {
    if coarse {
        // Line times are whole seconds rounded down, so the last word may run
        // up to a second past `end`. Keep that second when the next line starts
        // later; contiguous lines share the stamped second.
        if let Some(following) = units.get(unit.id) {
            if following.start > unit.end {
                return (unit.end + COARSE_LINE_RESOLUTION_SECONDS).min(following.start);
            }
        }
        return unit.end;
    }
    let w1 = unit.w1 as usize;
    let last = &words[w1];
    let following = words.get(w1 + 1).map(|word| word.start);
    let mut end = padded_clip_end(last.end, following, CLIP_END_PADDING_SECONDS);
    if let Some(next) = following {
        // ASR words can overlap; the cut never reaches into the next word.
        end = end.min(next);
    }
    // Never before the cut-in (only possible when one word swallows the next).
    let end_ms = python_round(end * 1000.0).max(python_round(cut_in[unit.id] * 1000.0));
    round_to(end_ms as f64 / 1000.0, 4)
}

impl UnitIndex {
    pub fn assemble(parts: UnitIndexParts) -> Self {
        let UnitIndexParts {
            units,
            words,
            granularity,
            language,
            coarse,
            fingerprint,
            cleanup_language,
            no_space,
        } = parts;
        assert!(!units.is_empty(), "A unit index needs at least one unit");
        let pairs: Vec<(f64, f64)> = words.iter().map(|word| (word.start, word.end)).collect();
        let strengths: Vec<f64> = std::iter::once(0.0)
            .chain(
                (0..units.len())
                    .map(|position| boundary_strength(&units[position], units.get(position + 1))),
            )
            .collect();
        let mut cut_in = vec![0.0; units.len() + 1];
        for unit in &units {
            cut_in[unit.id] = compute_cut_in(unit, &words, &pairs, coarse);
        }
        let mut cut_out = vec![0.0; units.len() + 1];
        for unit in &units {
            cut_out[unit.id] = compute_cut_out(unit, &units, &words, &cut_in, coarse);
        }
        let starts = units.iter().map(|unit| unit.start).collect();
        Self {
            units,
            words,
            granularity,
            language,
            coarse,
            fingerprint,
            cleanup_language,
            no_space,
            cut_in,
            cut_out,
            strengths,
            starts,
            clocks: Mutex::new(HashMap::new()),
        }
    }

    pub fn len(&self) -> usize {
        self.units.len()
    }

    pub fn is_empty(&self) -> bool {
        self.units.is_empty()
    }

    /// The unit with this 1-based id; `None` when out of range.
    pub fn unit(&self, uid: usize) -> Option<&Unit> {
        if uid == 0 {
            return None;
        }
        self.units.get(uid - 1)
    }

    pub fn clamp_id(&self, uid: i64) -> usize {
        uid.clamp(1, self.units.len() as i64) as usize
    }

    /// Id of the unit playing at `seconds`, else the next one to start (the
    /// last after the end).
    pub fn unit_at(&self, seconds: f64) -> usize {
        let position = unit_index_at(&self.starts, seconds);
        let unit = &self.units[position];
        if seconds < unit.start || seconds <= unit.end || position + 1 >= self.units.len() {
            return unit.id;
        }
        unit.id + 1
    }

    /// Cut-in of `first` and cut-out of `last`, in seconds.
    pub fn range_seconds(&self, first: usize, last: usize) -> Option<(f64, f64)> {
        if self.unit(first).is_none() || self.unit(last).is_none() || last < first {
            return None;
        }
        Some((self.cut_in[first], self.cut_out[last]))
    }

    /// Source ranges for `first..last` without the skipped units, one per kept
    /// run.
    ///
    /// A silence longer than [`DEAD_AIR_SECONDS`] between two kept units splits
    /// the run: 2 s stay after the last word and 1 s before the next.
    pub fn ranges_for(
        &self,
        first: usize,
        last: usize,
        skips: &[(usize, usize)],
    ) -> Vec<(f64, f64)> {
        let mut ranges = Vec::new();
        for (run_first, run_last) in kept_runs(first, last, skips) {
            let mut start = self.cut_in[run_first];
            for uid in run_first..run_last {
                let following = &self.units[uid];
                if following.start - self.units[uid - 1].end <= DEAD_AIR_SECONDS {
                    continue;
                }
                ranges.push((
                    start,
                    self.cut_out[uid].max(self.units[uid - 1].end + DEAD_AIR_KEEP_AFTER),
                ));
                start = self.cut_in[uid + 1].min(following.start - DEAD_AIR_KEEP_BEFORE);
            }
            ranges.push((start, self.cut_out[run_last]));
        }
        ranges
    }

    /// What is heard in `first..last` without the skipped units.
    pub fn text(&self, first: usize, last: usize, skips: &[(usize, usize)]) -> String {
        let joiner = if self.no_space { "" } else { " " };
        kept_runs(first, last, skips)
            .into_iter()
            .flat_map(|(run_first, run_last)| run_first..=run_last)
            .filter_map(|uid| self.units.get(uid - 1))
            .map(|unit| unit.text.as_str())
            .collect::<Vec<_>>()
            .join(joiner)
            .trim()
            .to_string()
    }

    pub fn clock(&self, cleanup: Option<&Map<String, Value>>) -> Arc<SpeechClock> {
        let key = cleanup_key(cleanup);
        let mut clocks = self.clocks.lock().expect("the clock cache is not poisoned");
        if let Some(clock) = clocks.get(&key) {
            return Arc::clone(clock);
        }
        let clock = Arc::new(SpeechClock::new(self, cleanup));
        clocks.insert(key, Arc::clone(&clock));
        clock
    }

    /// Estimated rendered seconds of `first..last` without the skips, after
    /// cleanup. This is the length every workflow budget is measured in.
    pub fn speech_seconds(
        &self,
        first: usize,
        last: usize,
        skips: &[(usize, usize)],
        cleanup: Option<&Map<String, Value>>,
    ) -> f64 {
        let clock = self.clock(cleanup);
        kept_runs(first, last, skips)
            .into_iter()
            .map(|(run_first, run_last)| clock.run_seconds(run_first, run_last))
            .sum()
    }

    /// Strength of the cut AFTER unit `uid` (0..1).
    pub fn boundary_strength(&self, uid: usize) -> Option<f64> {
        if uid == 0 {
            return None;
        }
        self.strengths.get(uid).copied()
    }

    /// Numbered lines for a prompt: `#412 41:20 +3.2s B: text ⏸1.8s`.
    ///
    /// The speaker label appears when it changes, on the first line and after a
    /// gap marker. A subset gets `··· 4:12 not shown ···` between ids that are
    /// not adjacent.
    pub fn listing(&self, ids: Option<&[i64]>, with_durations: bool) -> String {
        let selected: Vec<usize> = match ids {
            Some(ids) => ids
                .iter()
                .map(|uid| self.clamp_id(*uid))
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect(),
            None => (1..=self.units.len()).collect(),
        };
        let mut lines = Vec::new();
        let mut previous: Option<usize> = None;
        for uid in selected {
            let unit = &self.units[uid - 1];
            let mut show_speaker = match previous {
                None => true,
                Some(previous_id) => unit.speaker != self.units[previous_id - 1].speaker,
            };
            if let Some(previous_id) = previous {
                if uid != previous_id + 1 {
                    let previous_unit = &self.units[previous_id - 1];
                    let hidden = (unit.start - previous_unit.end).max(0.0);
                    lines.push(format!("··· {} not shown ···", format_clock(hidden)));
                    show_speaker = true;
                }
            }
            let mut parts = vec![format!("#{}", uid), format_clock(unit.start)];
            if with_durations {
                parts.push(format!("+{:.1}s", (unit.end - unit.start).max(0.0)));
            }
            let speaker = if show_speaker {
                unit.speaker
                    .as_deref()
                    .map(|speaker| format!("{}: ", speaker))
                    .unwrap_or_default()
            } else {
                String::new()
            };
            let mut line = format!("{} {}{}", parts.join(" "), speaker, unit.text);
            if unit.gap_after >= LISTING_PAUSE_SECONDS {
                line.push_str(&format!(" ⏸{:.1}s", unit.gap_after));
            }
            lines.push(line);
            previous = Some(uid);
        }
        lines.join("\n")
    }
}

/// `M:SS`, or `H:MM:SS` from one hour.
pub fn format_clock(seconds: f64) -> String {
    let total = seconds.max(0.0) as i64;
    let hours = total / 3600;
    let minutes = (total % 3600) / 60;
    let secs = total % 60;
    if hours > 0 {
        format!("{}:{:02}:{:02}", hours, minutes, secs)
    } else {
        format!("{}:{:02}", minutes, secs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn word_json(text: &str, start: f64, end: f64, speaker: Option<&str>) -> Value {
        json!({
            "text": text,
            "start": python_round(start * 1000.0),
            "end": python_round(end * 1000.0),
            "confidence": 0.99,
            "speaker": speaker,
        })
    }

    fn words(items: &[(&str, f64, f64, Option<&str>)]) -> Value {
        Value::Array(
            items
                .iter()
                .map(|(text, start, end, speaker)| word_json(text, *start, *end, *speaker))
                .collect(),
        )
    }

    fn data(items: Value, language: Option<&str>) -> Value {
        json!({
            "version": 2,
            "words": items,
            "utterances": [],
            "language_code": language,
        })
    }

    fn flow(
        text: &str,
        start: f64,
        step: f64,
        gap: f64,
        speaker: Option<&str>,
    ) -> Vec<(String, f64, f64, Option<String>)> {
        let mut cursor = start;
        text.split_whitespace()
            .map(|token| {
                let item = (
                    token.to_string(),
                    cursor,
                    cursor + step,
                    speaker.map(str::to_string),
                );
                cursor += step + gap;
                item
            })
            .collect()
    }

    fn build(
        items: &[(String, f64, f64, Option<String>)],
        language: Option<&str>,
        granularity: Granularity,
    ) -> UnitIndex {
        let value = Value::Array(
            items
                .iter()
                .map(|(text, start, end, speaker)| {
                    word_json(text, *start, *end, speaker.as_deref())
                })
                .collect(),
        );
        build_units(Some(&data(value, language)), "", granularity).expect("units")
    }

    fn texts(index: &UnitIndex) -> Vec<&str> {
        index.units.iter().map(|unit| unit.text.as_str()).collect()
    }

    fn expect_close(actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() < 1e-6,
            "expected {expected}, got {actual}"
        );
    }

    #[test]
    fn sentence_ends_across_scripts() {
        let items = words(&[
            ("We", 0.0, 0.2, None),
            ("won.", 0.25, 0.5, None),
            ("Really!", 0.6, 0.9, None),
            ("Why?", 1.0, 1.3, None),
            ("真的。", 1.4, 1.7, None),
            ("为什么？", 1.8, 2.1, None),
            ("好！", 2.2, 2.4, None),
            ("لماذا؟", 2.5, 2.8, None),
            ("ठीक", 2.9, 3.1, None),
            ("है।", 3.15, 3.4, None),
            ("So…", 3.5, 3.8, None),
            ("Done", 3.85, 4.0, None),
            ("here", 4.05, 4.3, None),
        ]);
        let index = build_units(Some(&data(items, None)), "", Granularity::Sentence).unwrap();
        assert_eq!(
            texts(&index),
            vec![
                "We won.",
                "Really!",
                "Why?",
                "真的。",
                "为什么？",
                "好！",
                "لماذا؟",
                "ठीक है।",
                "So…",
                "Done here"
            ]
        );
        let kinds: Vec<&str> = index
            .units
            .iter()
            .map(|unit| unit.end_kind.as_str())
            .collect();
        assert_eq!(&kinds[..9], &["sentence"; 9]);
        assert_eq!(kinds[9], "eof");
        let questions: Vec<bool> = index.units.iter().map(|unit| unit.ends_question).collect();
        assert_eq!(
            questions,
            vec![false, false, true, false, true, false, true, false, false, false]
        );
    }

    #[test]
    fn abbreviations_initials_and_german_ordinals_do_not_end_sentences() {
        let items = words(&[
            ("Dr.", 0.0, 0.2, None),
            ("Smith", 0.25, 0.5, None),
            ("met", 0.55, 0.7, None),
            ("J.", 0.75, 0.9, None),
            ("Doe.", 0.95, 1.2, None),
            ("We", 1.6, 1.7, None),
            ("left", 1.75, 1.9, None),
            ("so...", 1.95, 2.2, None),
            ("quickly", 2.25, 2.5, None),
            ("though.", 2.55, 2.8, None),
        ]);
        let index = build_units(Some(&data(items, None)), "", Granularity::Sentence).unwrap();
        assert_eq!(
            texts(&index),
            vec!["Dr. Smith met J. Doe.", "We left so... quickly though."]
        );

        let german = words(&[
            ("Am", 0.0, 0.2, None),
            ("3.", 0.25, 0.4, None),
            ("Oktober", 0.45, 0.8, None),
            ("wählen", 0.85, 1.1, None),
            ("wir.", 1.15, 1.4, None),
            ("Das", 1.8, 1.9, None),
            ("war", 1.95, 2.1, None),
            ("2019.", 2.15, 2.5, None),
            ("Dann", 2.9, 3.1, None),
            ("kam", 3.15, 3.3, None),
            ("mehr.", 3.35, 3.6, None),
        ]);
        let index =
            build_units(Some(&data(german, Some("de"))), "", Granularity::Sentence).unwrap();
        assert_eq!(
            texts(&index),
            vec![
                "Am 3. Oktober wählen wir.",
                "Das war 2019.",
                "Dann kam mehr."
            ]
        );

        let answers = words(&[
            ("Did", 0.0, 0.2, None),
            ("you?", 0.25, 0.5, None),
            ("No.", 0.6, 0.9, None),
            ("We", 0.95, 1.1, None),
            ("did", 1.15, 1.3, None),
            ("No.", 1.35, 1.5, None),
            ("5", 1.55, 1.7, None),
            ("first.", 1.75, 2.0, None),
            ("So", 2.05, 2.2, None),
            ("did", 2.25, 2.4, None),
            ("I.", 2.45, 2.6, None),
            ("Then", 2.65, 2.8, None),
            ("it", 2.85, 3.0, None),
            ("ended.", 3.05, 3.3, None),
        ]);
        let index = build_units(Some(&data(answers, None)), "", Granularity::Sentence).unwrap();
        assert_eq!(
            texts(&index),
            vec![
                "Did you?",
                "No.",
                "We did No. 5 first.",
                "So did I.",
                "Then it ended."
            ]
        );
    }

    #[test]
    fn pause_and_speaker_changes_end_units() {
        let items = words(&[
            ("We", 0.0, 0.2, Some("A")),
            ("waited", 0.25, 0.6, Some("A")),
            ("Then", 1.6, 1.8, Some("A")),
            ("it", 1.85, 2.0, Some("A")),
            ("Right", 2.1, 2.5, Some("B")),
            ("okay", 2.55, 2.8, Some("B")),
        ]);
        let index = build_units(Some(&data(items, None)), "", Granularity::Sentence).unwrap();
        assert_eq!(texts(&index), vec!["We waited", "Then it", "Right okay"]);
        let kinds: Vec<&str> = index
            .units
            .iter()
            .map(|unit| unit.end_kind.as_str())
            .collect();
        assert_eq!(kinds, vec!["pause", "speaker", "eof"]);
        let speakers: Vec<Option<&str>> = index
            .units
            .iter()
            .map(|unit| unit.speaker.as_deref())
            .collect();
        assert_eq!(speakers, vec![Some("A"), Some("A"), Some("B")]);
        assert!(index.units.iter().all(|unit| unit.starts_sentence));
        expect_close(index.boundary_strength(1).unwrap(), 0.55);
        expect_close(index.units[0].gap_after, 1.0);
    }

    #[test]
    fn a_sentence_carrying_on_in_lowercase_after_a_breath_stays_one_unit() {
        let breath = words(&[
            ("its", 0.0, 0.2, None),
            ("disruption", 0.25, 0.8, None),
            ("of", 1.65, 1.8, None),
            ("sleep.", 1.85, 2.2, None),
        ]);
        let index = build_units(Some(&data(breath, None)), "", Granularity::Sentence).unwrap();
        assert_eq!(texts(&index), vec!["its disruption of sleep."]);

        let long_silence = words(&[
            ("I", 0.0, 0.2, None),
            ("was", 0.25, 0.4, None),
            ("thinking", 0.45, 0.8, None),
            ("about", 3.5, 3.7, None),
            ("it.", 3.75, 4.0, None),
        ]);
        let index =
            build_units(Some(&data(long_silence, None)), "", Granularity::Sentence).unwrap();
        assert_eq!(texts(&index), vec!["I was thinking", "about it."]);
        assert_eq!(index.units[0].end_kind, EndKind::Pause);
        assert!(!index.units[1].starts_sentence);
        assert!(
            index.boundary_strength(1).unwrap() < crate::workflows::boundaries::USABLE_BOUNDARY
        );

        let hindi = words(&[
            ("मैं", 0.0, 0.2, None),
            ("सोच", 0.25, 0.5, None),
            ("रहा", 1.5, 1.7, None),
            ("था।", 1.75, 2.0, None),
        ]);
        let index = build_units(Some(&data(hindi, Some("hi"))), "", Granularity::Sentence).unwrap();
        assert_eq!(index.len(), 2);
    }

    #[test]
    fn milliseconds_are_converted_to_seconds_after_repairing_zero_length_words() {
        let items = words(&[
            ("Okay.", 1.0, 1.4, None),
            ("And", 2.0, 2.2, None),
            ("then", 2.25, 2.4, None),
            ("go.", 2.5, 2.5, None),
        ]);
        let index = build_units(Some(&data(items, None)), "", Granularity::Sentence).unwrap();
        expect_close(index.words[0].start, 1.0);
        expect_close(index.words[0].end, 1.4);
        assert!(index.words.last().unwrap().end > index.words.last().unwrap().start);
        expect_close(index.units[0].start, 1.0);
        assert_eq!(index.units.last().unwrap().text, "And then go.");
    }

    #[test]
    fn long_sentences_split_at_the_widest_breath() {
        let mut items = flow(
            "w0 w1 w2 w3 w4 w5 w6 w7 w8 w9 w10 w11 w12 w13 w14",
            0.0,
            0.4,
            0.05,
            None,
        );
        let start = items.last().unwrap().2 + 0.5;
        items.extend(flow(
            "w15 w16 w17 w18 w19 w20 w21 w22 w23 w24 w25 w26 w27 w28 w29.",
            start,
            0.4,
            0.05,
            None,
        ));
        assert_eq!(build(&items, None, Granularity::Sentence).len(), 1);

        let mut slow = flow(
            "w0 w1 w2 w3 w4 w5 w6 w7 w8 w9 w10 w11 w12 w13 w14",
            0.0,
            0.6,
            0.1,
            None,
        );
        let start = slow.last().unwrap().2 + 0.45;
        slow.extend(flow(
            "w15 w16 w17 w18 w19 w20 w21 w22 w23 w24 w25 w26 w27 w28 w29.",
            start,
            0.6,
            0.1,
            None,
        ));
        let index = build(&slow, None, Granularity::Sentence);
        let counts: Vec<usize> = index
            .units
            .iter()
            .map(|unit| unit.text.split_whitespace().count())
            .collect();
        assert_eq!(counts, vec![15, 15]);
        assert_eq!(index.units[0].end_kind, EndKind::Forced);
        assert!(!index.units[1].starts_sentence);
    }

    #[test]
    fn force_split_prefers_a_clause_mark_then_fills_to_forty_words() {
        let mut tokens: Vec<String> = (0..20).map(|n| format!("w{n}")).collect();
        tokens.push(",".to_string());
        tokens.extend((0..25).map(|n| format!("v{n}")));
        let last = tokens.last_mut().unwrap();
        last.push('.');
        let clause = tokens.join(" ");
        let clause = clause.replace(" ,", ",");
        let items = flow(&clause, 0.0, 0.2, 0.02, None);
        let index = build(&items, None, Granularity::Sentence);
        let counts: Vec<usize> = index
            .units
            .iter()
            .map(|unit| unit.text.split_whitespace().count())
            .collect();
        assert_eq!(counts, vec![20, 25]);
        assert_eq!(index.units[0].end_kind, EndKind::Clause);

        let plain = (0..90)
            .map(|n| format!("w{n}"))
            .collect::<Vec<_>>()
            .join(" ")
            + ".";
        let items = flow(&plain, 0.0, 0.15, 0.02, None);
        let index = build(&items, None, Granularity::Sentence);
        let counts: Vec<usize> = index
            .units
            .iter()
            .map(|unit| unit.text.split_whitespace().count())
            .collect();
        assert_eq!(counts[0], 40);
        assert_eq!(counts.iter().sum::<usize>(), 90);
        assert!(counts.iter().all(|count| *count <= 40));
        assert!(index.units.iter().all(|unit| unit.end - unit.start <= 20.0));
    }

    #[test]
    fn short_fragments_merge_into_the_next_unit() {
        let mut items = flow("w0 w1 w2 w3 w4,", 0.0, 1.6, 0.02, None);
        let start = items.last().unwrap().2 + 0.27;
        items.extend(flow("and we left.", start, 0.15, 0.02, None));
        let index = build(&items, None, Granularity::Clause);
        assert_eq!(texts(&index), vec!["w0 w1 w2 w3", "w4, and we left."]);
        assert_eq!(index.units[0].end_kind, EndKind::Forced);

        let mut items = flow(
            &((0..16)
                .map(|n| format!("w{n}"))
                .collect::<Vec<_>>()
                .join(" ")),
            0.0,
            0.15,
            0.02,
            None,
        );
        if let Some(last) = items.last_mut() {
            last.0.push(',');
        }
        let start = items.last().unwrap().2 + 0.27;
        items.extend(flow("and we left.", start, 0.15, 0.02, None));
        let index = build(&items, None, Granularity::Clause);
        assert_eq!(
            texts(&index),
            vec![
                (0..13)
                    .map(|n| format!("w{n}"))
                    .collect::<Vec<_>>()
                    .join(" "),
                "w13 w14 w15,".to_string(),
                "and we left.".to_string()
            ]
        );

        let items = words(&[
            ("Yes.", 0.0, 0.3, None),
            ("We", 0.35, 0.5, None),
            ("did", 0.52, 0.7, None),
            ("it.", 0.72, 1.0, None),
        ]);
        let index = build_units(Some(&data(items, None)), "", Granularity::Sentence).unwrap();
        assert_eq!(texts(&index), vec!["Yes.", "We did it."]);

        let items = words(&[
            ("So", 0.0, 0.2, None),
            ("um", 0.25, 0.4, None),
            ("We", 1.4, 1.5, None),
            ("did", 1.52, 1.7, None),
            ("it.", 1.72, 1.9, None),
        ]);
        let index = build_units(Some(&data(items, None)), "", Granularity::Sentence).unwrap();
        assert_eq!(texts(&index), vec!["So um", "We did it."]);
    }

    #[test]
    fn cjk_text_joins_without_spaces_and_detects_language() {
        let items = words(&[
            ("我们", 0.0, 0.3, None),
            ("昨天", 0.32, 0.6, None),
            ("去了", 0.62, 0.9, None),
            ("银行。", 0.92, 1.3, None),
            ("然后", 1.6, 1.9, None),
            ("呢？", 1.92, 2.2, None),
        ]);
        let index = build_units(Some(&data(items, None)), "", Granularity::Sentence).unwrap();
        assert_eq!(index.language.as_deref(), Some("zh"));
        assert!(index.no_space);
        assert_eq!(texts(&index), vec!["我们昨天去了银行。", "然后呢？"]);
        assert_eq!(index.text(1, 2, &[]), "我们昨天去了银行。然后呢？");
        assert!(index.units[1].ends_question);

        let japanese = words(&[
            ("銀行に", 0.0, 0.4, None),
            ("行きました。", 0.42, 1.0, None),
        ]);
        let index =
            build_units(Some(&data(japanese, Some("ja"))), "", Granularity::Sentence).unwrap();
        assert_eq!(index.language.as_deref(), Some("ja"));
    }

    #[test]
    fn language_codes_are_normalized_and_scripts_detected() {
        let hi = words(&[("Hi.", 0.0, 0.3, None)]);
        assert_eq!(
            build_units(Some(&data(hi, Some("en_us"))), "", Granularity::Sentence)
                .unwrap()
                .language
                .as_deref(),
            Some("en")
        );
        let portuguese = words(&[("Hi.", 0.0, 0.3, None)]);
        assert_eq!(
            build_units(
                Some(&data(portuguese, Some("pt-BR"))),
                "",
                Granularity::Sentence
            )
            .unwrap()
            .language
            .as_deref(),
            Some("pt")
        );
        let hindi = words(&[
            ("मुझे", 0.0, 0.3, None),
            ("नहीं", 0.32, 0.6, None),
            ("पता।", 0.62, 0.9, None),
        ]);
        assert_eq!(
            build_units(Some(&data(hindi, None)), "", Granularity::Sentence)
                .unwrap()
                .language
                .as_deref(),
            Some("hi")
        );
        let hello = words(&[("Hello", 0.0, 0.3, None)]);
        assert!(
            build_units(Some(&data(hello, None)), "", Granularity::Sentence)
                .unwrap()
                .language
                .is_none()
        );
    }

    #[test]
    fn clause_granularity_splits_at_breaths_and_commas() {
        let items = words(&[
            ("When", 0.0, 0.2, None),
            ("we", 0.22, 0.3, None),
            ("finally", 0.32, 0.6, None),
            ("landed,", 0.62, 1.0, None),
            ("the", 1.3, 1.4, None),
            ("phone", 1.42, 1.7, None),
            ("rang", 1.72, 2.0, None),
            ("and", 2.6, 2.7, None),
            ("nobody", 2.72, 3.0, None),
            ("answered.", 3.02, 3.5, None),
        ]);
        let value = data(items, None);
        let sentence = build_units(Some(&value), "", Granularity::Sentence).unwrap();
        let clause = build_units(Some(&value), "", Granularity::Clause).unwrap();
        assert_eq!(sentence.len(), 1);
        assert_eq!(
            texts(&clause),
            vec![
                "When we finally landed,",
                "the phone rang",
                "and nobody answered."
            ]
        );
        let kinds: Vec<&str> = clause
            .units
            .iter()
            .map(|unit| unit.end_kind.as_str())
            .collect();
        assert_eq!(kinds, vec!["clause", "clause", "eof"]);
        assert_eq!(clause.granularity, Granularity::Clause);

        let short = words(&[
            ("Yes,", 0.0, 0.3, None),
            ("so", 0.6, 0.7, None),
            ("we", 0.72, 0.8, None),
            ("went", 0.82, 1.0, None),
            ("home.", 1.02, 1.3, None),
        ]);
        let index = build_units(Some(&data(short, None)), "", Granularity::Clause).unwrap();
        assert_eq!(index.len(), 1);
    }

    #[test]
    fn clause_granularity_forces_splits_at_fourteen_words() {
        let plain = (0..30)
            .map(|n| format!("w{n}"))
            .collect::<Vec<_>>()
            .join(" ")
            + ".";
        let items = flow(&plain, 0.0, 0.15, 0.02, None);
        let index = build(&items, None, Granularity::Clause);
        let counts: Vec<usize> = index
            .units
            .iter()
            .map(|unit| unit.text.split_whitespace().count())
            .collect();
        assert!(counts.iter().all(|count| *count <= 14));
        assert_eq!(counts.iter().sum::<usize>(), 30);
    }

    #[test]
    fn ranges_never_reach_into_a_neighbouring_word() {
        let items = words(&[
            ("First", 0.0, 0.3, None),
            ("one.", 0.32, 0.6, None),
            ("Close", 0.65, 0.9, None),
            ("call.", 0.92, 1.2, None),
            ("Long", 3.0, 3.3, None),
            ("pause.", 3.32, 3.6, None),
            ("Overlap", 3.55, 3.9, None),
            ("here.", 3.92, 4.2, None),
        ]);
        let index = build_units(Some(&data(items, None)), "", Granularity::Sentence).unwrap();
        assert_eq!(index.len(), 4);
        for unit in &index.units {
            let (start, end) = index.range_seconds(unit.id, unit.id).unwrap();
            if unit.w0 > 0 {
                assert!(start >= index.words[unit.w0 as usize - 1].end);
            }
            if (unit.w1 as usize) + 1 < index.words.len() {
                let following = index.words[unit.w1 as usize + 1].start;
                assert!(end <= following);
                assert!(end <= index.words[unit.w1 as usize].end.max(following - 0.03) + 1e-9);
            }
            let overlapped = unit.w0 > 0
                && index.words[unit.w0 as usize - 1].end > index.words[unit.w0 as usize].start;
            assert!((start <= index.words[unit.w0 as usize].start) != overlapped);
        }
        expect_close(index.range_seconds(3, 3).unwrap().0, 2.9);
        expect_close(index.range_seconds(2, 2).unwrap().1, 1.55);
        for unit in &index.units[1..] {
            assert!(
                (index.cut_in[unit.id] * 1000.0) as i64
                    >= (index.words[unit.w0 as usize - 1].end * 1000.0).round_ties_even() as i64
            );
        }
    }

    #[test]
    fn ranges_for_splits_around_skips_and_text_follows() {
        let mut items = Vec::new();
        for n in 0..6 {
            items.extend(flow(
                &format!("s{n} a b c."),
                n as f64 * 2.0,
                0.3,
                0.05,
                None,
            ));
        }
        let index = build(&items, None, Granularity::Sentence);
        assert_eq!(index.len(), 6);
        let ranges = index.ranges_for(1, 6, &[(3, 4)]);
        assert_eq!(ranges.len(), 2);
        assert_eq!(ranges[0], (index.cut_in[1], index.cut_out[2]));
        assert_eq!(ranges[1], (index.cut_in[5], index.cut_out[6]));
        assert_eq!(
            index.text(1, 6, &[(3, 4)]),
            "s0 a b c. s1 a b c. s4 a b c. s5 a b c."
        );
        assert_eq!(
            index.ranges_for(2, 3, &[(1, 1), (6, 6)]),
            vec![index.range_seconds(2, 3).unwrap()]
        );
    }

    #[test]
    fn unit_lookup_and_clamping() {
        let items = words(&[
            ("One.", 1.0, 1.5, None),
            ("Two.", 3.0, 3.5, None),
            ("Three.", 5.0, 5.5, None),
        ]);
        let index = build_units(Some(&data(items, None)), "", Granularity::Sentence).unwrap();
        assert_eq!(index.unit(2).unwrap().text, "Two.");
        assert!(index.unit(0).is_none());
        assert!(index.unit(4).is_none());
        assert_eq!(index.clamp_id(-5), 1);
        assert_eq!(index.clamp_id(99), 3);
        assert_eq!(index.unit_at(0.0), 1);
        assert_eq!(index.unit_at(3.2), 2);
        assert_eq!(index.unit_at(4.0), 3);
        assert_eq!(index.unit_at(99.0), 3);
    }

    #[test]
    fn coarse_fallback_builds_units_from_timed_lines() {
        let text = [
            "[00:00 - 00:04] Speaker A: Welcome back to the show.",
            "[00:04 - 00:09] Speaker A: Today we talk about money",
            "[00:10 - 00:15] Speaker B: Where did it all go?",
            "not a timed line",
            "[01:02:03 - 01:02:08] And that is it.",
        ]
        .join("\n");
        let index = build_units(None, &text, Granularity::Sentence).unwrap();
        assert!(index.coarse);
        assert_eq!(
            texts(&index),
            vec![
                "Welcome back to the show.",
                "Today we talk about money",
                "Where did it all go?",
                "And that is it."
            ]
        );
        let speakers: Vec<Option<&str>> = index
            .units
            .iter()
            .map(|unit| unit.speaker.as_deref())
            .collect();
        assert_eq!(speakers, vec![Some("A"), Some("A"), Some("B"), None]);
        let kinds: Vec<&str> = index
            .units
            .iter()
            .map(|unit| unit.end_kind.as_str())
            .collect();
        assert_eq!(kinds, vec!["line", "line", "line", "eof"]);
        assert_eq!(index.units[0].w0, -1);
        assert_eq!(index.units[0].w1, -1);
        assert_eq!(index.range_seconds(1, 1).unwrap(), (0.0, 4.0));
        assert_eq!(index.range_seconds(2, 2).unwrap(), (4.0, 10.0));
        assert_eq!(index.range_seconds(2, 3).unwrap(), (4.0, 16.0));
        assert_eq!(index.range_seconds(4, 4).unwrap(), (3723.0, 3728.0));
        expect_close(index.units[1].gap_after, 1.0);
        assert!(index.units[2].ends_question);
        expect_close(index.boundary_strength(1).unwrap(), 0.8);
        expect_close(index.boundary_strength(2).unwrap(), 0.6);
    }

    #[test]
    fn coarse_ignores_clause_granularity() {
        let index = build_units(
            None,
            "[00:00 - 00:04] One, two, three, four.",
            Granularity::Clause,
        )
        .unwrap();
        assert_eq!(index.granularity, Granularity::Sentence);
        assert_eq!(index.len(), 1);
    }

    #[test]
    fn untimed_transcript_raises() {
        let error = build_units(
            None,
            "Just some words without any timing",
            Granularity::Sentence,
        )
        .expect_err("untimed transcript");
        assert_eq!(error.code, WorkflowErrorCode::TranscriptUntimed);
        assert!(error.message.contains("Try uploading the file instead"));
    }

    #[test]
    fn fingerprint_is_stable_and_granularity_independent() {
        let items = words(&[("One.", 1.0, 1.5, None), ("Two.", 3.0, 3.5, None)]);
        let payload = data(items.clone(), None);
        let first = units_fingerprint(Some(&payload), "");
        assert_eq!(
            first,
            units_fingerprint(Some(&data(items.clone(), None)), "ignored")
        );
        assert_eq!(
            build_units(Some(&payload), "", Granularity::Sentence)
                .unwrap()
                .fingerprint,
            first
        );
        assert_eq!(
            build_units(Some(&payload), "", Granularity::Clause)
                .unwrap()
                .fingerprint,
            first
        );
        let mut changed = items.as_array().unwrap().clone();
        changed[1]["text"] = Value::String("Three.".to_string());
        let changed = data(Value::Array(changed), None);
        assert_ne!(units_fingerprint(Some(&changed), ""), first);
        let line = "[00:00 - 00:04] Hello there.";
        let line_fingerprint = units_fingerprint(None, line);
        assert_eq!(
            line_fingerprint,
            build_units(None, line, Granularity::Sentence)
                .unwrap()
                .fingerprint
        );
        assert_ne!(line_fingerprint, first);
    }

    #[test]
    fn listing_marks_speakers_pauses_and_hidden_stretches() {
        let items = words(&[
            ("And", 2480.0, 2480.3, Some("B")),
            ("that's", 2480.35, 2480.6, Some("B")),
            ("when", 2480.65, 2480.9, Some("B")),
            ("the", 2480.95, 2481.1, Some("B")),
            ("bank", 2481.15, 2481.5, Some("B")),
            ("called.", 2481.55, 2483.2, Some("B")),
            ("Twice.", 2484.0, 2485.1, Some("B")),
            ("What", 2486.9, 2487.2, Some("A")),
            ("did", 2487.25, 2487.5, Some("A")),
            ("you", 2487.55, 2487.8, Some("A")),
            ("do?", 2487.85, 2489.3, Some("A")),
            ("Nothing.", 2789.3, 2790.0, Some("A")),
        ]);
        let index = build_units(Some(&data(items, None)), "", Granularity::Sentence).unwrap();
        assert_eq!(
            index.listing(None, true),
            [
                "#1 41:20 +3.2s B: And that's when the bank called.",
                "#2 41:24 +1.1s Twice. ⏸1.8s",
                "#3 41:26 +2.4s A: What did you do? ⏸300.0s",
                "#4 46:29 +0.7s Nothing.",
            ]
            .join("\n")
        );
        assert_eq!(
            index.listing(Some(&[1, 4]), true),
            [
                "#1 41:20 +3.2s B: And that's when the bank called.",
                "··· 5:06 not shown ···",
                "#4 46:29 +0.7s A: Nothing.",
            ]
            .join("\n")
        );
        assert_eq!(index.listing(Some(&[2]), false), "#2 41:24 B: Twice. ⏸1.8s");
    }

    #[test]
    fn clock_format() {
        assert_eq!(format_clock(5.0), "0:05");
        assert_eq!(format_clock(752.9), "12:32");
        assert_eq!(format_clock(3725.0), "1:02:05");
    }

    #[test]
    fn whisper_words_without_speakers_or_language() {
        let items = json!([
            {"text": " Hello.", "start": 2660, "end": 3240, "confidence": 0.6, "speaker": null},
            {"text": " Is", "start": 3580, "end": 4019, "confidence": 0.8, "speaker": null},
            {"text": " this", "start": 4019, "end": 4100, "confidence": 0.9, "speaker": null},
            {"text": " working?", "start": 4100, "end": 4300, "confidence": 0.9, "speaker": null},
            {"text": " ", "start": 4400, "end": 4500, "confidence": 0.9, "speaker": null},
        ]);
        let payload = json!({"words": items});
        let index = build_units(Some(&payload), "", Granularity::Sentence).unwrap();
        assert_eq!(texts(&index), vec!["Hello.", "Is this working?"]);
        assert!(index.units.iter().all(|unit| unit.speaker.is_none()));
        assert_eq!(
            index.listing(None, true),
            "#1 0:02 +0.6s Hello.\n#2 0:03 +0.7s Is this working?"
        );
    }

    fn silent_gap(gap_ms: i64) -> UnitIndex {
        let tokens = "We go in now. Then nothing. Hello again folks.";
        let mut items = Vec::new();
        let mut cursor = 0i64;
        for token in tokens.split_whitespace() {
            items.push(json!({
                "text": token,
                "start": cursor,
                "end": cursor + 300,
                "speaker": "A",
            }));
            cursor += 350;
            if token == "nothing." {
                cursor += gap_ms;
            }
        }
        let payload = json!({"words": items, "language_code": "en"});
        build_units(Some(&payload), "", Granularity::Sentence).unwrap()
    }

    #[test]
    fn a_long_silence_never_plays_whole_and_no_word_is_lost() {
        let index = silent_gap(40_000);
        assert_eq!(index.len(), 3);
        let ranges = index.ranges_for(1, 3, &[]);
        assert_eq!(ranges.len(), 2);
        let gap_start = index.unit(2).unwrap().end;
        let gap_end = index.unit(3).unwrap().start;
        expect_close(ranges[0].1, gap_start + 2.0);
        expect_close(ranges[1].0, gap_end - 1.0);
        assert_eq!(ranges[0].0, index.cut_in[1]);
        assert_eq!(ranges[1].1, index.cut_out[3]);
        let played: f64 = ranges.iter().map(|(start, end)| end - start).sum();
        expect_close(index.speech_seconds(1, 3, &[], None), played);
        assert_eq!(silent_gap(8_000).ranges_for(1, 3, &[]).len(), 1);
    }

    #[test]
    fn a_long_silence_is_a_scene_break() {
        let index = silent_gap(5_000);
        assert!(index.boundary_strength(2).unwrap() >= 0.9);
        let words: Vec<Value> = "One two three"
            .split_whitespace()
            .enumerate()
            .map(|(position, token)| {
                let start = position as i64 * 400;
                json!({"text": token, "start": start, "end": start + 300, "speaker": "A"})
            })
            .collect();
        let payload = json!({"words": words, "language_code": "en"});
        let index = build_units(Some(&payload), "", Granularity::Sentence).unwrap();
        expect_close(index.boundary_strength(1).unwrap(), 1.0);
    }
}
