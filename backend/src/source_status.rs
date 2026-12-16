//! Live and still-processing streams: say what they are instead of
//! "couldn't verify its length".
//!
//! A livestream has no final length, so it can't be charged or clipped yet.
//! When the metadata says so (`live_status`/`is_live`), the API answers 422
//! `SOURCE_IS_LIVE` or `SOURCE_PROCESSING` with a next step.

use serde_json::{Map, Value};

/// yt-dlp `live_status` values, normalized from the Data API too.
pub const LIVE: &str = "is_live";
pub const UPCOMING: &str = "is_upcoming";
pub const POST_LIVE: &str = "post_live";

pub const NO_MINUTES: &str = "No minutes were used.";

/// `is_live`, `is_upcoming` or `post_live` when the source isn't a finished
/// recording.
pub fn live_state(metadata: Option<&Map<String, Value>>) -> Option<&'static str> {
    let metadata = metadata?;
    let status = metadata
        .get("live_status")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match status.as_str() {
        LIVE => return Some(LIVE),
        UPCOMING => return Some(UPCOMING),
        POST_LIVE => return Some(POST_LIVE),
        _ => {}
    }
    if metadata.get("is_live") == Some(&Value::Bool(true)) {
        return Some(LIVE);
    }
    None
}

/// 422 `SOURCE_IS_LIVE`: a stream that is on air (or not started), or a
/// channel link.
pub fn live_source_detail(
    platform: &str,
    state: &str,
    channel: Option<&str>,
    videos_url: Option<&str>,
) -> Value {
    let message = if channel.is_some() {
        format!(
            "That's a {platform} channel link, which plays the live stream. Paste a link to a past broadcast from {} instead. {NO_MINUTES}",
            videos_url.unwrap_or("its videos page")
        )
    } else if state == UPCOMING {
        format!(
            "This {platform} stream hasn't started yet. Clip it after it ends, once the recording is up. {NO_MINUTES}"
        )
    } else {
        format!(
            "This {platform} stream is still live, so its recording isn't finished. Clip it after the stream ends. {NO_MINUTES}"
        )
    };

    let mut detail = Map::new();
    detail.insert(
        "code".to_string(),
        Value::String("SOURCE_IS_LIVE".to_string()),
    );
    detail.insert("message".to_string(), Value::String(message));
    detail.insert("platform".to_string(), Value::String(platform.to_string()));
    detail.insert(
        "live_status".to_string(),
        Value::String(if state == UPCOMING && channel.is_none() {
            UPCOMING.to_string()
        } else {
            LIVE.to_string()
        }),
    );
    if let Some(channel) = channel {
        detail.insert("channel".to_string(), Value::String(channel.to_string()));
    }
    if let Some(videos_url) = videos_url {
        detail.insert(
            "videos_url".to_string(),
            Value::String(videos_url.to_string()),
        );
    }
    Value::Object(detail)
}

/// 422 `SOURCE_PROCESSING`: the stream ended but the platform is still
/// preparing the recording.
pub fn processing_source_detail(platform: &str) -> Value {
    let mut detail = Map::new();
    detail.insert(
        "code".to_string(),
        Value::String("SOURCE_PROCESSING".to_string()),
    );
    detail.insert(
        "message".to_string(),
        Value::String(format!(
            "{platform} is still processing this stream's recording. Long streams can take a few hours. Try again once it's done. {NO_MINUTES}"
        )),
    );
    detail.insert("platform".to_string(), Value::String(platform.to_string()));
    detail.insert(
        "live_status".to_string(),
        Value::String(POST_LIVE.to_string()),
    );
    Value::Object(detail)
}

pub fn detail_for_state(platform: &str, state: &str) -> Value {
    if state == POST_LIVE {
        processing_source_detail(platform)
    } else {
        live_source_detail(platform, state, None, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn metadata(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn live_state_reads_status_and_falls_back_to_is_live() {
        for (raw, expected) in [
            (json!({"live_status": "is_live"}), Some(LIVE)),
            (json!({"live_status": "is_upcoming"}), Some(UPCOMING)),
            (json!({"live_status": "post_live"}), Some(POST_LIVE)),
            (json!({"live_status": "was_live"}), None),
            (json!({"live_status": "not_live"}), None),
            (json!({"is_live": true}), Some(LIVE)),
            (json!({"is_live": false}), None),
            (json!({}), None),
        ] {
            assert_eq!(live_state(Some(&metadata(raw))), expected);
        }
        assert_eq!(live_state(None), None);
    }

    #[test]
    fn details_name_the_next_step() {
        let live = detail_for_state("YouTube", "is_live");
        assert_eq!(live["code"], "SOURCE_IS_LIVE");
        assert_eq!(live["live_status"], "is_live");
        assert!(live["message"].as_str().unwrap().contains("still live"));
        assert!(live["message"]
            .as_str()
            .unwrap()
            .contains("No minutes were used"));

        let upcoming = detail_for_state("YouTube", "is_upcoming");
        assert_eq!(upcoming["code"], "SOURCE_IS_LIVE");
        assert!(upcoming["message"]
            .as_str()
            .unwrap()
            .contains("hasn't started"));

        let processing = detail_for_state("YouTube", "post_live");
        assert_eq!(processing["code"], "SOURCE_PROCESSING");
        assert!(processing["message"]
            .as_str()
            .unwrap()
            .contains("still processing"));

        let channel = live_source_detail(
            "Twitch",
            "is_live",
            Some("somechannel"),
            Some("https://www.twitch.tv/somechannel/videos"),
        );
        assert_eq!(channel["channel"], "somechannel");
        assert_eq!(
            channel["videos_url"],
            "https://www.twitch.tv/somechannel/videos"
        );
        assert!(channel["message"]
            .as_str()
            .unwrap()
            .contains("channel link"));
        assert_eq!(channel["live_status"], "is_live");
    }

    #[test]
    fn upcoming_channel_still_reports_live() {
        let channel = live_source_detail("Twitch", UPCOMING, Some("c"), None);
        assert_eq!(channel["live_status"], "is_live");
    }
}
