use std::collections::HashSet;

use crate::cli::Options;
use crate::media::{self, MediaInfo, Region, Silence};
use crate::transcript::Segment;

const HOOK_WORDS: &[&str] = &[
    "actually",
    "because",
    "best",
    "biggest",
    "first",
    "free",
    "how",
    "idea",
    "important",
    "mistake",
    "never",
    "nobody",
    "real",
    "secret",
    "start",
    "stop",
    "truth",
    "want",
    "why",
    "worst",
    "you need",
];

#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub start: f64,
    pub end: f64,
    pub score: f64,
    pub reason: String,
    pub segments: Vec<Segment>,
}

impl Candidate {
    pub fn duration(&self) -> f64 {
        (self.end - self.start).max(0.0)
    }
}

#[derive(Debug, Clone)]
struct Group {
    start: f64,
    end: f64,
    text: String,
}

pub fn select_candidates(
    media_info: &MediaInfo,
    transcript: Option<&[Segment]>,
    options: &Options,
) -> Vec<Candidate> {
    let mut candidates = Vec::new();

    if let Some(segments) = transcript {
        for candidate in transcript_candidates(media_info, segments, options) {
            candidates.push(candidate);
        }
    }

    let regions = media::speech_regions(
        media_info.duration,
        &media_info.silences,
        options.min_seconds,
    );
    let regions = media::split_long_regions(&regions, options.min_seconds, options.max_seconds);
    for region in regions {
        candidates.push(candidate_from_region(
            media_info, transcript, region, options,
        ));
    }

    if candidates.is_empty() && media_info.duration > 0.0 {
        candidates.push(candidate_from_region(
            media_info,
            transcript,
            Region {
                start: 0.0,
                end: media_info.duration.min(options.max_seconds),
            },
            options,
        ));
    }

    candidates.retain(|candidate| candidate.duration() >= 1.0);
    remove_duplicates(&mut candidates);
    rank_and_select(candidates, options.clips)
}

fn transcript_candidates(
    media_info: &MediaInfo,
    segments: &[Segment],
    options: &Options,
) -> Vec<Candidate> {
    let groups = sentence_groups(segments);
    let mut candidates = Vec::new();

    for (index, group) in groups.iter().enumerate() {
        let start = group.start.max(0.0);
        if start >= media_info.duration {
            continue;
        }

        let mut end = group.end.min(media_info.duration);
        let mut next = index + 1;
        while end - start < options.min_seconds && next < groups.len() {
            end = groups[next].end.min(media_info.duration);
            next += 1;
        }

        if end - start < options.min_seconds {
            continue;
        }
        if end - start > options.max_seconds {
            end = (start + options.max_seconds).min(media_info.duration);
        }

        let segments = segments_in_range(segments, start, end);
        let (score, reason) = score_candidate(media_info, &segments, start, end, options);
        candidates.push(Candidate {
            start,
            end,
            score,
            reason,
            segments,
        });
    }
    candidates
}

fn sentence_groups(segments: &[Segment]) -> Vec<Group> {
    let mut groups: Vec<Group> = Vec::new();

    for segment in segments {
        let text = segment.text.trim();
        if text.is_empty() {
            continue;
        }
        if let Some(current) = groups.last_mut() {
            if !ends_sentence(&current.text) {
                current.end = segment.end.max(current.end);
                current.text.push(' ');
                current.text.push_str(text);
                continue;
            }
        }
        groups.push(Group {
            start: segment.start,
            end: segment.end,
            text: text.to_owned(),
        });
    }
    groups
}

fn candidate_from_region(
    media_info: &MediaInfo,
    transcript: Option<&[Segment]>,
    region: Region,
    options: &Options,
) -> Candidate {
    let start = region.start.max(0.0).min(media_info.duration);
    let end = region.end.max(start).min(media_info.duration);
    let segments = transcript
        .map(|segments| segments_in_range(segments, start, end))
        .unwrap_or_default();
    let (score, reason) = score_candidate(media_info, &segments, start, end, options);
    Candidate {
        start,
        end,
        score,
        reason,
        segments,
    }
}

fn score_candidate(
    media_info: &MediaInfo,
    segments: &[Segment],
    start: f64,
    end: f64,
    options: &Options,
) -> (f64, String) {
    let duration = (end - start).max(0.0);
    if duration <= 0.0 {
        return (0.0, "empty candidate".to_owned());
    }

    let target = (options.min_seconds + options.max_seconds) / 2.0;
    let spread = (options.max_seconds - options.min_seconds).max(1.0);
    let length_fit = (1.0 - ((duration - target).abs() / spread)).clamp(0.0, 1.0);
    let speech_ratio = speech_ratio(media_info, start, end);
    let pause_rhythm = pause_rhythm(media_info, start, end);
    let (text_bonus, hook_hits, complete_sentence) = transcript_signal(segments);

    let score = 5.0
        + length_fit * 2.0
        + speech_ratio * 1.5
        + pause_rhythm * 0.6
        + text_bonus
        + hook_hits as f64 * 0.25;

    let mut reason = if segments.is_empty() {
        "local audio rules".to_owned()
    } else {
        "local audio + transcript rules".to_owned()
    };
    if hook_hits > 0 {
        reason.push_str(&format!(", {hook_hits} hook cue(s)"));
    }
    if complete_sentence {
        reason.push_str(", sentence-complete ending");
    }

    (score, reason)
}

fn speech_ratio(media_info: &MediaInfo, start: f64, end: f64) -> f64 {
    let duration = (end - start).max(0.0);
    if duration <= 0.0 {
        return 0.0;
    }
    let silence = silence_overlap(&media_info.silences, start, end);
    ((duration - silence) / duration).clamp(0.0, 1.0)
}

fn pause_rhythm(media_info: &MediaInfo, start: f64, end: f64) -> f64 {
    let pauses = media_info
        .silences
        .iter()
        .filter(|silence| silence.end > start && silence.start < end)
        .filter(|silence| {
            let length = silence.end - silence.start;
            (0.25..=1.5).contains(&length)
        })
        .count();
    (pauses.min(4) as f64) / 4.0
}

fn silence_overlap(silences: &[Silence], start: f64, end: f64) -> f64 {
    silences
        .iter()
        .map(|silence| (silence.end.min(end) - silence.start.max(start)).max(0.0))
        .sum()
}

fn transcript_signal(segments: &[Segment]) -> (f64, usize, bool) {
    if segments.is_empty() {
        return (0.0, 0, false);
    }

    let text = segments
        .iter()
        .map(|segment| segment.text.trim())
        .collect::<Vec<_>>()
        .join(" ");
    let lower = text.to_ascii_lowercase();
    let words = text.split_whitespace().count();
    let word_bonus = match words {
        0 => 0.0,
        1..=8 => 0.1,
        9..=40 => 0.5,
        _ => 0.3,
    };
    let complete_sentence = ends_sentence(&text);
    let complete_bonus = if complete_sentence { 0.35 } else { 0.0 };
    let question_bonus = if text.contains('?') || text.contains('？') {
        0.2
    } else {
        0.0
    };
    let hook_hits = HOOK_WORDS
        .iter()
        .filter(|word| lower.contains(**word))
        .count()
        .min(5);

    (
        word_bonus + complete_bonus + question_bonus,
        hook_hits,
        complete_sentence,
    )
}

fn ends_sentence(text: &str) -> bool {
    text.trim_end()
        .chars()
        .last()
        .map(|character| matches!(character, '.' | '!' | '?' | '…' | '。' | '！' | '？'))
        .unwrap_or(false)
}

fn segments_in_range(segments: &[Segment], start: f64, end: f64) -> Vec<Segment> {
    segments
        .iter()
        .filter(|segment| segment.end > start && segment.start < end)
        .cloned()
        .collect()
}

fn remove_duplicates(candidates: &mut Vec<Candidate>) {
    let mut seen = HashSet::new();
    candidates.retain(|candidate| {
        let key = (
            (candidate.start * 10.0).round() as i64,
            (candidate.end * 10.0).round() as i64,
        );
        seen.insert(key)
    });
}

fn rank_and_select(mut candidates: Vec<Candidate>, clips: usize) -> Vec<Candidate> {
    candidates.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                a.start
                    .partial_cmp(&b.start)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    });

    let mut selected: Vec<Candidate> = Vec::new();
    for candidate in candidates {
        if selected
            .iter()
            .any(|chosen| overlaps_strongly(&candidate, chosen))
        {
            continue;
        }
        selected.push(candidate);
        if selected.len() >= clips {
            break;
        }
    }

    selected.sort_by(|a, b| {
        a.start
            .partial_cmp(&b.start)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    selected
}

fn overlaps_strongly(left: &Candidate, right: &Candidate) -> bool {
    let overlap = (left.end.min(right.end) - left.start.max(right.start)).max(0.0);
    let shorter = left.duration().min(right.duration());
    shorter > 0.0 && overlap > shorter * 0.35
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options() -> Options {
        Options {
            min_seconds: 10.0,
            max_seconds: 30.0,
            clips: 3,
            ..Options::default()
        }
    }

    fn media() -> MediaInfo {
        MediaInfo {
            duration: 60.0,
            silences: vec![
                Silence {
                    start: 12.0,
                    end: 13.0,
                },
                Silence {
                    start: 27.0,
                    end: 28.0,
                },
            ],
        }
    }

    #[test]
    fn groups_unfinished_sentences() {
        let segments = vec![
            Segment {
                start: 0.0,
                end: 1.0,
                text: "This is".to_owned(),
            },
            Segment {
                start: 1.0,
                end: 2.0,
                text: "one sentence.".to_owned(),
            },
            Segment {
                start: 3.0,
                end: 4.0,
                text: "Another one.".to_owned(),
            },
        ];
        let groups = sentence_groups(&segments);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].text, "This is one sentence.");
    }

    #[test]
    fn keeps_candidates_inside_requested_lengths() {
        let transcript = vec![
            Segment {
                start: 0.0,
                end: 5.0,
                text: "How did this start?".to_owned(),
            },
            Segment {
                start: 5.0,
                end: 12.0,
                text: "The real answer is simple.".to_owned(),
            },
            Segment {
                start: 15.0,
                end: 24.0,
                text: "You need to see the mistake.".to_owned(),
            },
        ];
        let selected = select_candidates(&media(), Some(&transcript), &options());
        assert!(!selected.is_empty());
        for candidate in selected {
            assert!(candidate.duration() >= 10.0);
            assert!(candidate.duration() <= 30.000_001);
        }
    }

    #[test]
    fn suppresses_heavy_overlap() {
        let first = Candidate {
            start: 0.0,
            end: 20.0,
            score: 9.0,
            reason: String::new(),
            segments: Vec::new(),
        };
        let overlapping = Candidate {
            start: 1.0,
            end: 19.0,
            score: 8.0,
            reason: String::new(),
            segments: Vec::new(),
        };
        assert!(overlaps_strongly(&first, &overlapping));
    }
}
