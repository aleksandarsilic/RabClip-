//! The end-to-end local pipeline shared by the CLI and the RabClip worker.
//!
//! `generate` probes the source, finds speech, loads (or creates) a transcript,
//! selects highlights, renders them, and returns the result. A source range is
//! processed without re-encoding the whole video: the engine analyses only the
//! requested part, then shifts the selected candidates back onto the source's
//! timeline for rendering.

use std::fs;
use std::path::PathBuf;

use crate::cli::Options;
use crate::media::{self, MediaInfo, Silence};
use crate::render::{self, RenderedClip};
use crate::selection;
use crate::transcript::{self, Segment};

/// One rendered clip, ready to be stored by the caller.
#[derive(Debug, Clone, PartialEq)]
pub struct GeneratedClip {
    pub file: Option<String>,
    pub start: f64,
    pub end: f64,
    pub score: f64,
    pub reason: String,
    pub text: Option<String>,
    pub error: Option<String>,
}

impl GeneratedClip {
    pub fn duration(&self) -> f64 {
        (self.end - self.start).max(0.0)
    }
}

/// Everything one generation produced.
#[derive(Debug, Clone)]
pub struct Generation {
    /// Whole input length in seconds.
    pub duration: f64,
    /// Length of the processed part (the whole input when no range was set).
    pub processed_duration: f64,
    pub clips: Vec<GeneratedClip>,
}

/// Analyse, select and render the clips described by `options`.
pub fn generate(options: &Options) -> Result<Generation, String> {
    media::ensure_tools()?;
    fs::create_dir_all(&options.output)
        .map_err(|error| format!("could not create {}: {error}", options.output.display()))?;

    let duration = media::probe_duration(&options.input)?;
    if duration <= 0.0 {
        return Err("input video has no usable duration".to_owned());
    }

    let offset = options.range_start.unwrap_or(0.0).clamp(0.0, duration);
    let end = options
        .range_end
        .unwrap_or(duration)
        .clamp(offset, duration);
    let processed_duration = end - offset;
    if processed_duration <= 0.0 {
        return Err("the requested source range has no playable seconds".to_owned());
    }

    let silences = media::detect_silences(&options.input, duration)?;
    let media_info = MediaInfo {
        duration: processed_duration,
        silences: slice_silences(&silences, offset, processed_duration),
    };

    let transcript = transcript::ensure_transcript(options, &options.output)?;
    let transcript =
        transcript.map(|segments| slice_segments(&segments, offset, processed_duration));

    let mut candidates = selection::select_candidates(&media_info, transcript.as_deref(), options);
    if candidates.is_empty() {
        return Err("no clip candidates found".to_owned());
    }
    if offset != 0.0 {
        shift_candidates(&mut candidates, offset);
    }

    let rendered = render::render_clips(options, &candidates);
    let clips = rendered
        .into_iter()
        .map(|clip| generated_clip(clip, &candidates))
        .collect();

    Ok(Generation {
        duration,
        processed_duration,
        clips,
    })
}

fn generated_clip(clip: RenderedClip, candidates: &[selection::Candidate]) -> GeneratedClip {
    let text = candidates
        .get(clip.index)
        .and_then(|candidate| candidate_text(&candidate.segments));
    GeneratedClip {
        file: clip.file,
        start: clip.start,
        end: clip.end,
        score: clip.score,
        reason: clip.reason,
        text,
        error: clip.error,
    }
}

/// Join a candidate's transcript segments into one caption-sized line.
pub fn candidate_text(segments: &[Segment]) -> Option<String> {
    let text = segments
        .iter()
        .map(|segment| segment.text.trim())
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    (!text.is_empty()).then_some(text)
}

/// Keep the silences that overlap the processed part and move them to its origin.
pub fn slice_silences(silences: &[Silence], offset: f64, length: f64) -> Vec<Silence> {
    let end = offset + length;
    silences
        .iter()
        .filter(|silence| silence.end > offset && silence.start < end)
        .filter_map(|silence| {
            let start = (silence.start.max(offset) - offset).clamp(0.0, length);
            let end = (silence.end.min(end) - offset).clamp(0.0, length);
            (end - start >= 0.01).then_some(Silence { start, end })
        })
        .collect()
}

/// Keep the transcript segments that overlap the processed part.
pub fn slice_segments(segments: &[Segment], offset: f64, length: f64) -> Vec<Segment> {
    let end = offset + length;
    segments
        .iter()
        .filter(|segment| segment.end > offset && segment.start < end)
        .map(|segment| Segment {
            start: (segment.start - offset).clamp(0.0, length),
            end: (segment.end - offset).clamp(0.0, length),
            text: segment.text.clone(),
        })
        .filter(|segment| segment.end > segment.start)
        .collect()
}

/// Move candidates from the processed part's timeline onto the source's.
pub fn shift_candidates(candidates: &mut [selection::Candidate], offset: f64) {
    if offset == 0.0 {
        return;
    }
    for candidate in candidates {
        candidate.start += offset;
        candidate.end += offset;
        for segment in &mut candidate.segments {
            segment.start += offset;
            segment.end += offset;
        }
    }
}

/// Default destination for one task's renders.
pub fn task_output_dir(clips_dir: &str, task_id: &str) -> PathBuf {
    PathBuf::from(clips_dir).join(task_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::selection::Candidate;

    fn silence(start: f64, end: f64) -> Silence {
        Silence { start, end }
    }

    fn segment(start: f64, end: f64, text: &str) -> Segment {
        Segment {
            start,
            end,
            text: text.to_owned(),
        }
    }

    #[test]
    fn slices_silences_to_the_range_and_moves_them_to_zero() {
        let silences = vec![
            silence(10.0, 11.0),
            silence(14.0, 15.0),
            silence(19.0, 21.0),
        ];
        let sliced = slice_silences(&silences, 12.0, 8.0);
        assert_eq!(sliced, vec![silence(2.0, 3.0), silence(7.0, 8.0)]);
    }

    #[test]
    fn slices_segments_and_drops_ones_outside_the_range() {
        let segments = vec![
            segment(0.0, 4.0, "before"),
            segment(10.0, 13.0, "inside"),
            segment(21.0, 24.0, "after"),
        ];
        let sliced = slice_segments(&segments, 12.0, 8.0);
        assert_eq!(sliced.len(), 1);
        assert_eq!(sliced[0].start, 0.0);
        assert_eq!(sliced[0].end, 1.0);
        assert_eq!(sliced[0].text, "inside");
    }

    #[test]
    fn shifts_candidates_and_their_segments_onto_the_source_timeline() {
        let mut candidates = vec![Candidate {
            start: 1.0,
            end: 6.0,
            score: 7.0,
            reason: "local".to_owned(),
            segments: vec![segment(1.0, 2.0, "hello")],
        }];
        shift_candidates(&mut candidates, 12.0);
        assert_eq!(candidates[0].start, 13.0);
        assert_eq!(candidates[0].end, 18.0);
        assert_eq!(candidates[0].segments[0].start, 13.0);
        assert_eq!(candidates[0].segments[0].end, 14.0);
    }

    #[test]
    fn joins_candidate_text_and_skips_empty_segments() {
        let segments = vec![
            segment(0.0, 1.0, "  "),
            segment(1.0, 2.0, "Hello"),
            segment(2.0, 3.0, "world. "),
        ];
        assert_eq!(candidate_text(&segments).as_deref(), Some("Hello world."));
        assert_eq!(candidate_text(&[]), None);
    }
}
