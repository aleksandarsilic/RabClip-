//! Structured logs for task-creation source URLs.
//!
//! Every submitted source is logged once. Rejected attempts are also stored in
//! `rejected_source_attempts` so they can be queried without reading the raw
//! request body. Query strings, fragments, and credentials are removed; only a
//! few public content identifiers (YouTube `v` / `t` / `list`, a VOD timestamp,
//! a Kick clip id) are kept.

use percent_encoding::{percent_decode_str, utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde_json::{Map, Value};
use sqlx::PgPool;

/// Workflow ids accepted for `POST /tasks`. The contracts module owns the list.
pub use crate::workflows::contracts::WORKFLOWS;

const MAX_URL_LENGTH: usize = 2000;
const MAX_REASON_LENGTH: usize = 500;
const MAX_INPUT_LENGTH: usize = 8000;

/// Characters Python's `quote(piece, safe="@:$&'*+,;=-._~")` leaves alone.
const PATH_SAFE: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'@')
    .remove(b':')
    .remove(b'$')
    .remove(b'&')
    .remove(b'\'')
    .remove(b'*')
    .remove(b'+')
    .remove(b',')
    .remove(b';')
    .remove(b'=')
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

/// A source URL reduced to what may appear in logs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SanitizedSource {
    pub sanitized_url: String,
    pub domain: String,
    pub source_type: String,
}

fn described(
    sanitized_url: impl Into<String>,
    domain: impl Into<String>,
    source_type: impl Into<String>,
) -> SanitizedSource {
    SanitizedSource {
        sanitized_url: sanitized_url.into(),
        domain: domain.into(),
        source_type: source_type.into(),
    }
}

/// `web` or the iOS client token (`rabclip-ios/N`).
pub fn client_label(user_agent: Option<&str>) -> String {
    let Some(user_agent) = user_agent else {
        return "web".to_string();
    };
    let lower = user_agent.to_ascii_lowercase();
    const PREFIX: &str = "rabclip-ios/";
    let Some(index) = lower.find(PREFIX) else {
        return "web".to_string();
    };

    let rest = &user_agent[index + PREFIX.len()..];
    let bytes = rest.as_bytes();
    let mut position = 0;
    let mut parts = 0;
    let mut end = 0;

    // `\d{1,8}(?:\.\d{1,8}){0,4}`: up to five numeric components.
    while parts < 5 {
        let mut digits = 0;
        while position < bytes.len() && bytes[position].is_ascii_digit() && digits < 8 {
            position += 1;
            digits += 1;
        }
        if digits == 0 {
            break;
        }
        parts += 1;
        end = position;

        if position < bytes.len() && bytes[position] == b'.' {
            let mut peek = position + 1;
            let mut peek_digits = 0;
            while peek < bytes.len() && bytes[peek].is_ascii_digit() && peek_digits < 8 {
                peek += 1;
                peek_digits += 1;
            }
            if peek_digits == 0 {
                break;
            }
            position += 1;
        } else {
            break;
        }
    }

    if parts == 0 {
        "web".to_string()
    } else {
        format!("{PREFIX}{}", &rest[..end])
    }
}

/// Is this the `POST /tasks` request? Trailing slashes are ignored.
pub fn is_task_create_request(method: &str, path: &str) -> bool {
    let normalized = path.trim_end_matches('/');
    let normalized = if normalized.is_empty() {
        "/"
    } else {
        normalized
    };
    method.eq_ignore_ascii_case("POST") && normalized == "/tasks"
}

/// Keep scheme, host, and path. Drop secrets, fragments, and credentials.
pub fn sanitize_source_url(raw: Option<&str>) -> SanitizedSource {
    let text = strip_controls(raw.unwrap_or("").trim());
    let text = truncate_chars(&text, MAX_INPUT_LENGTH);
    if text.is_empty() {
        return described("", "unknown", "unsupported");
    }

    let lower = text.to_ascii_lowercase();
    if lower.starts_with("upload://") {
        return sanitize_upload(&text);
    }
    if lower.starts_with("data:") {
        return described("data:", "data", "unsupported");
    }
    if !text.contains("://") {
        return described("local-path", "local", "unsupported");
    }

    let raw_scheme = lower.split(':').next().unwrap_or("");
    let scheme: String = raw_scheme
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '+' | '.' | '-'))
        .take(32)
        .collect();
    let scheme = if scheme.is_empty() {
        "invalid".to_string()
    } else {
        scheme
    };
    if scheme != "http" && scheme != "https" {
        return described(format!("{scheme}:"), scheme, "unsupported");
    }
    sanitize_http(&text, &scheme)
}

/// The requested workflow id. Missing means highlights; anything unknown is
/// `invalid`, so request text never reaches the logs.
pub fn workflow_label(raw: Option<&Value>) -> String {
    match raw {
        None | Some(Value::Null) => "highlights".to_string(),
        Some(Value::String(text)) if WORKFLOWS.contains(&text.as_str()) => text.clone(),
        _ => "invalid".to_string(),
    }
}

/// Everything [`record_fields`] needs for one submission.
pub struct RecordInput<'a> {
    pub raw_url: Option<&'a str>,
    pub user_id: Option<&'a str>,
    pub user_agent: Option<&'a str>,
    pub outcome: &'a str,
    pub status_code: i64,
    pub detail: Option<&'a Value>,
    pub allow_empty_url: bool,
    pub workflow: Option<&'a Value>,
}

/// Build the structured fields for one submission, or `None` when nothing was
/// submitted.
pub fn record_fields(input: RecordInput<'_>) -> Option<Map<String, Value>> {
    let url = input.raw_url.map(str::trim).unwrap_or("");
    if url.is_empty() && !input.allow_empty_url {
        return None;
    }

    let description = if url.is_empty() {
        described("", "unknown", "unsupported")
    } else {
        sanitize_source_url(Some(url))
    };
    let reason = if input.outcome == "rejected" {
        Some(rejection_reason(input.status_code, input.detail))
    } else {
        None
    };
    let safe_user = input.user_id.and_then(|user_id| {
        let trimmed = user_id.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(truncate_chars(trimmed, 255))
        }
    });

    let mut fields = Map::new();
    fields.insert("user_id".to_string(), option_string(safe_user));
    fields.insert(
        "client".to_string(),
        Value::String(client_label(input.user_agent)),
    );
    fields.insert(
        "source_type".to_string(),
        Value::String(description.source_type),
    );
    fields.insert(
        "domain".to_string(),
        Value::String(if description.domain.is_empty() {
            "unknown".to_string()
        } else {
            description.domain
        }),
    );
    fields.insert(
        "sanitized_url".to_string(),
        Value::String(description.sanitized_url),
    );
    fields.insert(
        "outcome".to_string(),
        Value::String(input.outcome.to_string()),
    );
    fields.insert("status_code".to_string(), Value::from(input.status_code));
    fields.insert("reason".to_string(), option_string(reason));
    fields.insert(
        "workflow".to_string(),
        Value::String(workflow_label(input.workflow)),
    );
    Some(fields)
}

/// Emit one structured log line. The values are already sanitized.
pub fn log_source_submission(fields: &Map<String, Value>) {
    let outcome = value_str(fields, "outcome").unwrap_or("");
    let status = fields
        .get("status_code")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let user_id = value_str(fields, "user_id").unwrap_or("-");
    let client = value_str(fields, "client").unwrap_or("");
    let source_type = value_str(fields, "source_type").unwrap_or("");
    let domain = value_str(fields, "domain").unwrap_or("");
    let url = value_str(fields, "sanitized_url")
        .filter(|v| !v.is_empty())
        .unwrap_or("-");
    let reason = value_str(fields, "reason").unwrap_or("-");
    let workflow = value_str(fields, "workflow").unwrap_or("highlights");

    if outcome == "rejected" {
        tracing::warn!(
            source_user_id = %user_id,
            source_client = %client,
            source_type = %source_type,
            source_domain = %domain,
            source_url = %url,
            source_outcome = %outcome,
            source_status = status,
            source_workflow = %workflow,
            source_reason = %reason,
            "source_submission"
        );
    } else {
        tracing::info!(
            source_user_id = %user_id,
            source_client = %client,
            source_type = %source_type,
            source_domain = %domain,
            source_url = %url,
            source_outcome = %outcome,
            source_status = status,
            source_workflow = %workflow,
            "source_submission"
        );
    }
}

/// Log one submission, and persist rejected attempts when asked and a pool is
/// available. Never fails the request.
pub async fn record_source_submission(db: Option<&PgPool>, input: RecordInput<'_>, persist: bool) {
    let Some(fields) = record_fields(input) else {
        return;
    };
    log_source_submission(&fields);
    if persist && value_str(&fields, "outcome") == Some("rejected") {
        if let Some(db) = db {
            if persist_rejection(db, &fields).await.is_err() {
                // Database errors can quote the bound URL, so keep it generic.
                tracing::warn!("Could not persist rejected source attempt");
            }
        }
    }
}

/// Insert one rejected attempt. Values are truncated to the column widths.
pub async fn persist_rejection(
    db: &PgPool,
    fields: &Map<String, Value>,
) -> Result<(), sqlx::Error> {
    let id = uuid::Uuid::new_v4().to_string();
    let user_id = value_str(fields, "user_id");
    let domain = truncate_chars(value_str(fields, "domain").unwrap_or("unknown"), 255);
    let sanitized_url = truncate_chars(
        value_str(fields, "sanitized_url").unwrap_or(""),
        MAX_URL_LENGTH,
    );
    let reason = truncate_chars(value_str(fields, "reason").unwrap_or(""), MAX_REASON_LENGTH);
    let client = truncate_chars(value_str(fields, "client").unwrap_or("web"), 128);

    sqlx::query(
        "INSERT INTO rejected_source_attempts (\
            id, user_id, domain, sanitized_url, reason, client, created_at\
        ) VALUES ($1, $2, $3, $4, $5, $6, CURRENT_TIMESTAMP)",
    )
    .bind(id)
    .bind(user_id)
    .bind(domain)
    .bind(sanitized_url)
    .bind(reason)
    .bind(client)
    .execute(db)
    .await?;
    Ok(())
}

/// `<status>: <sanitized message>`, capped at the column width.
pub fn rejection_reason(status_code: i64, detail: Option<&Value>) -> String {
    let text = reason_text(detail);
    let combined = if text.is_empty() {
        status_code.to_string()
    } else {
        format!("{status_code}: {text}")
    };
    truncate_chars(&combined, MAX_REASON_LENGTH)
}

fn reason_text(detail: Option<&Value>) -> String {
    let text = match detail {
        None | Some(Value::Null) => String::new(),
        Some(Value::Object(map)) => {
            let raw = map
                .get("message")
                .filter(|value| !is_falsy(value))
                .or_else(|| map.get("code").filter(|value| !is_falsy(value)));
            value_to_text(raw)
        }
        Some(other) => value_to_text(Some(other)),
    };
    let replaced = replace_urls(&text);
    truncate_chars(
        &replaced.split_whitespace().collect::<Vec<_>>().join(" "),
        300,
    )
}

fn is_falsy(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Bool(flag) => !flag,
        Value::Number(number) => number.as_f64() == Some(0.0),
        Value::String(text) => text.is_empty(),
        Value::Array(items) => items.is_empty(),
        Value::Object(map) => map.is_empty(),
    }
}

fn value_to_text(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Bool(flag)) => {
            if *flag {
                "True".to_string()
            } else {
                "False".to_string()
            }
        }
        Some(other) => other.to_string(),
    }
}

/// Replace every `http(s)://…` run with its sanitized form.
fn replace_urls(text: &str) -> String {
    let mut output = String::new();
    let mut rest = text;
    loop {
        let lower = rest.to_ascii_lowercase();
        let start = match (lower.find("http://"), lower.find("https://")) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) | (None, Some(a)) => Some(a),
            (None, None) => None,
        };
        let Some(start) = start else {
            output.push_str(rest);
            break;
        };
        output.push_str(&rest[..start]);
        let tail = &rest[start..];
        let end = tail.find(|c: char| c.is_whitespace()).unwrap_or(tail.len());
        let candidate = &tail[..end];
        let sanitized = sanitize_source_url(Some(candidate)).sanitized_url;
        if sanitized.is_empty() {
            output.push_str("[url]");
        } else {
            output.push_str(&sanitized);
        }
        rest = &tail[end..];
        if rest.is_empty() {
            break;
        }
    }
    output
}

fn sanitize_upload(url: &str) -> SanitizedSource {
    let without_query = url
        .split('#')
        .next()
        .unwrap_or("")
        .split('?')
        .next()
        .unwrap_or("");
    let last = without_query
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or("");
    let decoded = percent_decode_str(last).decode_utf8_lossy();
    let mut name: String = decoded
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();
    name = truncate_chars(&name, 80);
    if name.is_empty() || name == "." || name == ".." || name.eq_ignore_ascii_case("upload:") {
        name = "file".to_string();
    }
    described(format!("upload://{name}"), "upload", "video_url")
}

fn sanitize_http(text: &str, scheme: &str) -> SanitizedSource {
    let invalid = || described(format!("{scheme}://invalid"), "invalid", "unsupported");

    let Ok(parsed) = url::Url::parse(text) else {
        return invalid();
    };
    let Some(raw_host) = parsed.host_str() else {
        return invalid();
    };
    let host = raw_host.trim_end_matches('.').to_ascii_lowercase();
    if !safe_host(&host) {
        return invalid();
    }

    let mut netloc = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.clone()
    };
    if let Some(port) = parsed.port() {
        let default_port = (scheme == "https" && port == 443) || (scheme == "http" && port == 80);
        if !default_port {
            netloc = format!("{netloc}:{port}");
        }
    }

    let path = safe_path(parsed.path());
    let query = safe_query(&host, parsed.query().unwrap_or(""));
    let mut sanitized = format!("{scheme}://{netloc}{path}");
    if !query.is_empty() {
        sanitized.push('?');
        sanitized.push_str(&query);
    }
    let sanitized = truncate_chars(&sanitized, MAX_URL_LENGTH);
    described(sanitized, domain(&host), classify_source(text))
}

fn safe_host(host: &str) -> bool {
    if host.is_empty()
        || host.chars().count() > 253
        || host.contains("..")
        || host.starts_with('.')
        || host.ends_with('.')
    {
        return false;
    }
    host.chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':'))
}

fn domain(host: &str) -> String {
    let trimmed = host.strip_prefix("www.").unwrap_or(host);
    let trimmed = truncate_chars(trimmed, 255);
    if trimmed.is_empty() {
        "unknown".to_string()
    } else {
        trimmed
    }
}

fn safe_path(path: &str) -> String {
    let decoded = percent_decode_str(path).decode_utf8_lossy();
    let decoded = truncate_chars(&strip_controls(&decoded), 1024);
    let pieces: Vec<String> = decoded
        .split('/')
        .map(|piece| utf8_percent_encode(piece, PATH_SAFE).to_string())
        .collect();
    let mut safe = pieces.join("/");
    if decoded.starts_with('/') && !safe.starts_with('/') {
        safe.insert(0, '/');
    }
    safe
}

fn safe_query(host: &str, query: &str) -> String {
    let domain = domain(host);
    let youtube = domain == "youtu.be"
        || domain.ends_with("youtube.com")
        || domain.ends_with("youtube-nocookie.com");
    let twitch = domain.ends_with("twitch.tv");
    let kick = domain == "kick.com" || domain.ends_with(".kick.com");

    let allowed: &[&str] = if youtube {
        &["v", "t", "list"]
    } else if twitch {
        &["t"]
    } else if kick {
        &["t", "clip"]
    } else {
        &[]
    };
    if allowed.is_empty() || query.is_empty() {
        return String::new();
    }

    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    let mut seen: Vec<String> = Vec::new();
    let mut kept = false;
    for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
        if value.is_empty() {
            continue;
        }
        let normalized = key.to_ascii_lowercase();
        if !allowed.contains(&normalized.as_str()) || seen.contains(&normalized) {
            continue;
        }
        if !harmless_query_value(&normalized, &value) {
            continue;
        }
        seen.push(normalized.clone());
        serializer.append_pair(&normalized, &value);
        kept = true;
    }
    if kept {
        serializer.finish()
    } else {
        String::new()
    }
}

fn harmless_query_value(key: &str, value: &str) -> bool {
    if value.chars().any(|c| (c as u32) < 32 || c as u32 == 127) {
        return false;
    }
    match key {
        "v" => is_identifier(value) && value.chars().count() == 11,
        "list" => {
            let length = value.chars().count();
            (8..=64).contains(&length) && is_identifier(value)
        }
        "t" => is_time_token(value),
        "clip" => {
            let Some(rest) = value.strip_prefix("clip_") else {
                return false;
            };
            let length = rest.chars().count();
            (1..=80).contains(&length) && is_identifier(rest)
        }
        _ => false,
    }
}

fn is_identifier(value: &str) -> bool {
    !value.is_empty()
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

/// `\d{1,6}` or `(?:\d{1,4}[hms]){1,3}`, anchored to the whole value.
fn is_time_token(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.is_empty() {
        return false;
    }
    if bytes.iter().all(u8::is_ascii_digit) {
        return bytes.len() <= 6;
    }

    let mut position = 0;
    let mut groups = 0;
    while position < bytes.len() {
        let start = position;
        while position < bytes.len() && bytes[position].is_ascii_digit() && position - start < 4 {
            position += 1;
        }
        if position == start {
            return false;
        }
        if position >= bytes.len() || !matches!(bytes[position], b'h' | b'm' | b's') {
            return false;
        }
        position += 1;
        groups += 1;
        if groups > 3 {
            return false;
        }
    }
    groups >= 1
}

/// Host-based source label. The Python service asks `VideoService` first and
/// falls back to these same checks when it is unavailable.
fn classify_source(url: &str) -> String {
    let trimmed = url.trim();
    if trimmed.to_ascii_lowercase().starts_with("upload://") {
        return "video_url".to_string();
    }
    let host = url::Url::parse(trimmed)
        .ok()
        .and_then(|parsed| {
            parsed
                .host_str()
                .map(|host| host.trim_end_matches('.').to_ascii_lowercase())
        })
        .map(|host| {
            host.strip_prefix("www.")
                .map(ToOwned::to_owned)
                .unwrap_or(host)
        })
        .unwrap_or_default();

    if host == "youtu.be" || host.ends_with("youtube.com") || host.ends_with("youtube-nocookie.com")
    {
        "youtube".to_string()
    } else if host.ends_with("twitch.tv") {
        "twitch".to_string()
    } else if host == "kick.com" || host.ends_with(".kick.com") {
        "kick".to_string()
    } else {
        "unsupported".to_string()
    }
}

fn strip_controls(value: &str) -> String {
    value
        .chars()
        .filter(|c| (*c as u32) >= 32 && *c as u32 != 127)
        .collect()
}

fn truncate_chars(value: &str, max: usize) -> String {
    value.chars().take(max).collect()
}

fn option_string(value: Option<String>) -> Value {
    match value {
        Some(text) => Value::String(text),
        None => Value::Null,
    }
}

fn value_str<'a>(fields: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    fields.get(key).and_then(Value::as_str)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SECRET: &str = "deadbeefSECRET";
    const PRIVATE: &str = "PRIVATEKEY";

    fn sanitize(raw: &str) -> SanitizedSource {
        sanitize_source_url(Some(raw))
    }

    fn fields(input: RecordInput<'_>) -> Map<String, Value> {
        record_fields(input).expect("fields are produced")
    }

    #[test]
    fn client_label_recognizes_ios_and_treats_everything_else_as_web() {
        assert_eq!(client_label(None), "web");
        assert_eq!(client_label(Some("Mozilla/5.0")), "web");
        assert_eq!(client_label(Some("rabclip-ios/not-a-version")), "web");
        assert_eq!(
            client_label(Some("RabClip-iOS/3.1.4 (iPhone; iOS 18.0)")),
            "rabclip-ios/3.1.4"
        );
        assert_eq!(client_label(Some("rabclip-ios/42")), "rabclip-ios/42");
        assert_eq!(client_label(Some("rabclip-ios/")), "web");
    }

    #[test]
    fn sanitizer_keeps_youtube_identifiers_and_drops_the_rest() {
        let raw = format!(
            "https://user:hunter2@www.youtube.com/watch?v=abcdefghijk\
             &list=PLabcdefghij&t=1m2s&feature=share&si=trackingtoken\
             &X-Amz-Signature={SECRET}#t=10"
        );
        let sanitized = sanitize(&raw);
        assert_eq!(
            sanitized.sanitized_url,
            "https://www.youtube.com/watch?v=abcdefghijk&list=PLabcdefghij&t=1m2s"
        );
        assert_eq!(sanitized.domain, "youtube.com");
        assert_eq!(sanitized.source_type, "youtube");
        assert!(!sanitized.sanitized_url.contains("hunter2"));
        assert!(!sanitized.sanitized_url.contains(SECRET));
        assert!(!sanitized.sanitized_url.contains("trackingtoken"));
        assert!(!sanitized.sanitized_url.contains("feature"));
    }

    #[test]
    fn sanitizer_drops_signatures_credentials_and_fragments() {
        let drive = format!(
            "https://user:pass@drive.google.com/file/d/abc123/view\
             ?usp=sharing&resourcekey={PRIVATE}&X-Goog-Signature={SECRET}#token=frag"
        );
        let s3 = format!(
            "https://bucket.s3.amazonaws.com/clips/a.mp4\
             ?X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Credential=AKIAEXAMPLE\
             &X-Amz-Signature={SECRET}&X-Amz-Security-Token=sessiontoken"
        );

        let drive_url = sanitize(&drive);
        let s3_url = sanitize(&s3);
        assert_eq!(
            drive_url.sanitized_url,
            "https://drive.google.com/file/d/abc123/view"
        );
        assert_eq!(drive_url.domain, "drive.google.com");
        assert_eq!(drive_url.source_type, "unsupported");
        assert_eq!(
            s3_url.sanitized_url,
            "https://bucket.s3.amazonaws.com/clips/a.mp4"
        );
        assert!(!drive_url.sanitized_url.contains("user:pass"));
        assert!(!drive_url.sanitized_url.contains('@'));
        for value in [&drive_url.sanitized_url, &s3_url.sanitized_url] {
            assert!(!value.contains(SECRET));
            assert!(!value.contains(PRIVATE));
            assert!(!value.contains("AKIAEXAMPLE"));
            assert!(!value.contains("sessiontoken"));
            assert!(!value.contains("frag"));
        }
    }

    #[test]
    fn sanitizer_keeps_public_stream_identifiers_only() {
        let twitch = sanitize(&format!(
            "https://www.twitch.tv/videos/123456?t=1h2m3s&token={SECRET}"
        ));
        let kick = sanitize(&format!(
            "https://kick.com/someone?clip=clip_abc123XYZ&token={SECRET}"
        ));
        let tiktok = sanitize(&format!(
            "https://www.tiktok.com/@creator/video/123?t=1&sig={SECRET}"
        ));

        assert_eq!(
            twitch.sanitized_url,
            "https://www.twitch.tv/videos/123456?t=1h2m3s"
        );
        assert_eq!(twitch.domain, "twitch.tv");
        assert_eq!(twitch.source_type, "twitch");
        assert_eq!(
            kick.sanitized_url,
            "https://kick.com/someone?clip=clip_abc123XYZ"
        );
        assert_eq!(kick.source_type, "kick");
        assert_eq!(
            tiktok.sanitized_url,
            "https://www.tiktok.com/@creator/video/123"
        );
        assert_eq!(tiktok.domain, "tiktok.com");
        assert_eq!(tiktok.source_type, "unsupported");
        assert!(!format!(
            "{}{}{}",
            twitch.sanitized_url, kick.sanitized_url, tiktok.sanitized_url
        )
        .contains(SECRET));
    }

    #[test]
    fn sanitizer_does_not_keep_file_contents_or_local_paths() {
        let upload = sanitize(&format!(
            "upload://s3/owner-id/upload/clip.mp4?X-Amz-Signature={SECRET}"
        ));
        let data_url = sanitize("data:video/mp4;base64,AAAASECRETFILE");
        let local = sanitize("/etc/passwd");
        let file_url = sanitize("file:///home/user/secret.mp4");
        let broken = sanitize(&format!(
            "https://evil.example/watch\n?X-Amz-Signature={SECRET}"
        ));

        assert_eq!(upload.sanitized_url, "upload://clip.mp4");
        assert_eq!(upload.domain, "upload");
        assert_eq!(upload.source_type, "video_url");
        assert!(!upload.sanitized_url.contains("owner-id"));
        assert_eq!(data_url.sanitized_url, "data:");
        assert!(!data_url.sanitized_url.contains("AAAASECRETFILE"));
        assert_eq!(local.sanitized_url, "local-path");
        assert!(!local.sanitized_url.contains("/etc/passwd"));
        assert_eq!(file_url.sanitized_url, "file:");
        assert!(!file_url.sanitized_url.contains("secret.mp4"));
        assert_eq!(broken.sanitized_url, "https://evil.example/watch");
        assert!(!broken.sanitized_url.contains(SECRET));
        assert!(!broken.sanitized_url.contains('\n'));
    }

    #[test]
    fn rejection_reason_keeps_the_message_and_drops_billing_payload() {
        let detail = json!({
            "code": "SUBSCRIPTION_REQUIRED",
            "message": "Choose a paid plan to process videos.",
            "billing": {"email": "hidden@example.com"}
        });
        let result = fields(RecordInput {
            raw_url: Some(&format!(
                "https://www.youtube.com/watch?v=abcdefghijk&token={SECRET}"
            )),
            user_id: Some("user-1"),
            user_agent: Some("Mozilla/5.0"),
            outcome: "rejected",
            status_code: 402,
            detail: Some(&detail),
            allow_empty_url: false,
            workflow: None,
        });

        assert_eq!(
            result["reason"],
            "402: Choose a paid plan to process videos."
        );
        assert_eq!(result["client"], "web");
        assert_eq!(
            result["sanitized_url"],
            "https://www.youtube.com/watch?v=abcdefghijk"
        );
        assert!(!result["sanitized_url"].as_str().unwrap().contains(SECRET));
        assert!(!result["reason"]
            .as_str()
            .unwrap()
            .contains("hidden@example.com"));
        assert_eq!(result["workflow"], "highlights");
    }

    #[test]
    fn blank_url_is_not_recorded_unless_allowed() {
        assert!(record_fields(RecordInput {
            raw_url: Some("  "),
            user_id: Some("user-1"),
            user_agent: None,
            outcome: "rejected",
            status_code: 400,
            detail: Some(&json!("Source URL is required")),
            allow_empty_url: false,
            workflow: None,
        })
        .is_none());

        let allowed = fields(RecordInput {
            raw_url: None,
            user_id: None,
            user_agent: None,
            outcome: "rejected",
            status_code: 422,
            detail: None,
            allow_empty_url: true,
            workflow: None,
        });
        assert_eq!(allowed["sanitized_url"], "");
        assert_eq!(allowed["domain"], "unknown");
        assert_eq!(allowed["source_type"], "unsupported");
        assert_eq!(allowed["reason"], "422");
    }

    #[test]
    fn workflow_labels_only_named_workflows() {
        assert_eq!(workflow_label(None), "highlights");
        assert_eq!(workflow_label(Some(&json!(null))), "highlights");
        assert_eq!(workflow_label(Some(&json!("series"))), "series");
        assert_eq!(workflow_label(Some(&json!("nonsense"))), "invalid");
        assert_eq!(workflow_label(Some(&json!(3))), "invalid");
    }

    #[test]
    fn task_create_requests_ignore_trailing_slashes() {
        assert!(is_task_create_request("POST", "/tasks"));
        assert!(is_task_create_request("post", "/tasks/"));
        assert!(is_task_create_request("POST", "/tasks///"));
        assert!(!is_task_create_request("GET", "/tasks"));
        assert!(!is_task_create_request("POST", "/tasks/123"));
        assert!(!is_task_create_request("POST", "/"));
    }

    #[test]
    fn reason_replaces_embedded_urls() {
        let detail = json!(format!(
            "Could not fetch https://user:pass@example.com/a?token={SECRET} please retry"
        ));
        let reason = rejection_reason(422, Some(&detail));
        assert_eq!(
            reason,
            "422: Could not fetch https://example.com/a please retry"
        );
        assert!(!reason.contains(SECRET));
        assert!(!reason.contains("user:pass"));
    }

    #[test]
    fn harmless_query_values() {
        assert!(harmless_query_value("v", "abcdefghijk"));
        assert!(!harmless_query_value("v", "short"));
        assert!(harmless_query_value("list", "PLabcdefghij"));
        assert!(!harmless_query_value("list", "short"));
        assert!(harmless_query_value("t", "90"));
        assert!(harmless_query_value("t", "1h2m3s"));
        assert!(!harmless_query_value("t", "1234567"));
        assert!(!harmless_query_value("t", "1h2m3s4h"));
        assert!(harmless_query_value("clip", "clip_abc123XYZ"));
        assert!(!harmless_query_value("clip", "abc"));
    }
}
