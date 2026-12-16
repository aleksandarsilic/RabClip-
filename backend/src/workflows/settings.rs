//! Advanced workflow settings: one declarative registry.
//!
//! Every setting a creator can change under "Advanced" lives here: its type,
//! default, bounds and the workflows it applies to. `GET /tasks/workflows`
//! publishes this as a schema so clients render the menu without knowing the list.
//!
//! A task stores only what differs from the defaults, under
//! `workflow_options.advanced`. So a request with nothing changed, its stored
//! options and its plan fingerprint are exactly what they were before this file.

use serde_json::{json, Map, Value};

use crate::workflows::errors::WorkflowRequestError;

/// A stored advanced value: bool, int or enum string.
pub type SettingValue = Value;

pub const PLANNED_WORKFLOWS: [&str; 4] = ["series", "topic", "recap", "trailer"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingKind {
    Bool,
    Int,
    Enum,
}

impl SettingKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bool => "bool",
            Self::Int => "int",
            Self::Enum => "enum",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Setting {
    pub key: &'static str,
    pub kind: SettingKind,
    /// `None` means automatic (ints only).
    pub default: Option<SettingValue>,
    pub choices: &'static [&'static str],
    pub minimum: Option<i64>,
    pub maximum: Option<i64>,
}

impl Setting {
    pub fn schema(&self) -> Value {
        let mut out = Map::new();
        out.insert("key".to_string(), json!(self.key));
        out.insert("type".to_string(), json!(self.kind.as_str()));
        out.insert(
            "default".to_string(),
            self.default.clone().unwrap_or(Value::Null),
        );
        if !self.choices.is_empty() {
            out.insert("choices".to_string(), json!(self.choices));
        }
        if self.kind == SettingKind::Int {
            out.insert("min".to_string(), json!(self.minimum));
            out.insert("max".to_string(), json!(self.maximum));
        }
        Value::Object(out)
    }

    pub fn valid(&self, value: &SettingValue) -> bool {
        match self.kind {
            SettingKind::Bool => value.is_boolean(),
            SettingKind::Enum => value
                .as_str()
                .is_some_and(|text| self.choices.contains(&text)),
            SettingKind::Int => value.as_i64().is_some_and(|number| {
                number >= self.minimum.unwrap_or(0) && number <= self.maximum.unwrap_or(0)
            }),
        }
    }

    fn same_as_default(&self, value: &SettingValue) -> bool {
        self.default.as_ref() == Some(value)
    }
}

const fn setting(
    key: &'static str,
    kind: SettingKind,
    default: Option<SettingValue>,
    choices: &'static [&'static str],
    minimum: Option<i64>,
    maximum: Option<i64>,
) -> Setting {
    Setting {
        key,
        kind,
        default,
        choices,
        minimum,
        maximum,
    }
}

fn build_registry() -> Vec<(&'static str, Vec<Setting>)> {
    let hook_title = setting(
        "hook_title",
        SettingKind::Bool,
        Some(json!(true)),
        &[],
        None,
        None,
    );
    let junctions = setting(
        "junction_style",
        SettingKind::Enum,
        Some(json!("auto")),
        &["auto", "soft", "hard"],
        None,
        None,
    );
    let shared = [hook_title.clone(), junctions.clone()];
    let mut registry = vec![
        (
            "highlights",
            vec![setting(
                "max_clips",
                SettingKind::Int,
                None,
                &[],
                Some(1),
                Some(10),
            )],
        ),
        (
            "series",
            vec![
                setting(
                    "cold_open",
                    SettingKind::Bool,
                    Some(json!(false)),
                    &[],
                    None,
                    None,
                ),
                setting(
                    "part_labels",
                    SettingKind::Bool,
                    Some(json!(true)),
                    &[],
                    None,
                    None,
                ),
                setting(
                    "endings",
                    SettingKind::Enum,
                    Some(json!("cliffhanger")),
                    &["cliffhanger", "natural"],
                    None,
                    None,
                ),
                setting(
                    "coverage",
                    SettingKind::Enum,
                    Some(json!("best_chapters")),
                    &["best_chapters", "start_to_finish"],
                    None,
                    None,
                ),
                shared[0].clone(),
                shared[1].clone(),
            ],
        ),
        (
            "topic",
            vec![
                setting("max_clips", SettingKind::Int, None, &[], Some(1), Some(15)),
                setting(
                    "match",
                    SettingKind::Enum,
                    Some(json!("broad")),
                    &["broad", "strict"],
                    None,
                    None,
                ),
                shared[0].clone(),
                shared[1].clone(),
            ],
        ),
        (
            "recap",
            vec![
                setting(
                    "on_screen_points",
                    SettingKind::Bool,
                    Some(json!(true)),
                    &[],
                    None,
                    None,
                ),
                setting(
                    "target_seconds",
                    SettingKind::Int,
                    None,
                    &[],
                    Some(30),
                    Some(150),
                ),
                setting("max_points", SettingKind::Int, None, &[], Some(2), Some(12)),
                setting(
                    "coverage",
                    SettingKind::Enum,
                    Some(json!("whole_video")),
                    &["whole_video", "best_moments"],
                    None,
                    None,
                ),
                shared[0].clone(),
                shared[1].clone(),
            ],
        ),
        (
            "trailer",
            vec![
                // Six beats of at most 10 s: a longer trailer could never fill its window.
                setting(
                    "target_seconds",
                    SettingKind::Int,
                    None,
                    &[],
                    Some(20),
                    Some(60),
                ),
                setting(
                    "spoilers",
                    SettingKind::Enum,
                    Some(json!("strict")),
                    &["strict", "relaxed"],
                    None,
                    None,
                ),
                setting(
                    "ending",
                    SettingKind::Enum,
                    Some(json!("auto")),
                    &["auto", "question"],
                    None,
                    None,
                ),
                shared[0].clone(),
                shared[1].clone(),
            ],
        ),
    ];
    registry.sort_by_key(|(left, _)| *left);
    registry
}

static REGISTRY: std::sync::LazyLock<Vec<(&'static str, Vec<Setting>)>> =
    std::sync::LazyLock::new(build_registry);

fn registry() -> &'static [(&'static str, Vec<Setting>)] {
    &REGISTRY
}

fn settings_for(workflow: &str) -> &[Setting] {
    registry()
        .iter()
        .find(|(name, _)| *name == workflow)
        .map(|(_, settings)| settings.as_slice())
        .unwrap_or(&[])
}

fn all_keys() -> std::collections::BTreeSet<&'static str> {
    registry()
        .iter()
        .flat_map(|(_, settings)| settings.iter().map(|setting| setting.key))
        .collect()
}

pub fn settings_schema(workflow: &str) -> Vec<Value> {
    settings_for(workflow).iter().map(Setting::schema).collect()
}

/// The creator's default for `key`, when the workflow has that setting.
pub fn default_of(workflow: &str, key: &str) -> Option<SettingValue> {
    settings_for(workflow)
        .iter()
        .find(|setting| setting.key == key)
        .and_then(|setting| setting.default.clone())
}

fn invalid(key: &str) -> WorkflowRequestError {
    let mut details = Map::new();
    details.insert("setting".to_string(), json!(key));
    WorkflowRequestError::new(
        "INVALID_WORKFLOW_SETTING",
        format!("That value isn't supported for {key}."),
    )
    .with_details(details)
}

fn integral_float(value: &SettingValue) -> Option<i64> {
    let number = value.as_f64()?;
    if number.is_finite() && number.fract() == 0.0 {
        Some(number as i64)
    } else {
        None
    }
}

/// Strict read at the API (422 before any charge).
///
/// A key no workflow has is rejected. A key another workflow has is dropped,
/// like every other option that doesn't apply to the chosen workflow. Null
/// means the default. Defaults are not stored.
// The rejection carries a client-facing code, message and details map, so it is
// larger than clippy's threshold. That shape is the API contract; boxing it here
// would only push the allocation onto every caller.
#[allow(clippy::result_large_err)]
pub fn parse_settings(
    workflow: &str,
    raw: Option<&Value>,
) -> Result<Map<String, SettingValue>, WorkflowRequestError> {
    let Some(raw) = raw else {
        return Ok(Map::new());
    };
    let Some(raw) = raw.as_object() else {
        return Err(WorkflowRequestError::new(
            "INVALID_WORKFLOW_OPTIONS",
            "workflow_options.advanced must be an object.",
        ));
    };
    let known = settings_for(workflow);
    let keys = all_keys();
    let mut out = Map::new();
    for (key, value) in raw {
        if !keys.contains(key.as_str()) {
            return Err(invalid(key));
        }
        let Some(setting) = known.iter().find(|setting| setting.key == key) else {
            continue;
        };
        if value.is_null() {
            continue;
        }
        let value = if setting.kind == SettingKind::Int {
            integral_float(value).map_or_else(|| value.clone(), |number| json!(number))
        } else {
            value.clone()
        };
        if !setting.valid(&value) {
            return Err(invalid(key));
        }
        if !setting.same_as_default(&value) {
            out.insert(key.clone(), value);
        }
    }
    Ok(out)
}

/// Lenient read in the worker: anything unknown, invalid or default is dropped.
/// Never raises.
pub fn read_settings(workflow: Option<&str>, raw: Option<&Value>) -> Map<String, SettingValue> {
    let Some(raw) = raw else {
        return Map::new();
    };
    let Some(raw) = raw.as_object() else {
        return Map::new();
    };
    let mut out = Map::new();
    match workflow {
        None => {
            let keys = all_keys();
            for (key, value) in raw {
                if keys.contains(key.as_str()) && !value.is_null() {
                    out.insert(key.clone(), value.clone());
                }
            }
        }
        Some(workflow) => {
            let known = settings_for(workflow);
            for (key, value) in raw {
                if let Some(setting) = known.iter().find(|setting| setting.key == key) {
                    if setting.valid(value) && !setting.same_as_default(value) {
                        out.insert(key.clone(), value.clone());
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn the_registry_publishes_every_setting() {
        let schema = settings_schema("series");
        let series: BTreeSet<&str> = schema
            .iter()
            .filter_map(|item| item["key"].as_str())
            .collect();
        for key in [
            "cold_open",
            "part_labels",
            "endings",
            "coverage",
            "hook_title",
            "junction_style",
        ] {
            assert!(series.contains(key), "{key}");
        }
        assert!(settings_schema("highlights").contains(&json!({
            "key": "max_clips", "type": "int", "default": Value::Null, "min": 1, "max": 10
        })));
        assert!(settings_schema("").is_empty());
        assert_eq!(default_of("series", "part_labels"), Some(json!(true)));
        assert_eq!(default_of("series", "max_clips"), None);
    }

    #[test]
    fn parsing_drops_defaults_and_nulls() {
        let raw = json!({
            "cold_open": false,
            "endings": "cliffhanger",
            "part_labels": null,
            "coverage": "start_to_finish"
        });
        assert_eq!(
            parse_settings("series", Some(&raw)).unwrap(),
            json!({"coverage": "start_to_finish"})
                .as_object()
                .unwrap()
                .clone()
        );
        assert!(parse_settings("series", None).unwrap().is_empty());
    }

    #[test]
    fn parsing_rejects_unknown_and_invalid_values() {
        for raw in [
            json!({"nope": true}),
            json!({"cold_open": "yes"}),
            json!({"endings": "sometimes"}),
            json!({"target_seconds": 5}),
            json!({"target_seconds": 500}),
            json!({"target_seconds": true}),
            json!({"max_clips": 1.5}),
        ] {
            let workflow = if raw.get("max_clips").is_some() {
                "topic"
            } else if raw.get("target_seconds").is_some() {
                "recap"
            } else {
                "series"
            };
            let error = parse_settings(workflow, Some(&raw)).unwrap_err();
            assert_eq!(error.code, "INVALID_WORKFLOW_SETTING", "{raw}");
            assert_eq!(error.status, 422);
        }
        assert_eq!(
            parse_settings("series", Some(&json!(["cold_open"])))
                .unwrap_err()
                .code,
            "INVALID_WORKFLOW_OPTIONS"
        );
    }

    #[test]
    fn a_setting_of_another_workflow_is_dropped_and_float_ints_convert() {
        let raw = json!({"cold_open": true});
        assert!(parse_settings("recap", Some(&raw)).unwrap().is_empty());
        assert_eq!(
            parse_settings("topic", Some(&json!({"max_clips": 3.0}))).unwrap(),
            json!({"max_clips": 3}).as_object().unwrap().clone()
        );
    }

    #[test]
    fn the_worker_reads_leniently() {
        assert_eq!(
            read_settings(
                Some("series"),
                Some(
                    &json!({"cold_open": true, "nope": 1, "endings": "sometimes", "part_labels": true})
                )
            ),
            json!({"cold_open": true}).as_object().unwrap().clone()
        );
        assert!(read_settings(Some("series"), Some(&json!("garbage"))).is_empty());
        assert_eq!(
            Value::Object(read_settings(
                None,
                Some(&json!({"target_seconds": 9999, "max_points": 4, "cold_open": true}))
            )),
            json!({"cold_open": true, "max_points": 4, "target_seconds": 9999})
        );
    }
}
