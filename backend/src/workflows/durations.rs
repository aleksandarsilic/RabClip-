//! Lengths, counts and source minimums for every workflow.
//!
//! All lengths are seconds of speech after cleanup, as estimated by
//! `UnitIndex.speech_seconds`. The task's `clip_length` chip means part length
//! for a series, total length for a recap or trailer, and per-clip length for
//! highlights and topic clips.

use crate::clip_duration::{self, ClipLengthError};

pub const SERIES_MIN_PARTS: usize = 2;
pub const SERIES_MAX_PARTS: usize = 10;
/// An explicit part count needs this much source per part minimum: the story
/// rarely fills the whole video (intros, sponsor reads, outros).
pub const SERIES_SOURCE_HEADROOM: f64 = 1.25;
/// Render safety cap for any planned segment, whatever its budget says.
pub const WORKFLOW_RENDER_HARD_MAX_SECONDS: f64 = 185.0;
/// Planned clips may run this much past their budget maximum before the render
/// cap trims them. Planners never rely on it.
pub const RENDER_CAP_PADDING_SECONDS: f64 = 5.0;

/// Shortest source (seconds) each workflow accepts, checked at the API before
/// charging and again in the worker when the API had no duration.
pub const MIN_SOURCE_SECONDS: [(&str, u32); 5] = [
    ("highlights", 0),
    ("series", 120),
    ("topic", 60),
    ("recap", 180),
    ("trailer", 180),
];

/// A length window in seconds of speech.
///
/// `min`/`max` are hard limits, `ideal_min`/`ideal_max` the range a planner
/// aims for, and `render_cap` the renderer's safety cap. Recap and trailer
/// budgets have a `target` total; `shortened` marks a recap target reduced to
/// fit a short source (plan note TARGET_SHORTENED).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Budget {
    pub min: f64,
    pub ideal_min: f64,
    pub ideal_max: f64,
    pub max: f64,
    pub render_cap: f64,
    pub target: Option<f64>,
    pub shortened: bool,
}

impl Budget {
    /// A budget without a recap/trailer target.
    pub fn new(min: f64, ideal_min: f64, ideal_max: f64, max: f64, render_cap: f64) -> Self {
        Self {
            min,
            ideal_min,
            ideal_max,
            max,
            render_cap,
            target: None,
            shortened: false,
        }
    }

    /// The single length to grow toward: the target, else the ideal midpoint.
    pub fn ideal(&self) -> f64 {
        match self.target {
            Some(target) => target,
            None => rounded((self.ideal_min + self.ideal_max) / 2.0),
        }
    }

    pub fn maximum(&self) -> f64 {
        self.max
    }

    pub fn minimum(&self) -> f64 {
        self.min
    }

    pub fn contains(&self, seconds: f64) -> bool {
        self.min <= seconds && seconds <= self.max
    }
}

/// clip_length -> (min, ideal_min, ideal_max, max, render_cap).
const SERIES_PARTS: [(&str, [f64; 5]); 4] = [
    ("auto", [45.0, 60.0, 100.0, 150.0, 155.0]),
    ("short", [30.0, 35.0, 50.0, 60.0, 65.0]),
    ("medium", [45.0, 55.0, 80.0, 90.0, 95.0]),
    ("long", [90.0, 100.0, 150.0, 175.0, 180.0]),
];
const RECAP_TARGETS: [(&str, f64); 3] = [("short", 45.0), ("medium", 75.0), ("long", 120.0)];
/// Auto recap target by source length: (source seconds up to, target).
const RECAP_AUTO_TARGETS: [(f64, f64); 3] = [(600.0, 45.0), (1800.0, 60.0), (5400.0, 90.0)];
const RECAP_AUTO_LONGEST: f64 = 120.0;
const TRAILER_TARGETS: [(&str, f64); 4] = [
    ("auto", 30.0),
    ("short", 20.0),
    ("medium", 40.0),
    ("long", 60.0),
];

/// Why a workflow budget could not be built.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BudgetError {
    #[error(transparent)]
    ClipLength(#[from] ClipLengthError),
    #[error("Unknown workflow: {0}")]
    UnknownWorkflow(String),
}

fn rounded(value: f64) -> f64 {
    // Python's round() breaks ties to even; multiply so one decimal remains.
    (value * 10.0).round_ties_even() / 10.0
}

fn series_part_values(clip_length: &str) -> Result<[f64; 5], ClipLengthError> {
    let name = clip_duration::validate_clip_length_str(clip_length)?;
    Ok(SERIES_PARTS
        .iter()
        .find(|(key, _)| *key == name)
        .map(|(_, values)| *values)
        .expect("validated clip length exists"))
}

/// Length of one series part.
pub fn part_budget(clip_length: &str) -> Result<Budget, ClipLengthError> {
    let [low, ideal_low, ideal_high, high, cap] = series_part_values(clip_length)?;
    Ok(Budget::new(low, ideal_low, ideal_high, high, cap))
}

/// Recap total target and whether it was shortened to fit a short source.
///
/// `target_seconds` is the creator's exact length, in place of the chip.
pub fn recap_target(
    clip_length: &str,
    source_seconds: f64,
    target_seconds: Option<f64>,
) -> Result<(f64, bool), ClipLengthError> {
    let clip_length = clip_duration::validate_clip_length_str(clip_length)?;
    let target = if let Some(target) = target_seconds {
        target
    } else if clip_length == "auto" {
        RECAP_AUTO_TARGETS
            .iter()
            .find(|(limit, _)| source_seconds <= *limit)
            .map(|(_, value)| *value)
            .unwrap_or(RECAP_AUTO_LONGEST)
    } else {
        RECAP_TARGETS
            .iter()
            .find(|(key, _)| *key == clip_length)
            .map(|(_, value)| *value)
            .expect("validated clip length exists")
    };
    if source_seconds > 0.0 && target > 0.6 * source_seconds {
        return Ok(((0.4 * source_seconds).round_ties_even().max(30.0), true));
    }
    Ok((target, false))
}

/// Total length of the one recap clip: window [0.85·T, 1.15·T].
pub fn recap_budget(
    clip_length: &str,
    source_seconds: f64,
    target_seconds: Option<f64>,
) -> Result<Budget, ClipLengthError> {
    let (target, shortened) = recap_target(clip_length, source_seconds, target_seconds)?;
    Ok(Budget {
        min: rounded(0.85 * target),
        ideal_min: rounded(0.95 * target),
        ideal_max: rounded(1.05 * target),
        max: rounded(1.15 * target),
        render_cap: rounded((1.15 * target + RENDER_CAP_PADDING_SECONDS).min(180.0)),
        target: Some(target),
        shortened,
    })
}

/// Total length of the one trailer clip: window [0.67·T, 1.1·T].
///
/// The floor is low on purpose: four lines on one thread beat a padded trailer.
/// `target_seconds` is the creator's exact length, in place of the chip.
pub fn trailer_budget(
    clip_length: &str,
    target_seconds: Option<f64>,
) -> Result<Budget, ClipLengthError> {
    let clip_length = clip_duration::validate_clip_length_str(clip_length)?;
    let target = target_seconds.unwrap_or_else(|| {
        TRAILER_TARGETS
            .iter()
            .find(|(key, _)| *key == clip_length)
            .map(|(_, value)| *value)
            .expect("validated clip length exists")
    });
    Ok(Budget {
        min: rounded(0.67 * target),
        ideal_min: rounded(0.9 * target),
        ideal_max: target,
        max: rounded(1.1 * target),
        render_cap: rounded(1.1 * target + RENDER_CAP_PADDING_SECONDS),
        target: Some(target),
        shortened: false,
    })
}

/// Length of one standalone clip (highlights, topic): the existing presets.
pub fn clip_budget(clip_length: &str) -> Result<Budget, ClipLengthError> {
    let preset = clip_duration::preset(&clip_duration::validate_clip_length_str(clip_length)?)
        .expect("validated preset exists");
    Ok(Budget::new(
        preset.minimum as f64,
        preset.ideal_minimum as f64,
        preset.ideal_maximum as f64,
        preset.maximum as f64,
        preset.maximum as f64 + RENDER_CAP_PADDING_SECONDS,
    ))
}

/// Length of one topic clip.
///
/// Auto allows a whole story (90 s): a clip that must make sense alone can't be
/// cut in half at 60 s. The fixed lengths keep their presets.
pub fn topic_budget(clip_length: &str) -> Result<Budget, ClipLengthError> {
    if clip_duration::validate_clip_length_str(clip_length)? == "auto" {
        return Ok(Budget::new(15.0, 30.0, 60.0, 90.0, 95.0));
    }
    clip_budget(clip_length)
}

/// The per-output budget for a workflow.
///
/// `source_seconds` matters for recap only; `target_seconds` for recap and
/// trailer.
pub fn workflow_budget(
    workflow: &str,
    clip_length: &str,
    source_seconds: f64,
    target_seconds: Option<f64>,
) -> Result<Budget, BudgetError> {
    match workflow {
        "series" => Ok(part_budget(clip_length)?),
        "recap" => Ok(recap_budget(clip_length, source_seconds, target_seconds)?),
        "trailer" => Ok(trailer_budget(clip_length, target_seconds)?),
        "topic" => Ok(topic_budget(clip_length)?),
        "highlights" => Ok(clip_budget(clip_length)?),
        other => Err(BudgetError::UnknownWorkflow(other.to_string())),
    }
}

/// Most parts an explicit count may ask for on a source this long (may be < 2).
pub fn max_series_parts(source_seconds: f64, clip_length: &str) -> Result<usize, ClipLengthError> {
    let per_part = part_budget(clip_length)?.min * SERIES_SOURCE_HEADROOM;
    let parts = (source_seconds / per_part).floor();
    Ok(parts.min(SERIES_MAX_PARTS as f64).max(0.0) as usize)
}

/// `GET /tasks/workflows`: part [min, max] per clip length.
pub fn series_lengths() -> Vec<(&'static str, [f64; 2])> {
    SERIES_PARTS
        .iter()
        .map(|(length, values)| (*length, [values[0], values[3]]))
        .collect()
}

/// `GET /tasks/workflows`: recap target per clip length (auto scales, so null).
pub fn recap_lengths() -> Vec<(&'static str, Option<f64>)> {
    let mut lengths = vec![("auto", None)];
    lengths.extend(
        RECAP_TARGETS
            .iter()
            .map(|(length, target)| (*length, Some(*target))),
    );
    lengths
}

/// `GET /tasks/workflows`: trailer target per clip length.
pub fn trailer_lengths() -> Vec<(&'static str, f64)> {
    TRAILER_TARGETS.to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values(budget: &Budget) -> [f64; 5] {
        [
            budget.min,
            budget.ideal_min,
            budget.ideal_max,
            budget.max,
            budget.render_cap,
        ]
    }

    #[test]
    fn part_budgets_match_the_chip() {
        let expectations = [
            ("auto", [45.0, 60.0, 100.0, 150.0, 155.0]),
            ("short", [30.0, 35.0, 50.0, 60.0, 65.0]),
            ("medium", [45.0, 55.0, 80.0, 90.0, 95.0]),
            ("long", [90.0, 100.0, 150.0, 175.0, 180.0]),
        ];
        for (clip_length, expected) in expectations {
            let budget = part_budget(clip_length).unwrap();
            assert_eq!(values(&budget), expected, "{clip_length}");
            assert_eq!(budget.maximum(), budget.max);
            assert_eq!(budget.minimum(), budget.min);
            assert_eq!(budget.ideal(), (expected[1] + expected[2]) / 2.0);
            assert!(budget.render_cap <= WORKFLOW_RENDER_HARD_MAX_SECONDS);
        }
    }

    #[test]
    fn recap_targets_scale_with_the_source() {
        let cases = [
            ("auto", 600.0, 45.0, false),
            ("auto", 601.0, 60.0, false),
            ("auto", 1800.0, 60.0, false),
            ("auto", 5400.0, 90.0, false),
            ("auto", 5401.0, 120.0, false),
            ("short", 100000.0, 45.0, false),
            ("medium", 100000.0, 75.0, false),
            ("long", 100000.0, 120.0, false),
        ];
        for (clip_length, source, target, shortened) in cases {
            assert_eq!(
                recap_target(clip_length, source, None).unwrap(),
                (target, shortened),
                "{clip_length} {source}"
            );
        }
        // A target close to the source is shortened to fit it.
        let (target, shortened) = recap_target("long", 100.0, Some(120.0)).unwrap();
        assert_eq!((target, shortened), (40.0, true));
        // An explicit target skips the chip and source scaling ceiling check.
        assert_eq!(
            recap_target("short", 100000.0, Some(50.0)).unwrap(),
            (50.0, false)
        );
    }

    #[test]
    fn recap_budget_wraps_the_target() {
        for (clip_length, source, target, shortened) in
            [("auto", 600.0, 45.0, false), ("auto", 50.0, 30.0, true)]
        {
            let budget = recap_budget(clip_length, source, None).unwrap();
            assert_eq!(budget.target, Some(target));
            assert_eq!(budget.shortened, shortened);
            assert_eq!(budget.ideal(), target);
            assert_eq!(budget.min, rounded(0.85 * target));
            assert_eq!(budget.max, rounded(1.15 * target));
            assert_eq!(
                budget.render_cap,
                rounded((1.15 * target + RENDER_CAP_PADDING_SECONDS).min(180.0))
            );
            assert!(budget.min <= budget.ideal_min);
            assert!(budget.ideal_min <= target);
            assert!(target <= budget.ideal_max);
            assert!(budget.ideal_max <= budget.max);
        }
    }

    #[test]
    fn trailer_budgets_keep_their_targets() {
        for (clip_length, target) in [
            ("auto", 30.0),
            ("short", 20.0),
            ("medium", 40.0),
            ("long", 60.0),
        ] {
            let budget = trailer_budget(clip_length, None).unwrap();
            assert_eq!(budget.target, Some(target));
            assert_eq!(budget.min, rounded(0.67 * target));
            assert_eq!(budget.max, rounded(1.1 * target));
            assert_eq!(
                budget.render_cap,
                rounded(1.1 * target + RENDER_CAP_PADDING_SECONDS)
            );
            assert!(budget.contains(target));
            assert!(!budget.contains(budget.max + 0.1));
        }
        let exact = trailer_budget("auto", Some(25.0)).unwrap();
        assert_eq!(exact.target, Some(25.0));
    }

    #[test]
    fn topic_and_highlights_use_the_clip_presets() {
        let long = workflow_budget("topic", "long", 0.0, None).unwrap();
        assert_eq!(values(&long), [60.0, 75.0, 110.0, 120.0, 125.0]);
        assert_eq!(
            workflow_budget("highlights", "auto", 0.0, None).unwrap(),
            clip_budget("auto").unwrap()
        );
        let auto = workflow_budget("topic", "auto", 0.0, None).unwrap();
        assert_eq!(values(&auto), [15.0, 30.0, 60.0, 90.0, 95.0]);
        assert_eq!(
            topic_budget("short").unwrap(),
            clip_budget("short").unwrap()
        );
        assert_eq!(
            workflow_budget("series", "short", 0.0, None).unwrap(),
            part_budget("short").unwrap()
        );
        assert!(workflow_budget("bogus", "auto", 0.0, None).is_err());
        assert!(part_budget("custom").is_err());
    }

    #[test]
    fn series_part_limits() {
        assert_eq!((SERIES_MIN_PARTS, SERIES_MAX_PARTS), (2, 10));
        assert_eq!(max_series_parts(300.0, "auto").unwrap(), 5);
        assert_eq!(max_series_parts(100000.0, "short").unwrap(), 10);
        assert_eq!(max_series_parts(100.0, "long").unwrap(), 0);
    }

    #[test]
    fn lengths_lists_match_the_contract() {
        assert_eq!(
            series_lengths(),
            vec![
                ("auto", [45.0, 150.0]),
                ("short", [30.0, 60.0]),
                ("medium", [45.0, 90.0]),
                ("long", [90.0, 175.0]),
            ]
        );
        assert_eq!(
            recap_lengths(),
            vec![
                ("auto", None),
                ("short", Some(45.0)),
                ("medium", Some(75.0)),
                ("long", Some(120.0)),
            ]
        );
        assert_eq!(
            trailer_lengths(),
            vec![
                ("auto", 30.0),
                ("short", 20.0),
                ("medium", 40.0),
                ("long", 60.0),
            ]
        );
    }

    #[test]
    fn minimum_sources_are_checked_before_charging() {
        let minimum = |workflow: &str| {
            MIN_SOURCE_SECONDS
                .iter()
                .find(|(key, _)| *key == workflow)
                .map(|(_, seconds)| *seconds)
        };
        assert_eq!(minimum("highlights"), Some(0));
        assert_eq!(minimum("series"), Some(120));
        assert_eq!(minimum("topic"), Some(60));
        assert_eq!(minimum("recap"), Some(180));
        assert_eq!(minimum("trailer"), Some(180));
    }
}
