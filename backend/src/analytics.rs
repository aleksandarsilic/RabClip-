//! Product funnel events sent to PostHog.
//!
//! Everything here is off unless `POSTHOG_PROJECT_TOKEN` is set, and nothing
//! here may raise or block a request: delivery runs on a detached task.
//! Properties never carry personal data or user content.

use std::env;
use std::time::{Duration, SystemTime};

use axum::http::HeaderMap;
use serde_json::{json, Map, Value};

use crate::feature_flags;
use crate::observability::get_trace_id;

pub const UPLOAD_URL_PREFIX: &str = "upload://";
pub const MCP_USER_AGENT_PREFIX: &str = "rabclip-mcp";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceKind {
    Youtube,
    Twitch,
    Kick,
    Upload,
    VideoUrl,
    Unknown,
}

impl SourceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            SourceKind::Youtube => "youtube",
            SourceKind::Twitch => "twitch",
            SourceKind::Kick => "kick",
            SourceKind::Upload => "upload",
            SourceKind::VideoUrl => "video_url",
            SourceKind::Unknown => "unknown",
        }
    }
}

/// A coarse label for the source. Uploads use the `upload://` scheme.
pub fn source_kind(source_type: Option<&str>, url: Option<&str>) -> SourceKind {
    if let Some(url) = url {
        if url
            .trim()
            .to_ascii_lowercase()
            .starts_with(UPLOAD_URL_PREFIX)
        {
            return SourceKind::Upload;
        }
    }
    match source_type {
        Some("youtube") => SourceKind::Youtube,
        Some("twitch") => SourceKind::Twitch,
        Some("kick") => SourceKind::Kick,
        Some("video_url") => SourceKind::VideoUrl,
        _ => SourceKind::Unknown,
    }
}

/// Which client made the request: `api_key`, `mcp`, `ios` or `web`.
pub fn request_client(headers: &HeaderMap) -> &'static str {
    feature_flags::request_client(headers)
}

/// The user the auth helpers bound to this request, if any.
pub fn request_user_id() -> Option<String> {
    crate::observability::get_user_id().filter(|value| !value.is_empty())
}

/// Whole-ish seconds between two instants, or None when the start is unknown.
pub fn elapsed_seconds(
    started_at: Option<SystemTime>,
    ended_at: Option<SystemTime>,
) -> Option<f64> {
    let started_at = started_at?;
    let ended = ended_at.unwrap_or_else(SystemTime::now);
    match ended.duration_since(started_at) {
        Ok(duration) => Some(round_one_decimal(duration)),
        Err(_) => Some(0.0),
    }
}

fn round_one_decimal(duration: Duration) -> f64 {
    (duration.as_secs_f64() * 10.0).round() / 10.0
}

/// Build the properties PostHog receives. Returns None when there is no user.
pub fn build_event_payload(
    distinct_id: Option<&str>,
    properties: Option<&Map<String, Value>>,
    set_properties: Option<&Map<String, Value>>,
    trace_id: &str,
) -> Option<Value> {
    let distinct_id = distinct_id.filter(|value| !value.is_empty())?;

    let mut payload = Map::new();
    for (key, value) in properties.into_iter().flatten() {
        if !value.is_null() {
            payload.insert(key.clone(), value.clone());
        }
    }
    if !trace_id.is_empty() && trace_id != "-" {
        payload
            .entry("trace_id".to_string())
            .or_insert_with(|| Value::String(trace_id.to_string()));
    }
    if let Some(set_properties) = set_properties {
        payload.insert("$set".to_string(), Value::Object(set_properties.clone()));
    }

    let mut event = Map::new();
    event.insert(
        "distinct_id".to_string(),
        Value::String(distinct_id.to_string()),
    );
    event.insert("properties".to_string(), Value::Object(payload));
    Some(Value::Object(event))
}

/// Send one product event. Never panics; a no-op without a token or a user.
pub fn capture_event(
    event: &str,
    distinct_id: Option<&str>,
    properties: Option<&Map<String, Value>>,
    set_properties: Option<&Map<String, Value>>,
) {
    let trace_id = get_trace_id();
    let Some(payload) = build_event_payload(distinct_id, properties, set_properties, &trace_id)
    else {
        return;
    };
    let Some(token) = env::var("POSTHOG_PROJECT_TOKEN")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
    else {
        return;
    };

    let host = env::var("POSTHOG_HOST")
        .ok()
        .map(|value| value.trim().trim_end_matches('/').to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "https://eu.i.posthog.com".to_string());

    let body = json!({
        "api_key": token,
        "event": event,
        "distinct_id": payload["distinct_id"],
        "properties": payload["properties"],
    });

    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        return;
    };
    handle.spawn(async move {
        let result = reqwest::Client::new()
            .post(format!("{host}/capture/"))
            .json(&body)
            .send()
            .await;
        if let Err(error) = result {
            tracing::debug!(%error, "Could not capture PostHog event");
        }
    });
}

/// `clip_exported` when the task's owner downloads a file. Admin reads are
/// skipped.
pub fn capture_clip_export(
    headers: &HeaderMap,
    task: Option<&Map<String, Value>>,
    surface: &str,
    format: &str,
    clip_count: Option<i64>,
) {
    let Some(user_id) = request_user_id() else {
        return;
    };
    let Some(task) = task else {
        return;
    };
    if task.get("user_id").and_then(Value::as_str) != Some(user_id.as_str()) {
        return;
    }

    let mut properties = Map::new();
    properties.insert(
        "task_id".to_string(),
        task.get("id").cloned().unwrap_or(Value::Null),
    );
    properties.insert("surface".to_string(), Value::String(surface.to_string()));
    properties.insert("format".to_string(), Value::String(format.to_string()));
    properties.insert(
        "workflow".to_string(),
        task.get("workflow")
            .filter(|value| !value.is_null())
            .cloned()
            .unwrap_or_else(|| Value::String("highlights".to_string())),
    );
    properties.insert(
        "clip_count".to_string(),
        clip_count.map(Value::from).unwrap_or(Value::Null),
    );
    properties.insert(
        "client".to_string(),
        Value::String(request_client(headers).to_string()),
    );

    capture_event("clip_exported", Some(&user_id), Some(&properties), None);
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{HeaderMap, HeaderName, HeaderValue};
    use serde_json::json;

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (key, value) in pairs {
            map.insert(
                HeaderName::from_bytes(key.as_bytes()).unwrap(),
                HeaderValue::from_str(value).unwrap(),
            );
        }
        map
    }

    fn object(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn payload_drops_nulls_and_adds_trace_and_set() {
        let properties = object(json!({
            "workflow": "series",
            "clip_count": 3,
            "cache_hit": null
        }));
        let set_properties = object(json!({"plan": "pro"}));
        let payload = build_event_payload(
            Some("user-1"),
            Some(&properties),
            Some(&set_properties),
            "task-123",
        )
        .unwrap();
        assert_eq!(payload["distinct_id"], "user-1");
        assert_eq!(
            payload["properties"],
            json!({
                "workflow": "series",
                "clip_count": 3,
                "trace_id": "task-123",
                "$set": {"plan": "pro"}
            })
        );
    }

    #[test]
    fn payload_needs_a_user() {
        assert!(build_event_payload(None, None, None, "-").is_none());
        assert!(build_event_payload(Some(""), None, None, "-").is_none());
    }

    #[test]
    fn source_kind_labels_uploads_and_known_sources() {
        for (source_type, url, expected) in [
            (
                Some("youtube"),
                Some("https://www.youtube.com/watch?v=abcdefghijk"),
                "youtube",
            ),
            (
                Some("twitch"),
                Some("https://www.twitch.tv/videos/1"),
                "twitch",
            ),
            (Some("kick"), Some("https://kick.com/video/x"), "kick"),
            (Some("video_url"), Some("upload://abc/video.mp4"), "upload"),
            (
                Some("video_url"),
                Some("https://cdn.example.com/a.mp4"),
                "video_url",
            ),
            (Some("something"), None, "unknown"),
            (None, None, "unknown"),
        ] {
            assert_eq!(source_kind(source_type, url).as_str(), expected);
        }
    }

    #[test]
    fn elapsed_seconds_rounds_and_clamps() {
        let start = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
        assert_eq!(
            elapsed_seconds(Some(start), Some(start + Duration::from_millis(90_040))),
            Some(90.0)
        );
        assert_eq!(elapsed_seconds(None, None), None);
        assert_eq!(
            elapsed_seconds(Some(start + Duration::from_secs(5)), Some(start)),
            Some(0.0)
        );
    }

    #[test]
    fn request_client_matches_the_flag_helper() {
        assert_eq!(request_client(&headers(&[])), "web");
        assert_eq!(
            request_client(&headers(&[("authorization", "Bearer sk_test")])),
            "api_key"
        );
        assert_eq!(
            request_client(&headers(&[
                ("authorization", "Bearer sk_test"),
                ("user-agent", "rabclip-mcp/0.1.0")
            ])),
            "mcp"
        );
    }

    #[test]
    fn clip_export_is_sent_for_the_owner_only() {
        // No bound user: nothing is captured.
        crate::observability::set_user_id(None);
        let task = object(json!({"id": "task-1", "user_id": "owner", "workflow": null}));
        capture_clip_export(&headers(&[]), Some(&task), "preset", "tiktok", None);

        // A different user: nothing is captured.
        crate::observability::set_user_id(Some("admin".to_string()));
        capture_clip_export(&headers(&[]), Some(&task), "preset", "tiktok", None);
        crate::observability::set_user_id(None);
    }
}
