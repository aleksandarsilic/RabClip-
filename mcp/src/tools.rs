//! The RabClip MCP tool definitions and their behavior.

use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};
use unicode_normalization::UnicodeNormalization;

use crate::client::{ClientError, RabClipClient};

const TERMINAL_STATES: &[&str] = &["completed", "error", "cancelled"];
const VALID_OUTPUT_FORMATS: &[&str] = &[
    "vertical",
    "vertical_fit",
    "vertical_pan",
    "vertical_split",
    "original",
];
const WORKFLOWS: &[&str] = &["highlights", "series", "topic", "recap", "trailer"];
const TOPIC_MIN_CHARS: usize = 2;
const TOPIC_MAX_CHARS: usize = 120;
const INSTRUCTIONS_MAX_CHARS: usize = 500;
const SERIES_MIN_PARTS: i64 = 2;
const SERIES_MAX_PARTS: i64 = 10;
const INTENSITIES: &[&str] = &["off", "subtle", "bold", "max"];
const MUSIC_MOODS: &[&str] = &[
    "auto",
    "hype",
    "chill",
    "dramatic",
    "funny",
    "inspiring",
    "dark",
    "aggressive",
];
const GRADES: &[&str] = &[
    "auto",
    "none",
    "punchy",
    "warm",
    "teal_orange",
    "noir",
    "vhs",
    "dream",
];
const CENSORS: &[&str] = &["off", "bleep", "bleep_bar", "bleep_pixelate"];

fn edit_defaults() -> Map<String, Value> {
    let mut map = Map::new();
    map.insert("intensity".to_owned(), json!("off"));
    map.insert("sfx".to_owned(), json!(true));
    map.insert("music".to_owned(), json!(true));
    map.insert("music_mood".to_owned(), json!("auto"));
    map.insert("zooms".to_owned(), json!(true));
    map.insert("shake".to_owned(), json!(true));
    map.insert("transitions".to_owned(), json!(true));
    map.insert("speed".to_owned(), json!(true));
    map.insert("censor".to_owned(), json!("bleep_bar"));
    map.insert("grade".to_owned(), json!("auto"));
    map.insert("grain".to_owned(), json!(false));
    map.insert("progress_bar".to_owned(), json!(false));
    map.insert("loop_ending".to_owned(), json!(false));
    map.insert("wait_for_it".to_owned(), json!(true));
    map.insert("reactions".to_owned(), json!(false));
    map
}

fn default_edit_map() -> Map<String, Value> {
    edit_defaults()
}

fn string_arg(args: &Map<String, Value>, key: &str, default: &str) -> String {
    args.get(key)
        .and_then(Value::as_str)
        .unwrap_or(default)
        .to_owned()
}

fn bool_arg(args: &Map<String, Value>, key: &str, default: bool) -> bool {
    args.get(key).and_then(Value::as_bool).unwrap_or(default)
}

fn int_arg(args: &Map<String, Value>, key: &str, default: i64) -> i64 {
    args.get(key)
        .and_then(Value::as_i64)
        .or_else(|| args.get(key).and_then(Value::as_f64).map(|v| v as i64))
        .unwrap_or(default)
}

fn number_arg(args: &Map<String, Value>, key: &str) -> Result<Option<f64>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(_)) => Err(format!("{key} must be zero or more seconds")),
        Some(Value::Number(number)) => number
            .as_f64()
            .map(Some)
            .ok_or_else(|| format!("{key} must be zero or more seconds")),
        _ => Err(format!("{key} must be zero or more seconds")),
    }
}

fn json_result(value: Value) -> Result<String, ClientError> {
    serde_json::to_string_pretty(&value)
        .map_err(|error| ClientError::message(format!("Could not encode response: {error}")))
}

fn str_len(value: &str) -> usize {
    value.chars().count()
}

fn take_chars(value: &str, limit: usize) -> String {
    value.chars().take(limit).collect()
}

/// Normalize like the API: NFC, one kind of line break, no control or invisible
/// characters, single spaces, at most one blank line (newlines only when
/// `keep_newlines`).
pub fn normalize_text(value: &str, keep_newlines: bool) -> String {
    let mut text: String = value.nfc().collect();

    for from in [
        "\r\n", "\r", "\u{2028}", "\u{2029}", "\u{0085}", "\u{000b}", "\u{000c}",
    ] {
        text = text.replace(from, "\n");
    }
    text = text.replace('\t', " ");
    if !keep_newlines {
        text = text.replace('\n', " ");
    }

    let mut filtered = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch == '\n' || !ch.is_control() {
            filtered.push(ch);
        }
    }
    text = filtered;

    const INVISIBLE: &[char] = &[
        '\u{00ad}', '\u{180e}', '\u{200b}', '\u{2060}', '\u{feff}', '\u{202a}', '\u{202b}',
        '\u{202c}', '\u{202d}', '\u{202e}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    ];
    text = text.chars().filter(|ch| !INVISIBLE.contains(ch)).collect();

    // Collapse every run of whitespace that is not a newline to one space.
    let mut collapsed = String::with_capacity(text.len());
    let mut in_space = false;
    for ch in text.chars() {
        if ch != '\n' && ch.is_whitespace() {
            if !in_space {
                collapsed.push(' ');
                in_space = true;
            }
        } else {
            collapsed.push(ch);
            in_space = false;
        }
    }
    text = collapsed;

    if keep_newlines {
        text = text.replace(" \n", "\n").replace("\n ", "\n");
        while text.contains("\n\n\n") {
            text = text.replace("\n\n\n", "\n\n");
        }
    }
    text.trim().to_owned()
}

fn one_character_word(value: &str) -> bool {
    let mut chars = value.chars();
    let Some(ch) = chars.next() else {
        return false;
    };
    if chars.next().is_some() {
        return false;
    }
    matches!(
        ch as u32,
        0x3040..=0x30ff
            | 0x3400..=0x4dbf
            | 0x4e00..=0x9fff
            | 0xf900..=0xfaff
            | 0xac00..=0xd7af
            | 0x20000..=0x3134f
    )
}

fn workflow_fields(
    workflow: &str,
    topic: &str,
    part_count: i64,
    instructions: &str,
) -> Result<Map<String, Value>, ClientError> {
    let normalized = if workflow.trim().is_empty() {
        "highlights".to_owned()
    } else {
        workflow.trim().to_lowercase()
    };
    if !WORKFLOWS.contains(&normalized.as_str()) {
        return Err(ClientError::message(
            "workflow must be highlights, series, topic, recap or trailer.",
        ));
    }

    let mut fields = Map::new();
    if normalized != "highlights" {
        fields.insert("workflow".to_owned(), json!(normalized));
    }

    let cleaned_topic = normalize_text(topic, false);
    if normalized == "topic" {
        let searchable = cleaned_topic.chars().any(char::is_alphanumeric)
            && (str_len(&cleaned_topic) >= TOPIC_MIN_CHARS || one_character_word(&cleaned_topic));
        if !searchable {
            return Err(ClientError::message(
                "topic is required for workflow='topic': name the subject to look for, e.g. 'pricing'.",
            ));
        }
        if str_len(&cleaned_topic) > TOPIC_MAX_CHARS {
            return Err(ClientError::message(format!(
                "topic must be at most {TOPIC_MAX_CHARS} characters."
            )));
        }
        fields.insert(
            "workflow_options".to_owned(),
            json!({"topic": cleaned_topic}),
        );
    } else if !cleaned_topic.is_empty() {
        return Err(ClientError::message(
            "topic is only used with workflow='topic'.",
        ));
    }

    if part_count != 0 {
        if normalized != "series" {
            return Err(ClientError::message(
                "part_count is only used with workflow='series'.",
            ));
        }
        if !(SERIES_MIN_PARTS..=SERIES_MAX_PARTS).contains(&part_count) {
            return Err(ClientError::message(
                "part_count must be 0 (auto) or 2 to 10.",
            ));
        }
        fields.insert(
            "workflow_options".to_owned(),
            json!({"part_count": part_count}),
        );
    }

    let cleaned_instructions = normalize_text(instructions, true);
    if str_len(&cleaned_instructions) > INSTRUCTIONS_MAX_CHARS {
        return Err(ClientError::message(format!(
            "instructions must be at most {INSTRUCTIONS_MAX_CHARS} characters."
        )));
    }
    if !cleaned_instructions.is_empty() {
        fields.insert("instructions".to_owned(), json!(cleaned_instructions));
    }
    Ok(fields)
}

fn edit_style_field(
    intensity: &str,
    edit_style: Option<&Value>,
) -> Result<Option<Map<String, Value>>, ClientError> {
    let mut style = default_edit_map();
    if let Some(edit_style) = edit_style {
        if edit_style.is_null() {
            // Treated like an omitted value.
        } else if let Some(object) = edit_style.as_object() {
            for (key, value) in object {
                let Some(default_value) = style.get(key).cloned() else {
                    let mut known: Vec<String> = style.keys().cloned().collect();
                    known.sort();
                    return Err(ClientError::message(format!(
                        "edit_style has no key '{key}'. Known keys: {}.",
                        known.join(", ")
                    )));
                };
                let choices: Option<&[&str]> = match key.as_str() {
                    "intensity" => Some(INTENSITIES),
                    "music_mood" => Some(MUSIC_MOODS),
                    "grade" => Some(GRADES),
                    "censor" => Some(CENSORS),
                    _ => None,
                };
                if let Some(choices) = choices {
                    let Some(value_str) = value.as_str() else {
                        return Err(ClientError::message(format!(
                            "edit_style.{key} must be one of: {}.",
                            choices.join(", ")
                        )));
                    };
                    if !choices.contains(&value_str) {
                        return Err(ClientError::message(format!(
                            "edit_style.{key} must be one of: {}.",
                            choices.join(", ")
                        )));
                    }
                } else if !matches!(value, Value::Bool(_)) {
                    return Err(ClientError::message(format!(
                        "edit_style.{key} must be true or false."
                    )));
                }
                let _ = default_value;
                style.insert(key.clone(), value.clone());
            }
        } else {
            return Err(ClientError::message(
                "edit_style must be an object, e.g. {\"intensity\": \"bold\", \"music\": false}.",
            ));
        }
    }

    let shortcut = intensity.trim().to_lowercase();
    if !shortcut.is_empty() && shortcut != "off" {
        if !INTENSITIES.contains(&shortcut.as_str()) {
            return Err(ClientError::message(
                "intensity must be off, subtle, bold or max.",
            ));
        }
        style.insert("intensity".to_owned(), json!(shortcut));
    }

    if style.get("intensity").and_then(Value::as_str) == Some("off")
        || style.get("intensity").is_none()
    {
        return Ok(None);
    }

    let defaults = edit_defaults();
    let mut out = Map::new();
    let mut keys: Vec<String> = style.keys().cloned().collect();
    keys.sort();
    for key in keys {
        if key == "intensity" || style.get(&key) != defaults.get(&key) {
            out.insert(key.clone(), style[&key].clone());
        }
    }
    Ok(Some(out))
}

fn safe_filename(name: &str, default: &str) -> String {
    let trimmed = name.trim();
    let base = trimmed
        .rsplit(['/', '\\'])
        .next()
        .filter(|value| !value.is_empty())
        .unwrap_or(default);
    let mut sanitized: String = base
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    if sanitized.is_empty() {
        sanitized = default.to_owned();
    }
    if !sanitized.to_lowercase().ends_with(".mp4") {
        sanitized.push_str(".mp4");
    }
    sanitized
}

async fn edit_styles_enabled(client: &RabClipClient) -> bool {
    match client
        .request("GET", "/tasks/edit-styles", None, None, true)
        .await
    {
        Ok(Value::Object(info)) => info.get("enabled") == Some(&Value::Bool(true)),
        _ => false,
    }
}

async fn health(client: &RabClipClient) -> Result<String, ClientError> {
    let root = client.request("GET", "/", None, None, false).await?;
    let health = client.request("GET", "/health", None, None, false).await?;
    let settings = &client.settings;
    let auth_mode = if client.has_token() {
        "bearer_token"
    } else {
        settings.auth_mode()
    };
    json_result(json!({
        "configured": {
            "api_url": settings.api_url,
            "auth_mode": auth_mode,
            "authenticated": client.has_token() || settings.is_authenticated(),
            "download_dir": settings.download_dir,
            "mcp_transport": settings.mcp_transport,
        },
        "backend": root,
        "health": health,
    }))
}

async fn list_caption_templates(client: &RabClipClient) -> Result<String, ClientError> {
    let data = if edit_styles_enabled(client).await {
        client
            .request(
                "GET",
                "/caption-templates",
                Some(&[("include".to_owned(), "fx".to_owned())]),
                None,
                false,
            )
            .await?
    } else {
        client
            .request("GET", "/caption-templates", None, None, false)
            .await?
    };
    json_result(data)
}

async fn list_transitions(client: &RabClipClient) -> Result<String, ClientError> {
    json_result(
        client
            .request("GET", "/transitions", None, None, false)
            .await?,
    )
}

async fn broll_status(client: &RabClipClient) -> Result<String, ClientError> {
    json_result(
        client
            .request("GET", "/broll/status", None, None, false)
            .await?,
    )
}

async fn list_fonts(client: &RabClipClient) -> Result<String, ClientError> {
    json_result(client.request("GET", "/fonts", None, None, true).await?)
}

async fn billing_summary(client: &RabClipClient) -> Result<String, ClientError> {
    json_result(
        client
            .request("GET", "/tasks/billing/summary", None, None, true)
            .await?,
    )
}

fn create_body(args: &Map<String, Value>, default_url: Option<&str>) -> Result<Value, ClientError> {
    let url = default_url
        .map(str::to_owned)
        .unwrap_or_else(|| string_arg(args, "url", ""));
    let cleaned_url = url.trim();
    if str_len(cleaned_url) < 4 {
        return Err(ClientError::message(
            "url is required. Pass a YouTube, Twitch or Kick URL, or a direct video URL.",
        ));
    }

    let clip_length = string_arg(args, "clip_length", "auto");
    if !["auto", "short", "medium", "long"].contains(&clip_length.as_str()) {
        return Err(ClientError::message(
            "clip_length must be auto, short, medium, or long",
        ));
    }

    let workflow_fields = workflow_fields(
        &string_arg(args, "workflow", "highlights"),
        &string_arg(args, "topic", ""),
        int_arg(args, "part_count", 0),
        &string_arg(args, "instructions", ""),
    )?;
    let edit_fields = edit_style_field(
        &string_arg(args, "intensity", "off"),
        args.get("edit_style"),
    )?;

    let processing_mode = string_arg(args, "processing_mode", "fast");
    let normalized_mode = if ["fast", "balanced", "quality"].contains(&processing_mode.as_str()) {
        processing_mode
    } else {
        "fast".to_owned()
    };
    let output_format = string_arg(args, "output_format", "vertical");
    let normalized_format = if VALID_OUTPUT_FORMATS.contains(&output_format.as_str()) {
        output_format
    } else {
        "vertical".to_owned()
    };

    let mut source = Map::new();
    source.insert("url".to_owned(), json!(take_chars(cleaned_url, 2000)));

    let cleaned_title = string_arg(args, "title", "");
    let cleaned_title = cleaned_title.trim();
    if !cleaned_title.is_empty() {
        source.insert("title".to_owned(), json!(take_chars(cleaned_title, 300)));
    }

    let start_seconds = number_arg(args, "start_seconds").map_err(ClientError::message)?;
    let end_seconds = number_arg(args, "end_seconds").map_err(ClientError::message)?;
    if let Some(value) = start_seconds {
        if value < 0.0 {
            return Err(ClientError::message(
                "start_seconds must be zero or more seconds",
            ));
        }
        source.insert("start_seconds".to_owned(), json!(value));
    }
    if let Some(value) = end_seconds {
        if value < 0.0 {
            return Err(ClientError::message(
                "end_seconds must be zero or more seconds",
            ));
        }
        source.insert("end_seconds".to_owned(), json!(value));
    }
    if let (Some(start), Some(end)) = (start_seconds, end_seconds) {
        if end <= start {
            return Err(ClientError::message(
                "end_seconds must be after start_seconds",
            ));
        }
    }

    let live_minutes = args
        .get("live_minutes")
        .map(|value| match value {
            Value::Bool(_) => Err(ClientError::message("live_minutes must be 1-360")),
            Value::Number(number) => number
                .as_i64()
                .filter(|value| (0..=360).contains(value))
                .ok_or_else(|| ClientError::message("live_minutes must be 1-360")),
            Value::Null => Ok(0),
            _ => Err(ClientError::message("live_minutes must be 1-360")),
        })
        .transpose()?
        .unwrap_or(0);
    let keep_clipping = bool_arg(args, "keep_clipping", false);
    if live_minutes != 0 || keep_clipping {
        if start_seconds.is_some() || end_seconds.is_some() {
            return Err(ClientError::message(
                "Use live_minutes/keep_clipping for a live stream, or start/end seconds, not both",
            ));
        }
        let window_minutes = if live_minutes == 0 { 30 } else { live_minutes };
        source.insert(
            "live".to_owned(),
            json!({"window_seconds": window_minutes * 60, "follow": keep_clipping}),
        );
    }

    let mut body = Map::new();
    body.insert("source".to_owned(), Value::Object(source));
    body.insert("processing_mode".to_owned(), json!(normalized_mode));
    body.insert("clip_length".to_owned(), json!(clip_length));
    body.insert("output_format".to_owned(), json!(normalized_format));
    body.insert(
        "add_subtitles".to_owned(),
        json!(bool_arg(args, "add_subtitles", true)),
    );
    let caption_template = string_arg(args, "caption_template", "default");
    let caption_template = {
        let trimmed = caption_template.trim();
        if trimmed.is_empty() {
            "default".to_owned()
        } else {
            take_chars(trimmed, 50)
        }
    };
    body.insert("caption_template".to_owned(), json!(caption_template));
    body.insert(
        "include_broll".to_owned(),
        json!(bool_arg(args, "include_broll", false)),
    );

    let mut font_options = Map::new();
    let font_family = string_arg(args, "font_family", "");
    let font_family = font_family.trim();
    if !font_family.is_empty() {
        font_options.insert(
            "font_family".to_owned(),
            json!(take_chars(font_family, 100)),
        );
    }
    let font_size = int_arg(args, "font_size", 0);
    if font_size != 0 {
        font_options.insert("font_size".to_owned(), json!(font_size.clamp(12, 72)));
    }
    let font_color = string_arg(args, "font_color", "");
    let font_color = font_color.trim();
    if is_hex_color(font_color) {
        font_options.insert("font_color".to_owned(), json!(font_color));
    }
    if !font_options.is_empty() {
        body.insert("font_options".to_owned(), Value::Object(font_options));
    }

    body.insert(
        "cut_long_pauses".to_owned(),
        json!(bool_arg(args, "cut_long_pauses", true)),
    );
    body.insert(
        "remove_filler_words".to_owned(),
        json!(bool_arg(args, "remove_filler_words", true)),
    );
    for (key, value) in workflow_fields {
        body.insert(key, value);
    }
    if let Some(edit_style) = edit_fields {
        body.insert("edit_style".to_owned(), Value::Object(edit_style));
    }

    Ok(Value::Object(body))
}

fn is_hex_color(value: &str) -> bool {
    value.len() == 7
        && value.starts_with('#')
        && value[1..].chars().all(|ch| ch.is_ascii_hexdigit())
}

async fn create_clip_task(
    client: &RabClipClient,
    args: &Map<String, Value>,
    default_url: Option<&str>,
) -> Result<String, ClientError> {
    let body = create_body(args, default_url)?;
    json_result(
        client
            .request("POST", "/tasks/", None, Some(&body), true)
            .await?,
    )
}

async fn list_workflows(client: &RabClipClient) -> Result<String, ClientError> {
    json_result(
        client
            .request("GET", "/tasks/workflows", None, None, true)
            .await?,
    )
}

async fn list_edit_styles(client: &RabClipClient) -> Result<String, ClientError> {
    json_result(
        client
            .request("GET", "/tasks/edit-styles", None, None, true)
            .await?,
    )
}

async fn list_tasks(
    client: &RabClipClient,
    args: &Map<String, Value>,
) -> Result<String, ClientError> {
    let limit = int_arg(args, "limit", 50).clamp(1, 200);
    let offset = int_arg(args, "offset", 0).max(0);
    let mut params = vec![("limit".to_owned(), limit.to_string())];
    if offset != 0 {
        params.push(("offset".to_owned(), offset.to_string()));
    }
    json_result(
        client
            .request("GET", "/tasks/", Some(&params), None, true)
            .await?,
    )
}

async fn get_task(client: &RabClipClient, task_id: &str) -> Result<String, ClientError> {
    json_result(
        client
            .request("GET", &format!("/tasks/{task_id}"), None, None, true)
            .await?,
    )
}

fn valid_job_id(value: &str) -> bool {
    value.len() == 32 && value.chars().all(|ch| ch.is_ascii_hexdigit())
}

async fn wait_for_clip_job(
    client: &RabClipClient,
    task_id: &str,
    job_id: &str,
    deadline: Instant,
    timeout_seconds: u64,
    poll_interval: Duration,
) -> Result<String, ClientError> {
    let path = format!("/tasks/{task_id}/clip-jobs/{job_id}");
    loop {
        let job = client.request("GET", &path, None, None, true).await?;
        let status = job
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_owned();
        let progress = job.get("progress").cloned().unwrap_or(json!(0));
        if status == "done" {
            let task = client
                .request("GET", &format!("/tasks/{task_id}"), None, None, true)
                .await?;
            return json_result(json!({
                "status": status,
                "progress": 1.0,
                "timed_out": false,
                "job": job,
                "task": task,
            }));
        }
        if status == "failed" {
            return json_result(json!({
                "status": status,
                "progress": progress,
                "timed_out": false,
                "job": job,
            }));
        }
        if Instant::now() >= deadline {
            return json_result(json!({
                "status": status,
                "progress": progress,
                "timed_out": true,
                "message": format!("Clip job still '{status}' after {timeout_seconds}s; poll again later."),
                "job": job,
            }));
        }
        tokio::time::sleep(poll_interval).await;
    }
}

pub async fn wait_for_task(
    client: &RabClipClient,
    task_id: &str,
    timeout: Duration,
    poll_interval: Duration,
    clip_job_id: Option<&str>,
) -> Result<String, ClientError> {
    let deadline = Instant::now() + timeout;
    let timeout_seconds = timeout.as_secs().max(1);
    if let Some(clip_job_id) = clip_job_id {
        let job_id = clip_job_id.trim().to_lowercase();
        if !job_id.is_empty() {
            if !valid_job_id(&job_id) {
                return Err(ClientError::message(
                    "clip_job_id must be the 32-character job_id from a 202 response.",
                ));
            }
            return wait_for_clip_job(
                client,
                task_id,
                &job_id,
                deadline,
                timeout_seconds,
                poll_interval,
            )
            .await;
        }
    }

    let mut last = Value::Object(Map::new());
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        let path = format!("/tasks/{task_id}");
        let request = client.request("GET", &path, None, None, true);
        match tokio::time::timeout(remaining, request).await {
            Ok(Ok(task)) => {
                last = task;
                let status = last
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown");
                if TERMINAL_STATES.contains(&status) {
                    let status = status.to_owned();
                    let progress = last.get("progress").cloned().unwrap_or(json!(0));
                    return json_result(json!({
                        "status": status,
                        "progress": progress,
                        "timed_out": false,
                        "task": last,
                    }));
                }
            }
            Ok(Err(error)) => return Err(error),
            Err(_) => break,
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        tokio::time::sleep(poll_interval.min(remaining)).await;
    }

    let status = last
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_owned();
    let timed_out = !TERMINAL_STATES.contains(&status.as_str());
    let mut result = Map::new();
    result.insert("status".to_owned(), json!(status));
    result.insert(
        "progress".to_owned(),
        last.get("progress").cloned().unwrap_or(json!(0)),
    );
    result.insert("timed_out".to_owned(), json!(timed_out));
    result.insert("task".to_owned(), last);
    if timed_out {
        result.insert(
            "message".to_owned(),
            json!(format!(
                "Still '{status}' after {timeout_seconds}s; poll again later."
            )),
        );
    }
    json_result(Value::Object(result))
}

async fn list_clips(client: &RabClipClient, task_id: &str) -> Result<String, ClientError> {
    json_result(
        client
            .request("GET", &format!("/tasks/{task_id}/clips"), None, None, true)
            .await?,
    )
}

async fn download_clip(
    client: &RabClipClient,
    args: &Map<String, Value>,
    export: bool,
) -> Result<String, ClientError> {
    let task_id = string_arg(args, "task_id", "");
    let clip_id = string_arg(args, "clip_id", "");
    let preset = string_arg(args, "preset", "tiktok");
    let preset = if export && ["tiktok", "reels", "shorts"].contains(&preset.as_str()) {
        preset
    } else {
        "tiktok".to_owned()
    };
    let default = if export {
        format!("clip_{clip_id}_{preset}.mp4")
    } else {
        format!("clip_{clip_id}.mp4")
    };
    let out_name = safe_filename(&string_arg(args, "filename", ""), &default);
    let (path, params) = if export {
        (
            format!("/tasks/{task_id}/clips/{clip_id}/export"),
            Some(vec![("preset".to_owned(), preset)]),
        )
    } else {
        (format!("/tasks/{task_id}/clips/{clip_id}/file"), None)
    };
    let result = client
        .download(
            &path,
            &client.settings.download_dir,
            &out_name,
            params.as_deref(),
        )
        .await?;
    json_result(result)
}

async fn simple_post(client: &RabClipClient, path: &str) -> Result<String, ClientError> {
    json_result(client.request("POST", path, None, None, true).await?)
}

/// Run a tool by name, formatting any error as user-readable text (the Python
/// server's `tool_errors` behavior).
pub async fn call_tool(name: &str, args: &Map<String, Value>, client: &RabClipClient) -> String {
    let result = call_tool_result(name, args, client).await;
    match result {
        Ok(value) => value,
        Err(error) => format!("Error: {error}"),
    }
}

pub async fn call_tool_result(
    name: &str,
    args: &Map<String, Value>,
    client: &RabClipClient,
) -> Result<String, ClientError> {
    let task_id = string_arg(args, "task_id", "");
    match name {
        "rabclip_health" => health(client).await,
        "rabclip_list_caption_templates" => list_caption_templates(client).await,
        "rabclip_list_transitions" => list_transitions(client).await,
        "rabclip_broll_status" => broll_status(client).await,
        "rabclip_list_fonts" => list_fonts(client).await,
        "rabclip_billing_summary" => billing_summary(client).await,
        "rabclip_create_clip_task" => create_clip_task(client, args, None).await,
        "rabclip_create_clip" => {
            let mut url_only = Map::new();
            url_only.insert("url".to_owned(), json!(string_arg(args, "url", "")));
            create_clip_task(client, &url_only, None).await
        }
        "rabclip_list_workflows" => list_workflows(client).await,
        "rabclip_list_edit_styles" => list_edit_styles(client).await,
        "rabclip_list_tasks" => list_tasks(client, args).await,
        "rabclip_get_task" => get_task(client, &task_id).await,
        "rabclip_wait_for_task" => {
            let timeout_seconds = int_arg(args, "timeout_seconds", 600).clamp(5, 3600) as u64;
            let poll_seconds = int_arg(args, "poll_interval_seconds", 5).clamp(2, 60) as u64;
            let clip_job_id = string_arg(args, "clip_job_id", "");
            wait_for_task(
                client,
                &task_id,
                Duration::from_secs(timeout_seconds),
                Duration::from_secs(poll_seconds),
                if clip_job_id.is_empty() {
                    None
                } else {
                    Some(&clip_job_id)
                },
            )
            .await
        }
        "rabclip_list_clips" => list_clips(client, &task_id).await,
        "rabclip_download_clip" => download_clip(client, args, false).await,
        "rabclip_export_clip" => download_clip(client, args, true).await,
        "rabclip_cancel_task" => simple_post(client, &format!("/tasks/{task_id}/cancel")).await,
        "rabclip_resume_task" => simple_post(client, &format!("/tasks/{task_id}/resume")).await,
        "rabclip_delete_task" => json_result(
            client
                .request("DELETE", &format!("/tasks/{task_id}"), None, None, true)
                .await?,
        ),
        _ => Err(ClientError::message(format!("Unknown tool: {name}"))),
    }
}

pub fn tool_names() -> Vec<&'static str> {
    tools().into_iter().map(|tool| tool.name).collect()
}

#[derive(Clone)]
pub struct ToolDefinition {
    pub name: &'static str,
    pub description: &'static str,
    pub input_schema: Value,
    pub annotations: Value,
}

fn annotations(title: &str, read_only: bool, destructive: bool, idempotent: bool) -> Value {
    json!({
        "title": title,
        "readOnlyHint": read_only,
        "destructiveHint": destructive,
        "idempotentHint": idempotent,
        "openWorldHint": true,
    })
}

fn empty_schema() -> Value {
    json!({"type": "object", "properties": {}})
}

fn prop(kind: &str, description: &str) -> Value {
    json!({"type": kind, "description": description})
}

pub fn tools() -> Vec<ToolDefinition> {
    let create_schema = json!({
        "type": "object",
        "properties": {
            "url": prop("string", "YouTube or direct video URL to clip."),
            "title": prop("string", "Optional task title."),
            "processing_mode": {"type": "string", "enum": ["fast", "balanced", "quality"], "default": "fast", "description": "Processing mode."},
            "output_format": {"type": "string", "enum": VALID_OUTPUT_FORMATS, "default": "vertical", "description": "Output framing."},
            "add_subtitles": {"type": "boolean", "default": true, "description": "Whether to burn in subtitles."},
            "caption_template": {"type": "string", "default": "default", "description": "Caption template id."},
            "include_broll": {"type": "boolean", "default": false, "description": "Whether to add B-roll overlays."},
            "font_family": prop("string", "Optional subtitle font family override."),
            "font_size": {"type": "integer", "default": 0, "description": "Optional subtitle font size override."},
            "font_color": prop("string", "Optional subtitle colour override, e.g. #FFFFFF."),
            "cut_long_pauses": {"type": "boolean", "default": true, "description": "Shorten long silences."},
            "remove_filler_words": {"type": "boolean", "default": true, "description": "Cut disfluencies like um and uh."},
            "clip_length": {"type": "string", "enum": ["auto", "short", "medium", "long"], "default": "auto", "description": "Clip length preset."},
            "workflow": {"type": "string", "enum": WORKFLOWS, "default": "highlights", "description": "What to make."},
            "topic": prop("string", "The subject to find (workflow='topic' only), max 120 characters."),
            "part_count": {"type": "integer", "default": 0, "description": "Series parts, 0 = auto or 2-10."},
            "instructions": prop("string", "Optional editorial guidance, max 500 characters."),
            "intensity": {"type": "string", "enum": INTENSITIES, "default": "off", "description": "Dynamic edits intensity."},
            "edit_style": {"type": "object", "additionalProperties": true, "description": "Optional dynamic-edits settings."},
            "start_seconds": {"type": "number", "description": "Optional start of the part to clip, in seconds."},
            "end_seconds": {"type": "number", "description": "Optional end of the part to clip, in seconds."},
            "live_minutes": {"type": "integer", "minimum": 0, "maximum": 360, "default": 0, "description": "Live streams only: clip the newest N minutes."},
            "keep_clipping": {"type": "boolean", "default": false, "description": "Live streams only: keep clipping until the stream ends."},
        },
    });

    vec![
        ToolDefinition {
            name: "rabclip_health",
            description: "Report RabClip API status and how this MCP server is configured. No authentication required.",
            input_schema: empty_schema(),
            annotations: annotations("RabClip Health & Config", true, false, true),
        },
        ToolDefinition {
            name: "rabclip_list_caption_templates",
            description: "List the caption/subtitle templates available for clip generation.",
            input_schema: empty_schema(),
            annotations: annotations("List Caption Templates", true, false, true),
        },
        ToolDefinition {
            name: "rabclip_list_transitions",
            description: "List available video transition effects.",
            input_schema: empty_schema(),
            annotations: annotations("List Transition Effects", true, false, true),
        },
        ToolDefinition {
            name: "rabclip_broll_status",
            description: "Report whether automatic B-roll overlays are configured on the backend.",
            input_schema: empty_schema(),
            annotations: annotations("B-roll Availability", true, false, true),
        },
        ToolDefinition {
            name: "rabclip_list_fonts",
            description: "List subtitle fonts available to the authenticated account.",
            input_schema: empty_schema(),
            annotations: annotations("List Fonts", true, false, true),
        },
        ToolDefinition {
            name: "rabclip_billing_summary",
            description: "Get the authenticated account's plan, usage and remaining minutes.",
            input_schema: empty_schema(),
            annotations: annotations("Billing & Usage Summary", true, false, true),
        },
        ToolDefinition {
            name: "rabclip_create_clip_task",
            description: "Create a RabClip task that downloads a video and generates viral short clips.",
            input_schema: create_schema.clone(),
            annotations: annotations("Create Clipping Task", false, false, false),
        },
        ToolDefinition {
            name: "rabclip_create_clip",
            description: "Compatibility alias for rabclip_create_clip_task that clips highlights from a URL.",
            input_schema: json!({
                "type": "object",
                "properties": {"url": prop("string", "YouTube or direct video URL to clip.")},
            }),
            annotations: annotations("Create Clip", false, false, false),
        },
        ToolDefinition {
            name: "rabclip_list_workflows",
            description: "List what this account can make and each workflow's limits.",
            input_schema: empty_schema(),
            annotations: annotations("List Workflows", true, false, true),
        },
        ToolDefinition {
            name: "rabclip_list_edit_styles",
            description: "Whether this account has dynamic edits, and what they offer.",
            input_schema: empty_schema(),
            annotations: annotations("List Edit Styles", true, false, true),
        },
        ToolDefinition {
            name: "rabclip_list_tasks",
            description: "List the authenticated user's clipping tasks, newest first.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "limit": {"type": "integer", "minimum": 1, "maximum": 200, "default": 50, "description": "Maximum number of tasks to return."},
                    "offset": {"type": "integer", "minimum": 0, "default": 0, "description": "Tasks to skip."},
                },
            }),
            annotations: annotations("List Tasks", true, false, true),
        },
        ToolDefinition {
            name: "rabclip_get_task",
            description: "Get a task's status, progress and generated clips.",
            input_schema: json!({
                "type": "object",
                "properties": {"task_id": prop("string", "The task id returned by create_clip_task.")},
                "required": ["task_id"],
            }),
            annotations: annotations("Get Task", true, false, true),
        },
        ToolDefinition {
            name: "rabclip_wait_for_task",
            description: "Poll a task until it finishes (completed/error/cancelled) or times out.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "task_id": prop("string", "The task id to wait on."),
                    "timeout_seconds": {"type": "integer", "minimum": 5, "maximum": 3600, "default": 600, "description": "Give up after this many seconds."},
                    "poll_interval_seconds": {"type": "integer", "minimum": 2, "maximum": 60, "default": 5, "description": "Seconds between status checks."},
                    "clip_job_id": {"type": "string", "default": "", "description": "A clip edit's job_id to wait on instead of the task."},
                },
                "required": ["task_id"],
            }),
            annotations: annotations("Wait For Task", true, false, true),
        },
        ToolDefinition {
            name: "rabclip_list_clips",
            description: "List the generated clips for a task.",
            input_schema: json!({
                "type": "object",
                "properties": {"task_id": prop("string", "The task id whose clips to list.")},
                "required": ["task_id"],
            }),
            annotations: annotations("List Clips", true, false, true),
        },
        ToolDefinition {
            name: "rabclip_download_clip",
            description: "Download a generated clip's MP4 to the local download directory.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "task_id": prop("string", "The task id that owns the clip."),
                    "clip_id": prop("string", "The clip id to download."),
                    "filename": {"type": "string", "description": "Optional output filename; '.mp4' is enforced."},
                },
                "required": ["task_id", "clip_id"],
            }),
            annotations: annotations("Download Clip", true, false, true),
        },
        ToolDefinition {
            name: "rabclip_export_clip",
            description: "Export a clip re-encoded for a social platform and save the MP4 locally.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "task_id": prop("string", "The task id that owns the clip."),
                    "clip_id": prop("string", "The clip id to export."),
                    "preset": {"type": "string", "enum": ["tiktok", "reels", "shorts"], "default": "tiktok", "description": "Export preset."},
                    "filename": {"type": "string", "description": "Optional output filename; '.mp4' is enforced."},
                },
                "required": ["task_id", "clip_id"],
            }),
            annotations: annotations("Export Clip (Platform Preset)", true, false, true),
        },
        ToolDefinition {
            name: "rabclip_cancel_task",
            description: "Cancel a queued or processing task.",
            input_schema: json!({
                "type": "object",
                "properties": {"task_id": prop("string", "The task id to cancel.")},
                "required": ["task_id"],
            }),
            annotations: annotations("Cancel Task", false, true, true),
        },
        ToolDefinition {
            name: "rabclip_resume_task",
            description: "Re-queue a cancelled or errored task for processing.",
            input_schema: json!({
                "type": "object",
                "properties": {"task_id": prop("string", "The task id to retry.")},
                "required": ["task_id"],
            }),
            annotations: annotations("Retry Generation", false, false, false),
        },
        ToolDefinition {
            name: "rabclip_delete_task",
            description: "Permanently delete a task and all of its generated clips.",
            input_schema: json!({
                "type": "object",
                "properties": {"task_id": prop("string", "The task id to delete.")},
                "required": ["task_id"],
            }),
            annotations: annotations("Delete Task", false, true, true),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalized_text_matches_the_api() {
        let cases = [
            (
                "b\u{00ad}\u{200b}\t\u{001c}\u{ff0b}\u{ff0b}",
                true,
                "b \u{ff0b}\u{ff0b}",
            ),
            (
                "b\u{200b}\u{200b}\u{000b}b\u{001c}b\u{00a0}\n",
                true,
                "b\nbb",
            ),
            (
                "b\u{200b}\u{200b}\u{000b}b\u{001c}b\u{00a0}\n",
                false,
                "b bb",
            ),
            (
                "\n\u{ff0b}\u{001e}\u{0085}\u{ff43}\u{0085}",
                true,
                "\u{ff0b}\n\u{ff43}",
            ),
            ("a \r\n \r\n\r\n\u{200b}b", true, "a\n\nb"),
        ];
        for (raw, keep_newlines, expected) in cases {
            assert_eq!(normalize_text(raw, keep_newlines), expected, "raw {raw:?}");
        }
    }

    fn args(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap()
    }

    const URL: &str = "https://youtu.be/abcdefghijk";

    #[test]
    fn highlights_body_has_no_workflow_fields() {
        let body = create_body(&args(json!({"url": URL})), None).unwrap();
        let object = body.as_object().unwrap();
        assert!(!object.contains_key("workflow"));
        assert!(!object.contains_key("workflow_options"));
        assert!(!object.contains_key("instructions"));
        assert!(!object.contains_key("edit_style"));
        let keys: Vec<&str> = object.keys().map(String::as_str).collect();
        assert_eq!(
            keys,
            [
                "source",
                "processing_mode",
                "clip_length",
                "output_format",
                "add_subtitles",
                "caption_template",
                "include_broll",
                "cut_long_pauses",
                "remove_filler_words"
            ]
        );
    }

    #[test]
    fn series_with_part_count() {
        let body = create_body(
            &args(
                json!({"url": URL, "workflow": "series", "part_count": 5, "clip_length": "medium"}),
            ),
            None,
        )
        .unwrap();
        assert_eq!(body["workflow"], "series");
        assert_eq!(body["workflow_options"], json!({"part_count": 5}));
        assert_eq!(body["clip_length"], "medium");
    }

    #[test]
    fn topic_is_normalized() {
        let body = create_body(
            &args(json!({"url": URL, "workflow": "topic", "topic": "  building\u{200b}< a\n business  "})),
            None,
        )
        .unwrap();
        assert_eq!(
            body["workflow_options"],
            json!({"topic": "building< a business"})
        );
    }

    #[test]
    fn short_topics_that_name_something() {
        for topic in ["A+", "AI", "5G", "日本"] {
            let body = create_body(
                &args(json!({"url": URL, "workflow": "topic", "topic": topic})),
                None,
            )
            .unwrap();
            assert_eq!(body["workflow_options"], json!({"topic": topic}));
        }
    }

    #[test]
    fn invalid_workflows_are_rejected() {
        let cases = [
            (json!({"workflow": "podcast"}), "workflow must be"),
            (json!({"workflow": "topic"}), "topic is required"),
            (
                json!({"workflow": "topic", "topic": "!!"}),
                "topic is required",
            ),
            (
                json!({"workflow": "topic", "topic": "a"}),
                "topic is required",
            ),
            (
                json!({"workflow": "topic", "topic": "x".repeat(121)}),
                "at most 120",
            ),
            (
                json!({"workflow": "highlights", "topic": "pricing"}),
                "only used with workflow='topic'",
            ),
            (
                json!({"workflow": "series", "part_count": 1}),
                "0 (auto) or 2 to 10",
            ),
            (
                json!({"workflow": "series", "part_count": 11}),
                "0 (auto) or 2 to 10",
            ),
            (
                json!({"workflow": "recap", "part_count": 3}),
                "only used with workflow='series'",
            ),
            (json!({"instructions": "x".repeat(501)}), "at most 500"),
        ];
        for (extra, message) in cases {
            let mut value = json!({"url": URL});
            if let Some(extra) = extra.as_object() {
                for (key, entry) in extra {
                    value[key] = entry.clone();
                }
            }
            let error = create_body(&args(value), None).unwrap_err().to_string();
            assert!(
                error.contains(message),
                "error {error:?} did not contain {message:?}"
            );
        }
    }

    #[test]
    fn instruction_limit_counts_after_normalization() {
        let instructions = format!("{}     ", "word ".repeat(100));
        let body = create_body(
            &args(json!({"url": URL, "instructions": instructions})),
            None,
        )
        .unwrap();
        assert_eq!(body["instructions"].as_str().unwrap().chars().count(), 499);
    }

    #[test]
    fn edit_style_is_canonical() {
        let body = create_body(
            &args(json!({
                "url": URL,
                "intensity": "max",
                "caption_template": "behind_head",
                "edit_style": {"music": false, "censor": "bleep", "sfx": true, "grade": "noir", "intensity": "subtle"}
            })),
            None,
        )
        .unwrap();
        assert_eq!(
            body["edit_style"],
            json!({"censor": "bleep", "grade": "noir", "intensity": "max", "music": false})
        );
        let keys: Vec<&String> = body["edit_style"].as_object().unwrap().keys().collect();
        let mut sorted = keys.clone();
        sorted.sort();
        assert_eq!(keys, sorted);
    }

    #[test]
    fn off_sends_no_edit_style() {
        for extra in [
            json!({"intensity": "off"}),
            json!({"edit_style": {"intensity": "off", "music": false}}),
            json!({"edit_style": {}}),
            json!({"intensity": "", "edit_style": null}),
            json!({"caption_template": "emoji_drop"}),
        ] {
            let mut value = json!({"url": URL});
            for (key, entry) in extra.as_object().unwrap() {
                value[key] = entry.clone();
            }
            let body = create_body(&args(value), None).unwrap();
            assert!(!body.as_object().unwrap().contains_key("edit_style"));
        }
    }

    #[test]
    fn invalid_edit_styles_are_rejected() {
        let cases = [
            (json!({"intensity": "nuclear"}), "intensity must be"),
            (
                json!({"edit_style": {"intensity": "nuclear"}}),
                "edit_style.intensity must be one of",
            ),
            (json!({"edit_style": {"volume": 11}}), "no key 'volume'"),
            (
                json!({"edit_style": {"music": "yes"}}),
                "edit_style.music must be true or false",
            ),
            (
                json!({"edit_style": {"censor": "beep"}}),
                "edit_style.censor must be one of",
            ),
            (
                json!({"edit_style": {"music_mood": "sad"}}),
                "edit_style.music_mood must be one of",
            ),
            (
                json!({"edit_style": "bold"}),
                "edit_style must be an object",
            ),
        ];
        for (extra, message) in cases {
            let mut value = json!({"url": URL});
            for (key, entry) in extra.as_object().unwrap() {
                value[key] = entry.clone();
            }
            let error = create_body(&args(value), None).unwrap_err().to_string();
            assert!(
                error.contains(message),
                "error {error:?} did not contain {message:?}"
            );
        }
    }

    #[test]
    fn source_ranges_are_forwarded() {
        let body = create_body(
            &args(json!({"url": URL, "start_seconds": 3600, "end_seconds": 10800})),
            None,
        )
        .unwrap();
        assert_eq!(
            body["source"],
            json!({"url": URL, "start_seconds": 3600.0, "end_seconds": 10800.0})
        );
        let body = create_body(&args(json!({"url": URL})), None).unwrap();
        assert_eq!(body["source"], json!({"url": URL}));
        let body = create_body(&args(json!({"url": URL, "start_seconds": 600})), None).unwrap();
        assert_eq!(body["source"], json!({"url": URL, "start_seconds": 600.0}));
    }

    #[test]
    fn invalid_source_ranges_are_rejected() {
        let error = create_body(&args(json!({"url": URL, "start_seconds": -1})), None)
            .unwrap_err()
            .to_string();
        assert!(error.contains("start_seconds must be"));
        let error = create_body(
            &args(json!({"url": URL, "start_seconds": 600, "end_seconds": 600})),
            None,
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("end_seconds must be after"));
    }

    #[test]
    fn live_streams_are_forwarded() {
        let channel = "https://www.twitch.tv/somestreamer";
        let body = create_body(&args(json!({"url": channel, "live_minutes": 45})), None).unwrap();
        assert_eq!(
            body["source"],
            json!({"url": channel, "live": {"window_seconds": 2700, "follow": false}})
        );
        let body =
            create_body(&args(json!({"url": channel, "keep_clipping": true})), None).unwrap();
        assert_eq!(
            body["source"]["live"],
            json!({"window_seconds": 1800, "follow": true})
        );
        let body = create_body(&args(json!({"url": channel})), None).unwrap();
        assert_eq!(body["source"], json!({"url": channel}));
        let error = create_body(
            &args(json!({"url": channel, "live_minutes": 30, "start_seconds": 10})),
            None,
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("not both"));
    }

    #[test]
    fn clip_lengths_are_forwarded() {
        for preset in ["auto", "short", "medium", "long"] {
            let body =
                create_body(&args(json!({"url": URL, "clip_length": preset})), None).unwrap();
            assert_eq!(body["clip_length"], preset);
        }
        let error = create_body(&args(json!({"url": URL, "clip_length": "custom"})), None)
            .unwrap_err()
            .to_string();
        assert!(error.contains("clip_length must be"));
    }

    #[test]
    fn filenames_are_safe() {
        assert_eq!(safe_filename("../../evil.mp4", "clip_x.mp4"), "evil.mp4");
        assert_eq!(safe_filename("My Clip", "clip_x.mp4"), "My_Clip.mp4");
        assert_eq!(safe_filename("clip.MP4", "clip_x.mp4"), "clip.MP4");
        assert_eq!(safe_filename("", "clip_x.mp4"), "clip_x.mp4");
    }

    #[test]
    fn clip_job_ids_are_validated() {
        assert!(valid_job_id("0123456789abcdef0123456789abcdef"));
        assert!(!valid_job_id("../../tasks"));
        assert!(!valid_job_id("0123"));
    }

    #[test]
    fn tool_names_match_the_python_server() {
        assert_eq!(
            tool_names(),
            [
                "rabclip_health",
                "rabclip_list_caption_templates",
                "rabclip_list_transitions",
                "rabclip_broll_status",
                "rabclip_list_fonts",
                "rabclip_billing_summary",
                "rabclip_create_clip_task",
                "rabclip_create_clip",
                "rabclip_list_workflows",
                "rabclip_list_edit_styles",
                "rabclip_list_tasks",
                "rabclip_get_task",
                "rabclip_wait_for_task",
                "rabclip_list_clips",
                "rabclip_download_clip",
                "rabclip_export_clip",
                "rabclip_cancel_task",
                "rabclip_resume_task",
                "rabclip_delete_task"
            ]
        );
    }
}
