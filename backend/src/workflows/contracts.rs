//! Shared workflow contracts. Every workflow codes against these.
//!
//! A task stores the workflow it was made for, the options the creator chose
//! (`tasks.workflow_options`) and the clip length. Everything downstream — the
//! API gate, the planner, the renderer — reads the same [`WorkflowSpec`].
//!
//! Plans are cached under a fingerprint of exactly those inputs. The payload is
//! canonical JSON (sorted keys, no whitespace), so the same spec always hashes
//! to the same plan key on every machine and in every language. `advanced`
//! settings only enter the payload when a creator changed one, which keeps
//! plans cached before settings existed valid.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use serde_json::{json, Map, Value};

use crate::clip_duration::normalize_clip_length;
use crate::workflows::durations::{SERIES_MAX_PARTS, SERIES_MIN_PARTS};
use crate::workflows::settings::{default_of, read_settings, SettingValue};

/// Every workflow id, in menu order.
pub const WORKFLOWS: [&str; 5] = ["highlights", "series", "topic", "recap", "trailer"];

/// Bump to invalidate cached plans (not transcripts).
pub const WORKFLOW_PLAN_VERSION: &str = "wf-v1";

/// Bump to invalidate cached outlines.
pub const OUTLINE_VERSION: &str = "outline-v2";

/// A workflow id as a value, so the compiler keeps the five names honest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Workflow {
    Highlights,
    Series,
    Topic,
    Recap,
    Trailer,
}

impl Workflow {
    pub const ALL: [Self; 5] = [
        Self::Highlights,
        Self::Series,
        Self::Topic,
        Self::Recap,
        Self::Trailer,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Highlights => "highlights",
            Self::Series => "series",
            Self::Topic => "topic",
            Self::Recap => "recap",
            Self::Trailer => "trailer",
        }
    }

    pub fn from_id(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|workflow| workflow.as_str() == value)
    }
}

impl std::fmt::Display for Workflow {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Options a creator chose, already normalized by the API.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct WorkflowOptions {
    /// Topic workflow only; already normalized.
    pub topic: String,
    /// Series only; `None` = auto.
    pub part_count: Option<usize>,
    /// Any workflow; already normalized.
    pub instructions: String,
    /// Only non-default values, keyed by setting (see `settings`).
    pub advanced: Map<String, SettingValue>,
}

impl WorkflowOptions {
    /// Canonical, sorted, no empty values. Stored in `tasks.workflow_options`.
    pub fn to_json(&self) -> Map<String, Value> {
        let mut out = Map::new();
        if !self.advanced.is_empty() {
            let mut sorted = self.advanced.clone();
            sorted.sort_keys();
            out.insert("advanced".to_string(), Value::Object(sorted));
        }
        if !self.instructions.is_empty() {
            out.insert(
                "instructions".to_string(),
                Value::String(self.instructions.clone()),
            );
        }
        if let Some(part_count) = self.part_count {
            out.insert("part_count".to_string(), json!(part_count));
        }
        if !self.topic.is_empty() {
            out.insert("topic".to_string(), Value::String(self.topic.clone()));
        }
        out
    }

    /// Lenient: unknown keys ignored, bad types dropped. Never fails.
    ///
    /// A JSON string is accepted too, because MCP clients and older rows stored
    /// the options as text.
    pub fn from_json(raw: &Value) -> Self {
        if let Value::String(text) = raw {
            return match serde_json::from_str::<Value>(text) {
                Ok(parsed) => Self::from_json(&parsed),
                Err(_) => Self::default(),
            };
        }
        let Some(object) = raw.as_object() else {
            return Self::default();
        };
        let topic = object
            .get("topic")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let instructions = object
            .get("instructions")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        Self {
            topic: topic.to_string(),
            part_count: part_count(object.get("part_count")),
            instructions: instructions.to_string(),
            advanced: read_settings(None, object.get("advanced")),
        }
    }

    /// Drop the options that do not apply to `workflow`.
    pub fn for_workflow(&self, workflow: Workflow) -> Self {
        let advanced = Value::Object(self.advanced.clone());
        Self {
            topic: if workflow == Workflow::Topic {
                self.topic.clone()
            } else {
                String::new()
            },
            part_count: if workflow == Workflow::Series {
                self.part_count
            } else {
                None
            },
            instructions: self.instructions.clone(),
            advanced: read_settings(Some(workflow.as_str()), Some(&advanced)),
        }
    }
}

/// `part_count`: an integer 2-10. Bools and floats are not counts.
fn part_count(value: Option<&Value>) -> Option<usize> {
    let number = value?.as_u64()?;
    let number = usize::try_from(number).ok()?;
    (SERIES_MIN_PARTS..=SERIES_MAX_PARTS)
        .contains(&number)
        .then_some(number)
}

/// A workflow, its options and the clip length: everything the plan depends on.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkflowSpec {
    pub workflow: Workflow,
    pub options: WorkflowOptions,
    /// `auto`, `short`, `medium` or `long`.
    pub clip_length: String,
}

impl WorkflowSpec {
    /// Highlights without instructions or settings: the original pipeline.
    pub fn legacy(&self) -> bool {
        self.workflow == Workflow::Highlights
            && self.options.instructions.is_empty()
            && self.options.advanced.is_empty()
    }

    /// The creator's value for an advanced setting, else its default.
    pub fn setting(&self, key: &str) -> Option<SettingValue> {
        self.options
            .advanced
            .get(key)
            .cloned()
            .or_else(|| default_of(self.workflow.as_str(), key))
    }

    pub fn uses_performance_context(&self) -> bool {
        matches!(self.workflow, Workflow::Highlights | Workflow::Topic)
    }

    /// Casefolded topic with collapsed whitespace.
    pub fn topic_key(&self) -> String {
        casefold(&self.options.topic)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// sha256 of canonical JSON: workflow, [`WORKFLOW_PLAN_VERSION`],
    /// clip_length, topic_key, part_count, sha256(instructions)[:16], and any
    /// non-default settings.
    pub fn fingerprint(&self) -> String {
        let mut payload = Map::new();
        payload.insert(
            "workflow".to_string(),
            Value::String(self.workflow.as_str().to_string()),
        );
        payload.insert(
            "version".to_string(),
            Value::String(WORKFLOW_PLAN_VERSION.to_string()),
        );
        payload.insert(
            "clip_length".to_string(),
            Value::String(self.clip_length.clone()),
        );
        payload.insert("topic".to_string(), Value::String(self.topic_key()));
        payload.insert(
            "part_count".to_string(),
            self.options
                .part_count
                .map_or(Value::Null, |count| json!(count)),
        );
        payload.insert(
            "instructions".to_string(),
            Value::String(if self.options.instructions.is_empty() {
                String::new()
            } else {
                sha256(&self.options.instructions)[..16].to_string()
            }),
        );
        // Absent when nothing is set, so plans cached before settings existed stay valid.
        if !self.options.advanced.is_empty() {
            payload.insert(
                "advanced".to_string(),
                Value::Object(self.options.advanced.clone()),
            );
        }
        sha256(&canonical_json(&Value::Object(payload)))
    }
}

/// Highlights with no options, normalized the way stored task settings are.
pub fn highlights_spec(clip_length: &str) -> WorkflowSpec {
    WorkflowSpec {
        workflow: Workflow::Highlights,
        options: WorkflowOptions::default(),
        clip_length: normalize_clip_length(&Value::String(clip_length.to_string())),
    }
}

/// Lenient read for the worker. A missing or unknown workflow (a pre-migration
/// row, or a test double) becomes highlights with empty options.
pub fn workflow_spec_from_task(task_row: &Value, clip_length: &str) -> WorkflowSpec {
    let clip_length = normalize_clip_length(&Value::String(clip_length.to_string()));
    let Some(object) = task_row.as_object() else {
        return highlights_spec(&clip_length);
    };
    let Some(workflow) = object
        .get("workflow")
        .and_then(Value::as_str)
        .and_then(Workflow::from_id)
    else {
        return highlights_spec(&clip_length);
    };
    let options =
        WorkflowOptions::from_json(object.get("workflow_options").unwrap_or(&Value::Null));
    WorkflowSpec {
        workflow,
        options: options.for_workflow(workflow),
        clip_length,
    }
}

/// A boxed, sendable future: the shape of every async callback the planner takes.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// `(percent, message)`; awaits the database update and raises on cancellation.
pub type ProgressFn = Arc<dyn Fn(i32, String) -> BoxFuture<'static, ()> + Send + Sync>;

/// A planner's plan cache, usually Redis. Keys are fingerprints.
pub trait PlanCache: Send + Sync {
    fn load<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Option<String>>;

    fn store<'a>(&'a self, key: &'a str, payload: String) -> BoxFuture<'a, ()>;
}

/// Everything a planner needs that is not the workflow itself.
#[derive(Clone)]
pub struct PlanContext {
    pub spec: WorkflowSpec,
    pub task_id: Option<String>,
    /// The existing analysis transcript ("[MM:SS - MM:SS] Speaker: ...").
    pub transcript_text: String,
    /// Word sidecar in milliseconds, from `load_cached_transcript_data`.
    pub transcript_data: Option<Value>,
    /// ffprobe duration of the analysed file.
    pub source_seconds: f64,
    /// `normalize_clip_cleanup_settings(...)` output.
    pub cleanup_settings: Map<String, Value>,
    pub performance_context: Option<String>,
    pub progress: ProgressFn,
    pub plan_cache: Arc<dyn PlanCache>,
    pub outline_cache_key: String,
}

/// The planner's output.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkflowResult {
    /// Planned segment objects, in render order.
    pub segments: Vec<Value>,
    /// Stored in `tasks.workflow_plan`.
    pub plan: Map<String, Value>,
    pub summary: Option<String>,
    pub key_topics: Vec<String>,
    pub units_fingerprint: String,
}

impl WorkflowResult {
    pub fn to_cache_json(&self) -> String {
        let mut payload = Map::new();
        payload.insert(
            "version".to_string(),
            Value::String(WORKFLOW_PLAN_VERSION.to_string()),
        );
        payload.insert(
            "workflow".to_string(),
            self.plan.get("workflow").cloned().unwrap_or(Value::Null),
        );
        payload.insert(
            "units_fingerprint".to_string(),
            Value::String(self.units_fingerprint.clone()),
        );
        payload.insert("plan".to_string(), Value::Object(self.plan.clone()));
        payload.insert("segments".to_string(), Value::Array(self.segments.clone()));
        payload.insert(
            "summary".to_string(),
            self.summary.clone().map_or(Value::Null, Value::String),
        );
        payload.insert("key_topics".to_string(), json!(self.key_topics));
        serde_json::to_string(&Value::Object(payload)).expect("a JSON value always serializes")
    }

    /// `None` unless version, workflow and units_fingerprint all match.
    pub fn from_cache_json(
        raw: Option<&str>,
        workflow: Workflow,
        units_fingerprint: &str,
    ) -> Option<Self> {
        let raw = raw.filter(|raw| !raw.is_empty())?;
        let payload = serde_json::from_str::<Value>(raw).ok()?;
        let payload = payload.as_object()?;
        if payload.get("version").and_then(Value::as_str) != Some(WORKFLOW_PLAN_VERSION)
            || payload.get("workflow").and_then(Value::as_str) != Some(workflow.as_str())
            || payload.get("units_fingerprint").and_then(Value::as_str) != Some(units_fingerprint)
        {
            return None;
        }
        let plan = payload.get("plan")?.as_object()?;
        if plan.get("workflow").and_then(Value::as_str) != Some(workflow.as_str()) {
            return None;
        }
        let segments = payload.get("segments")?.as_array()?;
        if segments.is_empty() || !segments.iter().all(Value::is_object) {
            return None;
        }
        let summary = match payload.get("summary")? {
            Value::Null => None,
            Value::String(text) => Some(text.clone()),
            _ => return None,
        };
        let key_topics = payload
            .get("key_topics")?
            .as_array()?
            .iter()
            .map(|topic| topic.as_str().map(str::to_string))
            .collect::<Option<Vec<_>>>()?;
        Some(Self {
            segments: segments.clone(),
            plan: plan.clone(),
            summary,
            key_topics,
            units_fingerprint: units_fingerprint.to_string(),
        })
    }
}

/// `json.dumps(..., sort_keys=True, separators=(",", ":"), ensure_ascii=False)`.
fn canonical_json(value: &Value) -> String {
    let mut sorted = value.clone();
    sort_keys(&mut sorted);
    serde_json::to_string(&sorted).expect("a JSON value always serializes")
}

fn sort_keys(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for child in map.values_mut() {
                sort_keys(child);
            }
            let mut entries: Vec<(String, Value)> = std::mem::take(map).into_iter().collect();
            entries.sort_by(|(left, _), (right, _)| left.cmp(right));
            for (key, child) in entries {
                map.insert(key, child);
            }
        }
        Value::Array(items) => {
            for item in items {
                sort_keys(item);
            }
        }
        _ => {}
    }
}

fn sha256(text: &str) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(text.as_bytes()))
}

/// Python `str.casefold()` for the characters topics actually contain.
///
/// Rust has no casefold, and full Unicode casefolding is a table of its own.
/// The lowercase pass covers the script-level mappings; the few full folds
/// below (`ß`, final sigma, ligatures) are the ones a search term is likely to
/// contain. A missed exotic fold only changes a cache key, never a plan.
fn casefold(text: &str) -> String {
    let lowered = text.to_lowercase();
    let mut out = String::with_capacity(lowered.len());
    for ch in lowered.chars() {
        match ch {
            'ß' => out.push_str("ss"),
            'ς' => out.push('σ'),
            '\u{0149}' => out.push_str("ʼn"),
            'ǰ' => out.push_str("ǰ"),
            'ﬀ' => out.push_str("ff"),
            'ﬁ' => out.push_str("fi"),
            'ﬂ' => out.push_str("fl"),
            'ﬃ' => out.push_str("ffi"),
            'ﬄ' => out.push_str("ffl"),
            'ﬅ' | 'ﬆ' => out.push_str("st"),
            _ => out.push(ch),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map<const N: usize>(entries: [(String, Value); N]) -> Map<String, Value> {
        entries.into_iter().collect()
    }

    fn make_spec(workflow: Workflow, options: WorkflowOptions, clip_length: &str) -> WorkflowSpec {
        WorkflowSpec {
            workflow,
            options,
            clip_length: clip_length.to_string(),
        }
    }

    #[test]
    fn workflow_ids_round_trip() {
        assert_eq!(WORKFLOWS.len(), Workflow::ALL.len());
        for workflow in Workflow::ALL {
            assert_eq!(Workflow::from_id(workflow.as_str()), Some(workflow));
            assert!(WORKFLOWS.contains(&workflow.as_str()));
        }
        assert_eq!(Workflow::from_id("reels"), None);
        assert_eq!(Workflow::Series.to_string(), "series");
    }

    #[test]
    fn options_store_only_what_is_set() {
        let options = WorkflowOptions::default();
        assert!(options.to_json().is_empty());

        let options = WorkflowOptions {
            topic: "pricing".to_string(),
            part_count: Some(3),
            instructions: "keep it short".to_string(),
            advanced: map([("max_points".to_string(), json!(4))]),
        };
        assert_eq!(
            Value::Object(options.to_json()),
            json!({
                "advanced": {"max_points": 4},
                "instructions": "keep it short",
                "part_count": 3,
                "topic": "pricing",
            })
        );
    }

    #[test]
    fn reading_options_is_lenient_and_trims_text() {
        let raw = json!({
            "topic": "  pricing  ",
            "part_count": 3,
            "instructions": "  be kind  ",
            "advanced": {"max_points": 4},
            "unknown": true,
        });
        let options = WorkflowOptions::from_json(&raw);
        assert_eq!(options.topic, "pricing");
        assert_eq!(options.part_count, Some(3));
        assert_eq!(options.instructions, "be kind");
        assert_eq!(
            options.advanced,
            map([("max_points".to_string(), json!(4))])
        );

        assert_eq!(
            WorkflowOptions::from_json(&json!("{\"topic\":\"news\"}")).topic,
            "news"
        );
        assert_eq!(
            WorkflowOptions::from_json(&json!("garbage")),
            WorkflowOptions::default()
        );
        assert_eq!(
            WorkflowOptions::from_json(&json!(["news"])),
            WorkflowOptions::default()
        );
    }

    #[test]
    fn part_counts_are_whole_numbers_in_range() {
        for raw in [
            json!(true),
            json!(3.0),
            json!("3"),
            json!(1),
            json!(11),
            json!(-2),
        ] {
            assert_eq!(
                WorkflowOptions::from_json(&json!({"part_count": raw})).part_count,
                None,
                "{raw}"
            );
        }
        assert_eq!(
            WorkflowOptions::from_json(&json!({"part_count": 2})).part_count,
            Some(2)
        );
        assert_eq!(
            WorkflowOptions::from_json(&json!({"part_count": 10})).part_count,
            Some(10)
        );
    }

    #[test]
    fn options_are_dropped_when_they_do_not_apply_to_the_workflow() {
        let options = WorkflowOptions {
            topic: "pricing".to_string(),
            part_count: Some(3),
            instructions: "be kind".to_string(),
            advanced: map([
                ("cold_open".to_string(), json!(true)),
                ("max_clips".to_string(), json!(3)),
            ]),
        };

        let series = options.for_workflow(Workflow::Series);
        assert_eq!(series.topic, "");
        assert_eq!(series.part_count, Some(3));
        assert_eq!(series.instructions, "be kind");
        // max_clips is a topic/highlights setting; a series plan must not see it.
        assert_eq!(
            series.advanced,
            map([("cold_open".to_string(), json!(true))])
        );

        let topic = options.for_workflow(Workflow::Topic);
        assert_eq!(topic.topic, "pricing");
        assert_eq!(topic.part_count, None);
        assert_eq!(topic.advanced, map([("max_clips".to_string(), json!(3))]));
    }

    #[test]
    fn highlights_without_changes_keep_the_legacy_path() {
        assert!(highlights_spec("auto").legacy());
        assert!(!make_spec(
            Workflow::Highlights,
            WorkflowOptions {
                instructions: "punchier".to_string(),
                ..WorkflowOptions::default()
            },
            "auto"
        )
        .legacy());
        assert!(!make_spec(
            Workflow::Highlights,
            WorkflowOptions {
                advanced: map([("max_clips".to_string(), json!(3))]),
                ..WorkflowOptions::default()
            },
            "auto"
        )
        .legacy());
        assert!(!make_spec(Workflow::Series, WorkflowOptions::default(), "auto").legacy());
    }

    #[test]
    fn a_setting_falls_back_to_its_default() {
        let spec = make_spec(
            Workflow::Series,
            WorkflowOptions {
                advanced: map([("cold_open".to_string(), json!(true))]),
                ..WorkflowOptions::default()
            },
            "auto",
        );
        assert_eq!(spec.setting("cold_open"), Some(json!(true)));
        assert_eq!(spec.setting("part_labels"), Some(json!(true)));
        assert_eq!(spec.setting("max_clips"), None);
        assert!(!spec.uses_performance_context());
        assert_eq!(spec.workflow, Workflow::Series);

        assert!(
            make_spec(Workflow::Topic, WorkflowOptions::default(), "auto")
                .uses_performance_context()
        );
        assert!(
            make_spec(Workflow::Highlights, WorkflowOptions::default(), "auto")
                .uses_performance_context()
        );
        assert!(
            !make_spec(Workflow::Recap, WorkflowOptions::default(), "auto")
                .uses_performance_context()
        );
    }

    #[test]
    fn the_topic_key_casefolds_and_collapses_whitespace() {
        let spec = make_spec(
            Workflow::Topic,
            WorkflowOptions {
                topic: "  Straße   News\tToday ".to_string(),
                ..WorkflowOptions::default()
            },
            "auto",
        );
        assert_eq!(spec.topic_key(), "strasse news today");

        let final_sigma = make_spec(
            Workflow::Topic,
            WorkflowOptions {
                topic: "ΟΣ".to_string(),
                ..WorkflowOptions::default()
            },
            "auto",
        );
        assert_eq!(final_sigma.topic_key(), "οσ");
    }

    // Golden hashes produced by the Python contracts on the same inputs. They
    // pin canonical JSON (sorted keys, nulls, UTF-8) across implementations.
    #[test]
    fn fingerprints_match_the_python_plan_keys() {
        assert_eq!(
            highlights_spec("auto").fingerprint(),
            "a1c375e597ec066cbd5dd407d0126054723af9655e42cf0bc9f039ec2aea7465"
        );
        assert_eq!(
            highlights_spec("long").fingerprint(),
            "20a3537b5c8df021777ff4108ec8d455afd67ad8b332c1a9eca87378f93dbe7e"
        );
        assert_eq!(
            make_spec(Workflow::Series, WorkflowOptions::default(), "medium").fingerprint(),
            "7f7794a02492714b2c8c484ed71b809104b8c884193e505028f6d3dc46030577"
        );
        assert_eq!(
            make_spec(
                Workflow::Topic,
                WorkflowOptions {
                    topic: "  Pricing  Plans ".to_string(),
                    ..WorkflowOptions::default()
                },
                "short"
            )
            .fingerprint(),
            "de319f9d332eab81968a0fdf8fc2673755651336540fae5751a4c7aa430e629b"
        );
        assert_eq!(
            make_spec(
                Workflow::Recap,
                WorkflowOptions {
                    instructions: "Make it punchy".to_string(),
                    advanced: map([("max_points".to_string(), json!(4))]),
                    ..WorkflowOptions::default()
                },
                "auto"
            )
            .fingerprint(),
            "4c12aa314a30478e8ab0f9ba7c715bdf150476c2844ce78725a6551ba67fdf40"
        );
        assert_eq!(
            make_spec(
                Workflow::Series,
                WorkflowOptions {
                    part_count: Some(3),
                    ..WorkflowOptions::default()
                },
                "auto"
            )
            .fingerprint(),
            "f8c83e47ecbdf8a5f64b4bf08b4c5f5971967ab655d567ee524eec03614ccec5"
        );
    }

    #[test]
    fn a_changed_setting_changes_the_fingerprint() {
        let plain = make_spec(Workflow::Series, WorkflowOptions::default(), "auto");
        let changed = make_spec(
            Workflow::Series,
            WorkflowOptions {
                advanced: map([("cold_open".to_string(), json!(true))]),
                ..WorkflowOptions::default()
            },
            "auto",
        );
        assert_ne!(plain.fingerprint(), changed.fingerprint());
    }

    #[test]
    fn a_task_row_without_a_known_workflow_runs_highlights() {
        let spec = workflow_spec_from_task(&json!({"workflow": "reels"}), "auto");
        assert_eq!(spec.workflow, Workflow::Highlights);
        assert!(spec.options.to_json().is_empty());

        let spec = workflow_spec_from_task(&json!("garbage"), "auto");
        assert_eq!(spec.workflow, Workflow::Highlights);
        assert_eq!(spec.clip_length, "auto");
    }

    #[test]
    fn a_task_row_drops_settings_for_other_workflows() {
        let row = json!({
            "workflow": "recap",
            "workflow_options": {"advanced": {
                "target_seconds": 9999,
                "max_points": 4,
                "cold_open": true,
            }},
        });
        let spec = workflow_spec_from_task(&row, "auto");
        assert_eq!(spec.workflow, Workflow::Recap);
        assert_eq!(
            spec.options.advanced,
            map([("max_points".to_string(), json!(4))])
        );
    }

    #[test]
    fn the_worker_normalizes_the_clip_length() {
        let spec = workflow_spec_from_task(&json!({}), "enormous");
        assert_eq!(spec.clip_length, "auto");
        let spec = workflow_spec_from_task(&json!({}), "long");
        assert_eq!(spec.clip_length, "long");
    }

    #[test]
    fn a_result_round_trips_through_its_cache() {
        let result = WorkflowResult {
            segments: vec![json!({"start": 1.0, "end": 2.0})],
            plan: json!({"workflow": "series", "parts": []})
                .as_object()
                .unwrap()
                .clone(),
            summary: Some("Three parts.".to_string()),
            key_topics: vec!["pricing".to_string()],
            units_fingerprint: "units-1".to_string(),
        };
        let encoded = result.to_cache_json();
        assert_eq!(
            WorkflowResult::from_cache_json(Some(&encoded), Workflow::Series, "units-1"),
            Some(result)
        );
    }

    #[test]
    fn a_stale_or_malformed_cache_is_ignored() {
        let result = WorkflowResult {
            segments: vec![json!({"start": 1.0})],
            plan: json!({"workflow": "series"}).as_object().unwrap().clone(),
            summary: None,
            key_topics: vec![],
            units_fingerprint: "units-1".to_string(),
        };
        let encoded = result.to_cache_json();

        assert_eq!(
            WorkflowResult::from_cache_json(Some(&encoded), Workflow::Series, "units-2"),
            None
        );
        assert_eq!(
            WorkflowResult::from_cache_json(Some(&encoded), Workflow::Recap, "units-1"),
            None
        );
        assert_eq!(
            WorkflowResult::from_cache_json(None, Workflow::Series, "units-1"),
            None
        );
        assert_eq!(
            WorkflowResult::from_cache_json(Some(""), Workflow::Series, "units-1"),
            None
        );
        assert_eq!(
            WorkflowResult::from_cache_json(Some("garbage"), Workflow::Series, "units-1"),
            None
        );

        for broken in [
            json!({"version": "wf-v0", "workflow": "series", "units_fingerprint": "units-1",
                   "plan": {"workflow": "series"}, "segments": [{"start": 1.0}],
                   "summary": null, "key_topics": []}),
            json!({"version": WORKFLOW_PLAN_VERSION, "workflow": "series", "units_fingerprint": "units-1",
                   "plan": {"workflow": "recap"}, "segments": [{"start": 1.0}],
                   "summary": null, "key_topics": []}),
            json!({"version": WORKFLOW_PLAN_VERSION, "workflow": "series", "units_fingerprint": "units-1",
                   "plan": {"workflow": "series"}, "segments": [],
                   "summary": null, "key_topics": []}),
            json!({"version": WORKFLOW_PLAN_VERSION, "workflow": "series", "units_fingerprint": "units-1",
                   "plan": {"workflow": "series"}, "segments": [1.0],
                   "summary": null, "key_topics": []}),
            json!({"version": WORKFLOW_PLAN_VERSION, "workflow": "series", "units_fingerprint": "units-1",
                   "plan": {"workflow": "series"}, "segments": [{"start": 1.0}],
                   "summary": 3, "key_topics": []}),
            json!({"version": WORKFLOW_PLAN_VERSION, "workflow": "series", "units_fingerprint": "units-1",
                   "plan": {"workflow": "series"}, "segments": [{"start": 1.0}],
                   "summary": null, "key_topics": [1]}),
        ] {
            let text = broken.to_string();
            assert_eq!(
                WorkflowResult::from_cache_json(Some(&text), Workflow::Series, "units-1"),
                None,
                "{text}"
            );
        }
    }

    #[tokio::test]
    async fn the_plan_context_carries_async_progress_and_a_cache() {
        use std::collections::HashMap;
        use std::sync::Mutex;

        struct MemoryCache {
            payloads: Mutex<HashMap<String, String>>,
        }

        impl PlanCache for MemoryCache {
            fn load<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Option<String>> {
                let found = self.payloads.lock().unwrap().get(key).cloned();
                Box::pin(async move { found })
            }

            fn store<'a>(&'a self, key: &'a str, payload: String) -> BoxFuture<'a, ()> {
                self.payloads
                    .lock()
                    .unwrap()
                    .insert(key.to_string(), payload);
                Box::pin(async {})
            }
        }

        let seen = Arc::new(Mutex::new(Vec::new()));
        let recorder = Arc::clone(&seen);
        let progress: ProgressFn = Arc::new(move |percent, message| {
            let recorder = Arc::clone(&recorder);
            Box::pin(async move {
                recorder.lock().unwrap().push((percent, message));
            })
        });
        let cache = Arc::new(MemoryCache {
            payloads: Mutex::new(HashMap::new()),
        });

        let context = PlanContext {
            spec: highlights_spec("auto"),
            task_id: Some("task-1".to_string()),
            transcript_text: "[00:00 - 00:05] Speaker: hello".to_string(),
            transcript_data: None,
            source_seconds: 120.0,
            cleanup_settings: Map::new(),
            performance_context: None,
            progress: Arc::clone(&progress),
            plan_cache: Arc::clone(&cache) as Arc<dyn PlanCache>,
            outline_cache_key: "outline-1".to_string(),
        };

        cache.store("key", "payload".to_string()).await;
        assert_eq!(cache.load("key").await, Some("payload".to_string()));
        (context.progress)(40, "planning".to_string()).await;
        assert_eq!(
            seen.lock().unwrap().as_slice(),
            &[(40, "planning".to_string())]
        );
        assert_eq!(context.spec.workflow, Workflow::Highlights);
    }
}
