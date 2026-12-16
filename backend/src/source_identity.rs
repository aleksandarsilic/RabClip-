//! Identity of a submitted video, shared by duplicate detection.
//!
//! A YouTube link, a Twitch or Kick VOD, and an upload of the same bytes are
//! one source even when the URL spelling differs. The key is not a secret and
//! never includes an account email.

use serde_json::{json, Value};
use sqlx::{PgPool, Row};

pub const DUPLICATE_SOURCE_CODE: &str = "DUPLICATE_SOURCE";
pub const DUPLICATE_SOURCE_MESSAGE: &str = "This video is already being processed.";
pub const ACTIVE_TASK_STATUSES: [&str; 2] = ["queued", "processing"];

/// `(source, kind, platform_id)` for a supported Twitch or Kick link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamSource {
    pub source: &'static str,
    pub kind: &'static str,
    pub id: String,
}

/// Extract the 11-character video id from a YouTube link.
///
/// Mirrors `get_youtube_video_id`: watch (`v=` anywhere in the query),
/// youtu.be share, shorts, live, embed and `/v/` paths on youtube.com, its
/// subdomains (www, m, music) and youtube-nocookie.com. Only the host decides.
pub fn youtube_video_id(url: &str) -> Option<String> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parsed_url = if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("https://{trimmed}")
    };
    let parsed = url::Url::parse(&parsed_url).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    if !is_youtube_host(&host) {
        return None;
    }

    let parts: Vec<&str> = parsed
        .path_segments()
        .map(|segments| segments.filter(|part| !part.is_empty()).collect())
        .unwrap_or_default();

    let candidate: Option<String> = if host.strip_prefix("www.").unwrap_or(&host) == "youtu.be" {
        parts.first().map(|value| (*value).to_string())
    } else {
        let from_query = url::form_urlencoded::parse(parsed.query().unwrap_or("").as_bytes())
            .filter(|(key, _)| key == "v")
            .map(|(_, value)| value.into_owned())
            .find(|value| is_youtube_id(value));
        from_query.or_else(|| {
            if parts.len() >= 2 && is_youtube_path_marker(parts[0]) {
                Some(parts[1].to_string())
            } else {
                None
            }
        })
    };

    candidate.filter(|value| is_youtube_id(value))
}

fn is_youtube_host(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    matches!(host, "youtu.be" | "youtube.com" | "youtube-nocookie.com")
        || host.ends_with(".youtube.com")
        || host.ends_with(".youtube-nocookie.com")
}

fn is_youtube_id(value: &str) -> bool {
    value.chars().count() == 11
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

fn is_youtube_path_marker(part: &str) -> bool {
    matches!(
        part.to_ascii_lowercase().as_str(),
        "embed" | "shorts" | "live" | "v"
    )
}

/// Return `(source, kind, id)` for a supported Twitch or Kick URL.
pub fn detect_stream_source(url: &str) -> Option<StreamSource> {
    let parsed = url::Url::parse(url.trim()).ok()?;
    if !matches!(parsed.scheme(), "http" | "https")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return None;
    }

    let host = parsed.host_str()?.to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host).to_string();
    let mut path = parsed.path().trim_end_matches('/').to_string();
    if path.is_empty() {
        path = "/".to_string();
    }

    if matches!(host.as_str(), "twitch.tv" | "m.twitch.tv" | "go.twitch.tv") {
        if let Some(id) = twitch_vod_id(&path) {
            return Some(StreamSource {
                source: "twitch",
                kind: "vod",
                id,
            });
        }
        if let Some(id) = twitch_channel_clip_id(&path) {
            return Some(StreamSource {
                source: "twitch",
                kind: "clip",
                id,
            });
        }
        return None;
    }

    if host == "clips.twitch.tv" {
        let segments = split_path(&path);
        if segments.len() == 1 && is_id_part(segments[0]) {
            return Some(StreamSource {
                source: "twitch",
                kind: "clip",
                id: segments[0].to_string(),
            });
        }
        return None;
    }

    if host == "kick.com" {
        return kick_source(&path, parsed.query().unwrap_or(""));
    }

    None
}

fn twitch_vod_id(path: &str) -> Option<String> {
    let rest = path.strip_prefix("/videos/")?;
    if !rest.is_empty() && rest.bytes().all(|byte| byte.is_ascii_digit()) {
        Some(rest.to_string())
    } else {
        None
    }
}

fn twitch_channel_clip_id(path: &str) -> Option<String> {
    let segments = split_path(path);
    if segments.len() == 3
        && is_channel_part(segments[0])
        && segments[1] == "clip"
        && is_id_part(segments[2])
    {
        Some(segments[2].to_string())
    } else {
        None
    }
}

fn kick_source(path: &str, query: &str) -> Option<StreamSource> {
    let segments = split_path(path);

    let vod_id = match segments.as_slice() {
        [first, id] if *first == "video" && is_uuid(id) => Some((*id).to_string()),
        [channel, videos, id] if is_channel_part(channel) && *videos == "videos" && is_uuid(id) => {
            Some((*id).to_string())
        }
        _ => None,
    };
    if let Some(id) = vod_id {
        return Some(StreamSource {
            source: "kick",
            kind: "vod",
            id,
        });
    }

    if segments.len() == 3
        && is_channel_part(segments[0])
        && segments[1] == "clips"
        && is_kick_clip_id(segments[2])
    {
        return Some(StreamSource {
            source: "kick",
            kind: "clip",
            id: segments[2].to_string(),
        });
    }

    if segments.len() == 1 && is_channel_part(segments[0]) {
        let clip = url::form_urlencoded::parse(query.as_bytes())
            .find(|(key, _)| key == "clip")
            .map(|(_, value)| value.into_owned());
        if let Some(clip) = clip.filter(|clip| is_kick_clip_id(clip)) {
            return Some(StreamSource {
                source: "kick",
                kind: "clip",
                id: clip,
            });
        }
    }

    None
}

fn split_path(path: &str) -> Vec<&str> {
    path.split('/').filter(|part| !part.is_empty()).collect()
}

fn is_channel_part(value: &str) -> bool {
    !value.is_empty()
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn is_id_part(value: &str) -> bool {
    !value.is_empty()
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

fn is_kick_clip_id(value: &str) -> bool {
    value
        .strip_prefix("clip_")
        .is_some_and(|rest| !rest.is_empty() && is_id_part(rest))
}

fn is_uuid(value: &str) -> bool {
    let groups: Vec<&str> = value.split('-').collect();
    if groups.len() != 5 {
        return false;
    }
    let lengths = [8, 4, 4, 4, 12];
    groups.iter().zip(lengths).all(|(group, length)| {
        group.len() == length && group.bytes().all(|byte| byte.is_ascii_hexdigit())
    })
}

/// Stable key for a link, or `None` for an upload or unsupported URL.
pub fn source_key_from_url(url: &str) -> Option<String> {
    let text = url.trim();
    if text.is_empty() || text.to_ascii_lowercase().starts_with("upload://") {
        return None;
    }
    if let Some(video_id) = youtube_video_id(text) {
        return Some(format!("youtube:{video_id}"));
    }
    detect_stream_source(text)
        .map(|stream| format!("{}:{}:{}", stream.source, stream.kind, stream.id))
}

/// Hash when the upload session has one, otherwise the upload id or path.
pub async fn upload_source_key(db: Option<&PgPool>, user_id: &str, url: &str) -> String {
    let fallback = format!("upload:url:{url}");
    let Some(db) = db else {
        return fallback;
    };
    if !url.starts_with("upload://") {
        return fallback;
    }

    let row = sqlx::query(
        "SELECT id, content_sha256 FROM media_upload_sessions \
         WHERE user_id = $1 AND video_path = $2 AND state = 'completed' \
         ORDER BY created_at DESC LIMIT 1",
    )
    .bind(user_id)
    .bind(url)
    .fetch_optional(db)
    .await;

    let Ok(Some(row)) = row else {
        return fallback;
    };
    let content_sha256: Option<String> = row.try_get("content_sha256").ok().flatten();
    if let Some(content_sha256) = content_sha256.filter(|value| !value.is_empty()) {
        return format!("upload:sha256:{content_sha256}");
    }
    let session_id: Option<String> = row.try_get("id").ok();
    if let Some(session_id) = session_id.filter(|value| !value.is_empty()) {
        return format!("upload:id:{session_id}");
    }
    fallback
}

pub async fn source_key_for_url(db: Option<&PgPool>, user_id: &str, url: &str) -> Option<String> {
    if url.starts_with("upload://") {
        Some(upload_source_key(db, user_id, url).await)
    } else {
        source_key_from_url(url)
    }
}

/// Success body whose task id is the generation already in progress.
pub fn duplicate_source_response(task_id: &str, job_id: Option<&str>) -> Value {
    json!({
        "task_id": task_id,
        "job_id": job_id.unwrap_or(task_id),
        "duplicate": true,
        "code": DUPLICATE_SOURCE_CODE,
        "message": DUPLICATE_SOURCE_MESSAGE,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_keys_ignore_spelling() {
        let video = "abcdefghijk";
        assert_eq!(
            source_key_from_url(&format!("https://www.youtube.com/watch?v={video}")).as_deref(),
            Some("youtube:abcdefghijk")
        );
        assert_eq!(
            source_key_from_url(&format!("https://youtu.be/{video}")).as_deref(),
            Some("youtube:abcdefghijk")
        );
        assert_eq!(
            source_key_from_url(&format!("https://www.youtube.com/shorts/{video}")).as_deref(),
            Some("youtube:abcdefghijk")
        );
        assert_eq!(
            source_key_from_url("https://www.twitch.tv/videos/4242?t=12s").as_deref(),
            Some("twitch:vod:4242")
        );
        assert_eq!(
            source_key_from_url("https://twitch.tv/videos/4242").as_deref(),
            Some("twitch:vod:4242")
        );
        let kick = "12345678-1234-1234-1234-123456789abc";
        assert_eq!(
            source_key_from_url(&format!("https://kick.com/some-channel/videos/{kick}")).as_deref(),
            Some("kick:vod:12345678-1234-1234-1234-123456789abc")
        );
        assert_eq!(
            source_key_from_url("https://kick.com/some-channel?clip=clip_abc").as_deref(),
            Some("kick:clip:clip_abc")
        );
        assert_eq!(source_key_from_url("not a url"), None);
        assert_eq!(source_key_from_url("upload://videos/a.mp4"), None);
    }

    #[test]
    fn youtube_ids_come_from_every_supported_path() {
        let video = "abcdefghijk";
        for url in [
            format!("https://www.youtube.com/watch?v={video}"),
            format!("https://m.youtube.com/watch?v={video}&t=10s"),
            format!("https://music.youtube.com/watch?v={video}"),
            format!("https://www.youtube.com/embed/{video}"),
            format!("https://www.youtube.com/live/{video}"),
            format!("https://www.youtube.com/v/{video}"),
            format!("https://www.youtube-nocookie.com/embed/{video}"),
            format!("https://youtu.be/{video}?t=5"),
            format!("www.youtube.com/watch?v={video}"),
        ] {
            assert_eq!(
                youtube_video_id(&url).as_deref(),
                Some("abcdefghijk"),
                "{url}"
            );
        }
        assert_eq!(
            youtube_video_id("https://www.youtube.com/watch?v=short"),
            None
        );
        assert_eq!(
            youtube_video_id("https://example.com/watch?v=abcdefghijk"),
            None
        );
        assert_eq!(youtube_video_id(""), None);
    }

    #[test]
    fn stream_detection_rejects_credentials_and_unsupported_hosts() {
        assert_eq!(
            detect_stream_source("https://user:pass@twitch.tv/videos/1"),
            None
        );
        assert_eq!(detect_stream_source("ftp://twitch.tv/videos/1"), None);
        assert_eq!(detect_stream_source("https://example.com/videos/1"), None);
        assert_eq!(detect_stream_source("https://twitch.tv/somechannel"), None);
        assert_eq!(
            detect_stream_source("https://clips.twitch.tv/SomeClip-abc")
                .map(|stream| format!("{}:{}:{}", stream.source, stream.kind, stream.id))
                .as_deref(),
            Some("twitch:clip:SomeClip-abc")
        );
        assert_eq!(
            detect_stream_source("https://www.twitch.tv/someone/clip/Clip-1")
                .map(|stream| stream.id)
                .as_deref(),
            Some("Clip-1")
        );
        assert_eq!(
            detect_stream_source("https://kick.com/someone/clips/clip_abc")
                .map(|stream| stream.kind),
            Some("clip")
        );
        assert_eq!(detect_stream_source("https://kick.com/someone"), None);
    }

    #[tokio::test]
    async fn upload_key_without_a_pool_falls_back_to_the_path() {
        assert_eq!(
            upload_source_key(None, "account-1", "upload://videos/a.mp4").await,
            "upload:url:upload://videos/a.mp4"
        );
        assert_eq!(
            source_key_for_url(None, "account-1", "upload://videos/a.mp4")
                .await
                .as_deref(),
            Some("upload:url:upload://videos/a.mp4")
        );
    }

    #[test]
    fn duplicate_response_names_the_existing_generation() {
        let response = duplicate_source_response("task-1", None);
        assert_eq!(response["task_id"], "task-1");
        assert_eq!(response["job_id"], "task-1");
        assert_eq!(response["duplicate"], true);
        assert_eq!(response["code"], DUPLICATE_SOURCE_CODE);
        assert_eq!(response["message"], DUPLICATE_SOURCE_MESSAGE);

        let with_job = duplicate_source_response("task-1", Some("job-9"));
        assert_eq!(with_job["job_id"], "job-9");
    }
}
