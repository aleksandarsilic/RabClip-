//! Redis-backed processing progress, mirroring `workers/progress.py`.
//!
//! The worker writes a snapshot to `progress:{task_id}` (one hour TTL) and
//! publishes every update on the same-named channel. The SSE route sends the
//! task row's current state first, then follows the channel so the browser sees
//! updates before the 5s reconciliation poll notices them.

use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use redis::aio::PubSub;
use serde_json::{json, Value};

use crate::config::Config;

/// How long a progress snapshot outlives the worker that wrote it.
pub const KEY_TTL_SECONDS: u64 = 3600;

/// The channel and snapshot key share a name, like the Python tracker.
pub fn channel(task_id: &str) -> String {
    format!("progress:{task_id}")
}

/// The snapshot key for a task's latest progress.
pub fn key(task_id: &str) -> String {
    format!("progress:{task_id}")
}

/// A Redis URL for the configured server, percent-encoding the password and
/// bracketing IPv6 hosts so it parses.
pub fn redis_url(config: &Config) -> String {
    let host = if config.redis_host.contains(':') && !config.redis_host.starts_with('[') {
        format!("[{}]", config.redis_host)
    } else {
        config.redis_host.clone()
    };
    match config
        .redis_password
        .as_deref()
        .filter(|value| !value.is_empty())
    {
        Some(password) => {
            let encoded = utf8_percent_encode(password, NON_ALPHANUMERIC);
            format!("redis://:{encoded}@{}:{}/", host, config.redis_port)
        }
        None => format!("redis://{}:{}/", host, config.redis_port),
    }
}

/// A client bound to the configured server. Opening does not connect yet.
pub fn client_from_config(config: &Config) -> redis::RedisResult<redis::Client> {
    redis::Client::open(redis_url(config))
}

/// Subscribes to a task's progress channel.
///
/// The caller owns the [`PubSub`]; dropping it (or the stream that wraps it)
/// unsubscribes, which is what happens when the browser disconnects.
pub async fn subscribe(client: &redis::Client, task_id: &str) -> redis::RedisResult<PubSub> {
    let mut pubsub = client.get_async_pubsub().await?;
    pubsub.subscribe(channel(task_id)).await?;
    Ok(pubsub)
}

/// The payload `ProgressTracker::update` writes and publishes.
pub fn progress_payload(task_id: &str, progress: i64, message: &str, status: &str) -> Value {
    json!({
        "task_id": task_id,
        "progress": progress,
        "message": message,
        "status": status,
    })
}

/// The payload `ProgressTracker::clip_ready` publishes (no snapshot).
pub fn clip_ready_payload(
    task_id: &str,
    clip_index: usize,
    total_clips: usize,
    clip: &Value,
) -> Value {
    json!({
        "task_id": task_id,
        "event_type": "clip_ready",
        "clip_index": clip_index,
        "total_clips": total_clips,
        "clip": clip,
    })
}

/// The first SSE `status` event, built from the task row.
pub fn initial_status_payload(task: &Value, task_id: &str) -> Value {
    json!({
        "task_id": task_id,
        "status": task.get("status").cloned().unwrap_or(Value::Null),
        "progress": task.get("progress").cloned().unwrap_or_else(|| json!(0)),
        "message": task
            .get("progress_message")
            .cloned()
            .unwrap_or_else(|| json!("")),
    })
}

/// The `close` event data for a terminal status.
pub fn close_payload(status: &str) -> Value {
    json!({ "status": status })
}

/// The SSE event name: `clip_ready` when tagged, otherwise `progress`.
pub fn event_type(payload: &Value) -> &str {
    payload
        .get("event_type")
        .and_then(Value::as_str)
        .unwrap_or("progress")
}

/// A payload's `status`, which decides whether the stream should close.
pub fn payload_status(payload: &Value) -> Option<&str> {
    payload.get("status").and_then(Value::as_str)
}

/// Whether a status ends processing.
pub fn is_terminal(status: Option<&str>) -> bool {
    matches!(status, Some("completed" | "error" | "cancelled"))
}

/// Writes and publishes a task's progress.
#[derive(Clone)]
pub struct ProgressTracker {
    client: redis::Client,
    task_id: String,
}

impl ProgressTracker {
    pub fn from_config(config: &Config, task_id: impl Into<String>) -> redis::RedisResult<Self> {
        Ok(Self::new(client_from_config(config)?, task_id))
    }

    pub fn new(client: redis::Client, task_id: impl Into<String>) -> Self {
        Self {
            client,
            task_id: task_id.into(),
        }
    }

    pub fn task_id(&self) -> &str {
        &self.task_id
    }

    /// Stores the snapshot (one hour TTL) and publishes it for live listeners.
    pub async fn update(
        &self,
        progress: i64,
        message: &str,
        status: &str,
    ) -> redis::RedisResult<()> {
        let payload = progress_payload(&self.task_id, progress, message, status).to_string();
        let mut connection = self.client.get_multiplexed_async_connection().await?;
        let _: () = redis::cmd("SETEX")
            .arg(key(&self.task_id))
            .arg(KEY_TTL_SECONDS)
            .arg(&payload)
            .query_async(&mut connection)
            .await?;
        let _: () = redis::cmd("PUBLISH")
            .arg(channel(&self.task_id))
            .arg(&payload)
            .query_async(&mut connection)
            .await?;
        Ok(())
    }

    /// Publishes a clip as ready to view. Deliberately does not overwrite the
    /// progress snapshot, matching the Python tracker.
    pub async fn clip_ready(
        &self,
        clip_index: usize,
        total_clips: usize,
        clip: &Value,
    ) -> redis::RedisResult<()> {
        let payload = clip_ready_payload(&self.task_id, clip_index, total_clips, clip).to_string();
        let mut connection = self.client.get_multiplexed_async_connection().await?;
        let _: () = redis::cmd("PUBLISH")
            .arg(channel(&self.task_id))
            .arg(&payload)
            .query_async(&mut connection)
            .await?;
        Ok(())
    }

    /// Marks the task complete (100%).
    pub async fn complete(&self, message: &str) -> redis::RedisResult<()> {
        self.update(100, message, "completed").await
    }

    /// Marks the task failed (0%).
    pub async fn error(&self, message: &str) -> redis::RedisResult<()> {
        self.update(0, message, "error").await
    }

    /// The stored snapshot, if any and still valid JSON.
    pub async fn get(&self) -> redis::RedisResult<Option<Value>> {
        let mut connection = self.client.get_multiplexed_async_connection().await?;
        let raw: Option<String> = redis::cmd("GET")
            .arg(key(&self.task_id))
            .query_async(&mut connection)
            .await?;
        Ok(raw.and_then(|raw| serde_json::from_str(&raw).ok()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_and_key_share_the_progress_prefix() {
        assert_eq!(channel("task-1"), "progress:task-1");
        assert_eq!(key("task-1"), "progress:task-1");
    }

    #[test]
    fn redis_url_omits_empty_password_and_encodes_real_ones() {
        let mut config = Config {
            redis_host: "localhost".to_string(),
            redis_port: 6379,
            redis_password: None,
            ..Config::default()
        };
        assert_eq!(redis_url(&config), "redis://localhost:6379/");

        config.redis_password = Some(String::new());
        assert_eq!(redis_url(&config), "redis://localhost:6379/");

        config.redis_password = Some("p@ss:word".to_string());
        assert_eq!(redis_url(&config), "redis://:p%40ss%3Aword@localhost:6379/");
    }

    #[test]
    fn redis_url_brackets_ipv6_hosts() {
        let config = Config {
            redis_host: "::1".to_string(),
            redis_password: None,
            ..Config::default()
        };
        assert_eq!(redis_url(&config), "redis://[::1]:6379/");
    }

    #[test]
    fn update_payload_matches_the_python_shape() {
        assert_eq!(
            progress_payload("task-1", 42, "Downloading", "processing"),
            json!({
                "task_id": "task-1",
                "progress": 42,
                "message": "Downloading",
                "status": "processing",
            })
        );
    }

    #[test]
    fn clip_ready_payload_carries_the_clip() {
        let clip = json!({ "id": "clip-1" });
        let payload = clip_ready_payload("task-1", 2, 5, &clip);
        assert_eq!(payload["event_type"], "clip_ready");
        assert_eq!(payload["clip_index"], 2);
        assert_eq!(payload["total_clips"], 5);
        assert_eq!(payload["clip"], clip);
    }

    #[test]
    fn initial_status_reads_the_task_row() {
        let task = json!({
            "status": "processing",
            "progress": 30,
            "progress_message": "Transcribing",
        });
        assert_eq!(
            initial_status_payload(&task, "task-1"),
            json!({
                "task_id": "task-1",
                "status": "processing",
                "progress": 30,
                "message": "Transcribing",
            })
        );

        let empty = json!({});
        let payload = initial_status_payload(&empty, "task-2");
        assert_eq!(payload["status"], Value::Null);
        assert_eq!(payload["progress"], 0);
        assert_eq!(payload["message"], "");
    }

    #[test]
    fn event_type_defaults_to_progress() {
        assert_eq!(event_type(&json!({ "status": "processing" })), "progress");
        assert_eq!(
            event_type(&json!({ "event_type": "clip_ready" })),
            "clip_ready"
        );
    }

    #[test]
    fn terminal_statuses_end_the_stream() {
        assert!(is_terminal(Some("completed")));
        assert!(is_terminal(Some("error")));
        assert!(is_terminal(Some("cancelled")));
        assert!(!is_terminal(Some("processing")));
        assert!(!is_terminal(Some("queued")));
        assert!(!is_terminal(None));
    }

    #[test]
    fn payload_status_and_close_payload() {
        assert_eq!(
            payload_status(&json!({ "status": "completed" })),
            Some("completed")
        );
        assert_eq!(payload_status(&json!({ "event_type": "clip_ready" })), None);
        assert_eq!(close_payload("completed"), json!({ "status": "completed" }));
    }
}
