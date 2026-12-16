//! Task-specific clip length presets shared by selection and rendering.

use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClipDuration {
    pub minimum: i64,
    pub maximum: i64,
    pub ideal_minimum: i64,
    pub ideal_maximum: i64,
}

pub const CLIP_DURATIONS: [(&str, ClipDuration); 4] = [
    (
        "auto",
        ClipDuration {
            minimum: 15,
            maximum: 60,
            ideal_minimum: 25,
            ideal_maximum: 50,
        },
    ),
    // Ideal maxima leave room for the sentence rewind/extension before the cap.
    (
        "short",
        ClipDuration {
            minimum: 15,
            maximum: 30,
            ideal_minimum: 18,
            ideal_maximum: 25,
        },
    ),
    (
        "medium",
        ClipDuration {
            minimum: 30,
            maximum: 60,
            ideal_minimum: 35,
            ideal_maximum: 55,
        },
    ),
    (
        "long",
        ClipDuration {
            minimum: 60,
            maximum: 120,
            ideal_minimum: 75,
            ideal_maximum: 110,
        },
    ),
];

pub fn preset(value: &str) -> Option<ClipDuration> {
    CLIP_DURATIONS
        .iter()
        .find(|(name, _)| *name == value)
        .map(|(_, duration)| *duration)
}

/// Reject anything that is not one of the four preset names.
pub fn validate_clip_length(value: &Value) -> Result<String, ClipLengthError> {
    match value.as_str() {
        Some(name) => validate_clip_length_str(name),
        None => Err(ClipLengthError),
    }
}

/// String form of [`validate_clip_length`], for callers that already have text.
pub fn validate_clip_length_str(name: &str) -> Result<String, ClipLengthError> {
    if preset(name).is_some() {
        Ok(name.to_string())
    } else {
        Err(ClipLengthError)
    }
}

/// Stored task settings fall back to Auto instead of failing the job.
pub fn normalize_clip_length(value: &Value) -> String {
    match value.as_str() {
        Some(name) if preset(name).is_some() => name.to_string(),
        _ => "auto".to_string(),
    }
}

pub fn clip_duration(value: &str) -> Result<ClipDuration, ClipLengthError> {
    let name = validate_clip_length(&Value::String(value.to_string()))?;
    Ok(preset(&name).expect("validated preset exists"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("clip_length must be auto, short, medium, or long")]
pub struct ClipLengthError;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn presets_match_the_python_table() {
        assert_eq!(
            preset("auto"),
            Some(ClipDuration {
                minimum: 15,
                maximum: 60,
                ideal_minimum: 25,
                ideal_maximum: 50
            })
        );
        assert_eq!(
            preset("short"),
            Some(ClipDuration {
                minimum: 15,
                maximum: 30,
                ideal_minimum: 18,
                ideal_maximum: 25
            })
        );
        assert_eq!(
            preset("medium"),
            Some(ClipDuration {
                minimum: 30,
                maximum: 60,
                ideal_minimum: 35,
                ideal_maximum: 55
            })
        );
        assert_eq!(
            preset("long"),
            Some(ClipDuration {
                minimum: 60,
                maximum: 120,
                ideal_minimum: 75,
                ideal_maximum: 110
            })
        );
    }

    #[test]
    fn validation_rejects_unknown_and_non_string_values() {
        for value in [
            json!("tiny"),
            json!(3),
            json!(null),
            json!(true),
            json!(["auto"]),
        ] {
            assert_eq!(validate_clip_length(&value), Err(ClipLengthError));
        }
        assert_eq!(
            validate_clip_length(&json!("medium")).as_deref(),
            Ok("medium")
        );
    }

    #[test]
    fn normalization_falls_back_to_auto() {
        assert_eq!(normalize_clip_length(&json!("long")), "long");
        assert_eq!(normalize_clip_length(&json!("tiny")), "auto");
        assert_eq!(normalize_clip_length(&json!(3)), "auto");
        assert_eq!(normalize_clip_length(&json!(null)), "auto");
    }

    #[test]
    fn clip_duration_returns_the_preset() {
        assert_eq!(clip_duration("short"), Ok(preset("short").unwrap()));
        assert_eq!(clip_duration("tiny"), Err(ClipLengthError));
    }
}
