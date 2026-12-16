//! Task read routes.
//!
//! `GET /tasks/` lists the caller's active workspace (personal or team).
//! `GET /tasks/{task_id}` returns one task with its clips, and the clip routes
//! serve a task's clips and their rendered files. All of them apply the same
//! strict tenant isolation as `api/routes/tasks.py`: the owner, a member of the
//! task's team, or an admin reading a still-active task.

use std::convert::Infallible;
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, Request as HttpRequest, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::Json;
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::{json, Value};
use tower::ServiceExt;
use tower_http::services::ServeFile;

use super::{error_body, error_body_value, AppState};
use crate::admin_auth::user_is_admin;
use crate::auth::{resolve_auth_context, resolve_authenticated_user_id, AuthContext};
use crate::billing;
use crate::config::Config;
use crate::edit_style;
use crate::feature_flags::{self, client_platform};
use crate::progress;
use crate::repositories::{clips, tasks};
use crate::workflows::{access, options};

/// Statuses an admin may read even when they do not own the task.
const ADMIN_READABLE_TASK_STATUSES: [&str; 3] = ["queued", "processing", "pending"];

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct ListTasksQuery {
    limit: Option<i64>,
    offset: Option<i64>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct ClipFileQuery {
    download: Option<bool>,
}

fn auth_failure(error: crate::auth::AuthError) -> Response {
    error_body(error.status, &error.detail)
}

fn storage_failure(context: &str, error: sqlx::Error) -> Response {
    tracing::error!(%error, "{context}");
    error_body(
        StatusCode::INTERNAL_SERVER_ERROR,
        &format!("{context}: {error}"),
    )
}

/// `GET /tasks/` and `GET /tasks`.
pub async fn list_tasks(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<ListTasksQuery>,
) -> Response {
    let Some(pool) = state.db.as_ref() else {
        return error_body(
            StatusCode::SERVICE_UNAVAILABLE,
            "Database is not configured",
        );
    };

    let limit = query.limit.unwrap_or(50);
    let offset = query.offset.unwrap_or(0);
    if limit < 0 || offset < 0 {
        return error_body(
            StatusCode::UNPROCESSABLE_ENTITY,
            "limit and offset must be greater than or equal to 0",
        );
    }

    let auth = match resolve_auth_context(Some(pool), &headers, &state.config, false).await {
        Ok(auth) => auth,
        Err(error) => return auth_failure(error),
    };

    match tasks::list_envelope(pool, &auth.user_id, auth.team_id.as_deref(), limit, offset).await {
        Ok(envelope) => Json(envelope).into_response(),
        Err(error) => storage_failure("Error retrieving tasks", error),
    }
}

/// `GET /tasks/billing/summary`.
pub async fn billing_summary(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let Some(pool) = state.db.as_ref() else {
        return error_body(
            StatusCode::SERVICE_UNAVAILABLE,
            "Database is not configured",
        );
    };

    let auth = match resolve_auth_context(Some(pool), &headers, &state.config, false).await {
        Ok(auth) => auth,
        Err(error) => return auth_failure(error),
    };

    match billing::get_usage_summary(pool, &state.config, &auth.user_id, auth.team_id.as_deref())
        .await
    {
        Ok(summary) => Json(summary).into_response(),
        Err(sqlx::Error::RowNotFound) => error_body(StatusCode::NOT_FOUND, "Team not found"),
        Err(error) => storage_failure("Error retrieving billing summary", error),
    }
}

/// `GET /tasks/workflows`.
pub async fn list_workflows(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let Some(pool) = state.db.as_ref() else {
        return error_body(
            StatusCode::SERVICE_UNAVAILABLE,
            "Database is not configured",
        );
    };

    let user_id = match resolve_authenticated_user_id(Some(pool), &headers, &state.config).await {
        Ok(user_id) => user_id,
        Err(error) => return auth_failure(error),
    };

    let platform = client_platform(&headers);
    match access::allowed_workflows(Some(pool), &user_id, platform, &state.config).await {
        Ok(allowed) => Json(options::workflows_info(&allowed)).into_response(),
        Err(error) => storage_failure("Error loading workflows", error),
    }
}

/// `GET /tasks/edit-styles`.
pub async fn edit_styles(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let Some(pool) = state.db.as_ref() else {
        return error_body(
            StatusCode::SERVICE_UNAVAILABLE,
            "Database is not configured",
        );
    };

    let user_id = match resolve_authenticated_user_id(Some(pool), &headers, &state.config).await {
        Ok(user_id) => user_id,
        Err(error) => return auth_failure(error),
    };

    let platform = client_platform(&headers);
    let enabled = feature_flags::is_enabled(
        Some(pool),
        feature_flags::DYNAMIC_EDITS,
        platform,
        Some(&user_id),
    )
    .await;

    Json(json!({
        "enabled": enabled,
        "intensities": edit_style::INTENSITIES,
        "defaults": edit_style::EditStyle::defaults_json(),
        "settings": edit_style::EditStyle::schema(),
        "music_moods": edit_style::MOODS,
        "grades": edit_style::GRADES,
        "templates": edit_style::LISTED_FX_CAPTION_TEMPLATES,
        "reactions_available": edit_style::reactions_available(
            &state.config.reactions_provider,
            state.config.giphy_api_key.as_deref(),
        ),
    }))
    .into_response()
}

/// Strict tenant isolation for personal and team-scoped tasks.
async fn can_access_task(
    pool: &sqlx::PgPool,
    auth: &AuthContext,
    task: &Value,
) -> Result<bool, sqlx::Error> {
    let task_team_id = task.get("team_id").and_then(Value::as_str);

    if let Some(task_team_id) = task_team_id {
        // A team-scoped API key may only access tasks in its own team.
        if auth.via_api_key && auth.team_id.as_deref() != Some(task_team_id) {
            return Ok(false);
        }
        if auth.team_id.as_deref() == Some(task_team_id) {
            return Ok(true);
        }
        return Ok(
            crate::auth::get_member_role(pool, task_team_id, &auth.user_id)
                .await?
                .is_some(),
        );
    }

    // Personal task: never accessible via a team-scoped API key, and only by owner.
    if auth.via_api_key && auth.team_id.is_some() {
        return Ok(false);
    }
    Ok(task.get("user_id").and_then(Value::as_str) == Some(auth.user_id.as_str()))
}

/// The caller and a task they own, reach through its team, or read as an admin.
pub(crate) async fn authorize_reader(
    pool: &sqlx::PgPool,
    config: &Config,
    headers: &HeaderMap,
    task_id: &str,
) -> Result<Value, Response> {
    let auth = resolve_auth_context(Some(pool), headers, config, false)
        .await
        .map_err(auth_failure)?;

    let task = match tasks::get_task_by_id(pool, task_id).await {
        Ok(Some(task)) => task,
        Ok(None) => return Err(error_body(StatusCode::NOT_FOUND, "Task not found")),
        Err(error) => return Err(storage_failure("Error retrieving task", error)),
    };

    let allowed = can_access_task(pool, &auth, &task)
        .await
        .map_err(|error| storage_failure("Error checking task access", error))?;
    if allowed {
        return Ok(task);
    }

    let active = task
        .get("status")
        .and_then(Value::as_str)
        .is_some_and(|status| ADMIN_READABLE_TASK_STATUSES.contains(&status));
    let admin = if active {
        user_is_admin(pool, &auth.user_id).await.unwrap_or(false)
    } else {
        false
    };
    if admin {
        Ok(task)
    } else {
        Err(error_body(
            StatusCode::FORBIDDEN,
            "Not authorized for this task",
        ))
    }
}

/// `GET /tasks/{task_id}`.
pub async fn get_task(
    State(state): State<AppState>,
    Path(task_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let Some(pool) = state.db.as_ref() else {
        return error_body(
            StatusCode::SERVICE_UNAVAILABLE,
            "Database is not configured",
        );
    };

    if let Err(error) = authorize_reader(pool, &state.config, &headers, &task_id).await {
        return error;
    }

    match tasks::get_task_detail(pool, &task_id).await {
        Ok(Some(task)) => Json(task).into_response(),
        Ok(None) => error_body(StatusCode::NOT_FOUND, "Task not found"),
        Err(error) => storage_failure("Error retrieving task", error),
    }
}

/// `GET /tasks/{task_id}/progress`: live progress as Server-Sent Events.
///
/// Sends the task row's current state, then follows the Redis progress channel.
/// A five-second poll of the row runs alongside it, so a status change the
/// worker never published still closes the stream and the browser's own
/// reconciliation settles on the truth.
pub async fn task_progress(
    State(state): State<AppState>,
    Path(task_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let Some(pool) = state.db.as_ref() else {
        return error_body(
            StatusCode::SERVICE_UNAVAILABLE,
            "Database is not configured",
        );
    };

    let task = match authorize_reader(pool, &state.config, &headers, &task_id).await {
        Ok(task) => task,
        Err(response) => return response,
    };

    let initial = progress::initial_status_payload(&task, &task_id);
    if let Some(status) = progress::payload_status(&initial) {
        if progress::is_terminal(Some(status)) {
            let status = status.to_string();
            let stream = async_stream::stream! {
                yield Ok::<Event, Infallible>(sse_event("status", &initial));
                yield Ok(sse_event("close", &progress::close_payload(&status)));
            };
            return Sse::new(stream)
                .keep_alive(KeepAlive::default())
                .into_response();
        }
    }

    let client = progress::client_from_config(&state.config).ok();
    let pool = pool.clone();
    let poll_task_id = task_id.clone();

    let stream = async_stream::stream! {
        yield Ok::<Event, Infallible>(sse_event("status", &initial));
        let mut last = initial.to_string();

        let mut pubsub = match client {
            Some(client) => match progress::subscribe(&client, &task_id).await {
                Ok(pubsub) => Some(pubsub),
                Err(error) => {
                    tracing::warn!(%error, task_id = %task_id, "Progress subscription failed; polling instead");
                    None
                }
            },
            None => None,
        };

        let mut ticker = tokio::time::interval(Duration::from_secs(5));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            // Either a published update or a chance to re-read the row.
            let message = match pubsub.as_mut() {
                Some(pubsub) => {
                    let mut messages = pubsub.on_message();
                    tokio::select! {
                        message = messages.next() => Some(message),
                        _ = ticker.tick() => None,
                    }
                }
                None => {
                    ticker.tick().await;
                    None
                }
            };

            let payload = match message {
                Some(Some(message)) => match message.get_payload::<String>() {
                    Ok(raw) => serde_json::from_str::<Value>(&raw).ok(),
                    Err(error) => {
                        tracing::warn!(%error, task_id = %poll_task_id, "Ignoring malformed progress message");
                        None
                    }
                },
                Some(None) => {
                    // The channel closed; keep waiting on the row instead.
                    pubsub = None;
                    None
                }
                None => None,
            };

            let payload = match payload {
                Some(payload) => payload,
                None => match tasks::get_task_by_id(&pool, &poll_task_id).await {
                    Ok(Some(task)) => progress::initial_status_payload(&task, &poll_task_id),
                    Ok(None) => break,
                    Err(error) => {
                        tracing::warn!(%error, task_id = %poll_task_id, "Could not poll task progress");
                        continue;
                    }
                },
            };

            let event_type = progress::event_type(&payload).to_string();
            let status = progress::payload_status(&payload).map(str::to_string);
            let serialized = payload.to_string();
            if serialized != last {
                last = serialized;
                yield Ok::<Event, Infallible>(sse_event(&event_type, &payload));
            }
            if let Some(status) = status.as_deref() {
                if progress::is_terminal(Some(status)) {
                    yield Ok(sse_event("close", &progress::close_payload(status)));
                    break;
                }
            }
        }
    };

    Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response()
}

fn sse_event(event: &str, data: &Value) -> Event {
    Event::default().event(event).data(data.to_string())
}

/// `GET /tasks/{task_id}/clips`.
pub async fn list_clips(
    State(state): State<AppState>,
    Path(task_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let Some(pool) = state.db.as_ref() else {
        return error_body(
            StatusCode::SERVICE_UNAVAILABLE,
            "Database is not configured",
        );
    };

    if let Err(error) = authorize_reader(pool, &state.config, &headers, &task_id).await {
        return error;
    }

    match clips::get_clips_by_task(pool, &task_id).await {
        Ok(rows) => {
            let public_clips: Vec<Value> = rows.into_iter().map(clips::public_clip).collect();
            let total_clips = public_clips.len();
            Json(json!({
                "task_id": task_id,
                "clips": public_clips,
                "total_clips": total_clips,
            }))
            .into_response()
        }
        Err(error) => storage_failure("Error retrieving clips", error),
    }
}

/// `GET /tasks/{task_id}/clips/{clip_id}/file`.
pub async fn get_clip_file(
    State(state): State<AppState>,
    Path((task_id, clip_id)): Path<(String, String)>,
    headers: HeaderMap,
    Query(query): Query<ClipFileQuery>,
) -> Response {
    let Some(pool) = state.db.as_ref() else {
        return error_body(
            StatusCode::SERVICE_UNAVAILABLE,
            "Database is not configured",
        );
    };

    if let Err(error) = authorize_reader(pool, &state.config, &headers, &task_id).await {
        return error;
    }

    let clip = match clips::get_clip_file(pool, &clip_id).await {
        Ok(Some(clip)) if clip.task_id == task_id => clip,
        Ok(_) => return error_body(StatusCode::NOT_FOUND, "Clip not found"),
        Err(error) => return storage_failure("Error retrieving clip", error),
    };

    // Object storage is not part of the local, key-free build yet.
    if clip.file_path.starts_with("s3://") {
        return error_body(
            StatusCode::SERVICE_UNAVAILABLE,
            "Object storage is not available in this build",
        );
    }

    match tokio::fs::metadata(&clip.file_path).await {
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => return error_body(StatusCode::NOT_FOUND, "Clip file not found"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return error_body(StatusCode::NOT_FOUND, "Clip file not found")
        }
        Err(error) => {
            tracing::error!(%error, path = %clip.file_path, "Could not stat clip file");
            return error_body(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Could not read clip file",
            );
        }
    }

    // `ServeFile` handles ranges, conditional requests and the video MIME type.
    let mut request = HttpRequest::builder()
        .method(Method::GET)
        .uri("/")
        .body(Body::empty())
        .expect("a valid static request");
    *request.headers_mut() = headers;

    let mut response = match ServeFile::new(&clip.file_path).oneshot(request).await {
        Ok(response) => response.map(Body::new),
        Err(error) => {
            tracing::error!(%error, path = %clip.file_path, "Could not serve clip file");
            return error_body(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Could not read clip file",
            );
        }
    };

    let disposition = if query.download == Some(true) {
        "attachment"
    } else {
        "inline"
    };
    let filename = clip.filename.replace(['"', '\r', '\n'], "");
    if let Ok(value) = HeaderValue::from_str(&format!("{disposition}; filename=\"{filename}\"")) {
        response
            .headers_mut()
            .insert(header::CONTENT_DISPOSITION, value);
    }
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );

    response
}

fn json_string(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
}

pub(crate) fn normalize_font_family(value: Option<&Value>) -> Option<String> {
    json_string(value)
}

pub(crate) fn normalize_font_size(value: Option<&Value>, default: i32) -> Option<i32> {
    let parsed = match value {
        None | Some(Value::Null) => return None,
        Some(Value::Number(number)) => number.as_i64().map(|v| v as i32),
        Some(Value::String(text)) if text.trim().is_empty() => return None,
        Some(Value::String(text)) => text.trim().parse::<i32>().ok(),
        _ => None,
    }
    .unwrap_or(default);
    Some(parsed.clamp(12, 72))
}

pub(crate) fn normalize_font_color(value: Option<&Value>, default: &str) -> Option<String> {
    let value = value?;
    if matches!(value, Value::Null) || json_string(Some(value)).is_none() {
        return None;
    }
    let text = value.as_str().unwrap_or_default().trim();
    let valid = text.len() == 7
        && text.starts_with('#')
        && text.chars().skip(1).all(|ch| ch.is_ascii_hexdigit());
    if valid {
        Some(text.to_ascii_uppercase())
    } else {
        Some(default.to_string())
    }
}

pub(crate) fn determine_source_type(url: &str) -> Result<&'static str, &'static str> {
    if url.starts_with("upload://") {
        return Ok("video_url");
    }
    let trimmed = url.trim();
    let lower = trimmed.to_ascii_lowercase();
    if !lower.starts_with("http://") && !lower.starts_with("https://") {
        return Err("Only YouTube, Twitch, Kick, or upload:// sources are supported");
    }
    if crate::source_identity::youtube_video_id(trimmed).is_some() {
        return Ok("youtube");
    }
    if let Some(stream) = crate::source_identity::detect_stream_source(trimmed) {
        return Ok(stream.source);
    }
    Ok("video_url")
}

fn normalize_output_format(value: Option<&Value>) -> String {
    match value.and_then(Value::as_str) {
        Some("vertical_fit") => "vertical_fit".to_string(),
        Some("vertical_pan") => "vertical_pan".to_string(),
        Some("vertical_split") => "vertical_split".to_string(),
        Some("original") => "original".to_string(),
        _ => "vertical".to_string(),
    }
}

/// `POST /tasks/`: create a local no-key generation task.
pub async fn create_task(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let Some(pool) = state.db.as_ref() else {
        return error_body(
            StatusCode::SERVICE_UNAVAILABLE,
            "Database is not configured",
        );
    };

    let auth = match resolve_auth_context(Some(pool), &headers, &state.config, false).await {
        Ok(auth) => auth,
        Err(error) => return auth_failure(error),
    };

    let Some(data) = body.as_object() else {
        return error_body(StatusCode::BAD_REQUEST, "Request body must be an object");
    };
    let Some(source) = data.get("source").and_then(Value::as_object) else {
        return error_body(StatusCode::BAD_REQUEST, "Source URL is required");
    };
    let Some(raw_url) = source.get("url").and_then(Value::as_str).map(str::trim) else {
        return error_body(StatusCode::BAD_REQUEST, "Source URL is required");
    };
    if raw_url.is_empty() {
        return error_body(StatusCode::BAD_REQUEST, "Source URL is required");
    }

    let requested_range = match crate::source_range::parse_requested_range(source) {
        Ok(range) => range,
        Err(error) => return error_body_value(StatusCode::UNPROCESSABLE_ENTITY, error.to_detail()),
    };

    let source_type = match determine_source_type(raw_url) {
        Ok(source_type) => source_type,
        Err(message) => return error_body(StatusCode::UNPROCESSABLE_ENTITY, message),
    };

    let font_options = data
        .get("font_options")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let font_family = normalize_font_family(font_options.get("font_family"));
    let font_size = normalize_font_size(font_options.get("font_size"), 24);
    let font_color = normalize_font_color(font_options.get("font_color"), "#FFFFFF");

    let caption_template =
        json_string(data.get("caption_template")).unwrap_or_else(|| "default".to_string());
    let processing_mode = match json_string(data.get("processing_mode")).as_deref() {
        Some("balanced") => "balanced".to_string(),
        Some("quality") => "quality".to_string(),
        _ => "fast".to_string(),
    };
    let output_format = normalize_output_format(data.get("output_format"));
    let add_subtitles = data
        .get("add_subtitles")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let clip_length = match crate::clip_duration::validate_clip_length(
        data.get("clip_length")
            .unwrap_or(&Value::String("auto".to_string())),
    ) {
        Ok(value) => value,
        Err(_) => {
            return error_body(
                StatusCode::UNPROCESSABLE_ENTITY,
                "clip_length must be auto, short, medium, or long",
            )
        }
    };

    let workflow_spec = match crate::workflows::options::parse_workflow_request(&body, &clip_length)
    {
        Ok(spec) => spec,
        Err(error) => return error_body_value(StatusCode::UNPROCESSABLE_ENTITY, error.to_detail()),
    };
    if workflow_spec.workflow != crate::workflows::contracts::Workflow::Highlights {
        return error_body(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Only the highlights workflow is available in this local build.",
        );
    }
    if requested_range.is_some()
        && !crate::source_range::workflow_supports_range(workflow_spec.workflow.as_str())
    {
        return error_body_value(
            StatusCode::UNPROCESSABLE_ENTITY,
            crate::source_range::SourceRangeError::new(
                "Picking a part of a video works with highlights. Choose highlights, or a shorter video.",
            )
            .to_detail(),
        );
    }

    let edit_style = match crate::edit_style::parse_edit_style(data.get("edit_style")) {
        Ok(style) => style,
        Err(error) => {
            return error_body_value(
                StatusCode::UNPROCESSABLE_ENTITY,
                json!({ "code": "INVALID_EDIT_STYLE", "message": error.0 }),
            )
        }
    };
    let edit_style_json = edit_style.to_json();
    let edit_style_value = (!edit_style_json.is_empty()).then(|| Value::Object(edit_style_json));

    let cleanup = crate::clip_cleanup::new_task_cleanup_settings(data);

    let mut source_url = raw_url.to_string();
    let mut source_title = json_string(source.get("title"));
    let mut duration_seconds: Option<f64> = None;

    if source_type == "video_url" && source_url.starts_with("upload://") {
        let Some(path) =
            crate::api::upload::resolve_upload_path(&state.config.temp_dir, &source_url)
        else {
            return error_body(StatusCode::BAD_REQUEST, "Invalid upload reference");
        };
        match tokio::fs::metadata(&path).await {
            Ok(meta) if meta.is_file() => {}
            _ => return error_body(StatusCode::NOT_FOUND, "Video file not found"),
        }
        let probed = rabclip_core::media::probe_duration(&path).ok();
        duration_seconds = probed.filter(|value| value.is_finite() && *value > 0.0);
        if source_title.is_none() {
            source_title = path
                .file_name()
                .and_then(|name| name.to_str())
                .map(|name| name.to_string());
        }
    } else if source_type == "youtube" {
        if let Some(canonical) = crate::source_identity::youtube_video_id(&source_url) {
            source_url = format!("https://www.youtube.com/watch?v={canonical}");
        }
        source_title = source_title.or_else(|| Some("YouTube Video".to_string()));
    } else {
        source_title = source_title.or_else(|| Some("Video".to_string()));
    }

    let source_range = match crate::source_range::resolve_source_range(
        requested_range.as_ref(),
        duration_seconds.unwrap_or(f64::NAN),
        None,
        false,
    ) {
        Ok(range) => range,
        Err(error) => return error_body_value(StatusCode::UNPROCESSABLE_ENTITY, error.to_detail()),
    };
    // If we don't know duration yet (remote URL), keep the requested range only when it has both ends.
    let source_range = if duration_seconds.is_none() {
        match requested_range {
            Some(requested) => match (requested.start, requested.end) {
                (start, Some(end)) => {
                    let start = start.unwrap_or(0.0).max(0.0);
                    if end <= start {
                        return error_body_value(
                            StatusCode::UNPROCESSABLE_ENTITY,
                            crate::source_range::SourceRangeError::new(
                                "The end of the part must come after its start.",
                            )
                            .to_detail(),
                        );
                    }
                    Some(crate::source_range::SourceRange::new(
                        (start + 0.5).floor() as i64,
                        end,
                        None,
                    ))
                }
                _ => None,
            },
            None => None,
        }
    } else {
        source_range
    };

    let mut source_key =
        crate::source_identity::source_key_for_url(Some(pool), &auth.user_id, &source_url).await;
    if let (Some(key), Some(range)) = (source_key.as_ref(), source_range.as_ref()) {
        source_key = Some(format!(
            "{key}|range:{}",
            range.cache_suffix().trim_start_matches("|range:")
        ));
    }
    if let Some(key) = source_key.as_deref() {
        match tasks::find_active_source_task(
            pool,
            &auth.user_id,
            auth.team_id.as_deref(),
            key,
            &output_format,
        )
        .await
        {
            Ok(Some(existing)) => {
                return Json(crate::source_identity::duplicate_source_response(
                    &existing.id,
                    Some(&existing.id),
                ))
                .into_response();
            }
            Ok(None) => {}
            Err(error) => return storage_failure("Error checking for duplicate tasks", error),
        }
    }

    let mut metadata = serde_json::Map::new();
    metadata.insert(
        "output_format".to_string(),
        Value::String(output_format.clone()),
    );
    metadata.insert("add_subtitles".to_string(), Value::Bool(add_subtitles));
    metadata.insert(
        "clip_length".to_string(),
        Value::String(clip_length.clone()),
    );
    metadata.insert(
        "cut_long_pauses".to_string(),
        Value::Bool(cleanup.cut_long_pauses),
    );
    metadata.insert(
        "pause_threshold_ms".to_string(),
        json!(cleanup.pause_threshold_ms),
    );
    metadata.insert(
        "remove_filler_words".to_string(),
        Value::Bool(cleanup.remove_filler_words),
    );
    metadata.insert("filtered_words".to_string(), json!(cleanup.filtered_words));
    if let Some(key) = source_key {
        metadata.insert("source_key".to_string(), Value::String(key));
    }
    if let Some(range) = source_range.as_ref() {
        metadata.insert(
            crate::source_range::METADATA_KEY.to_string(),
            range.to_metadata(),
        );
    }

    let task = tasks::NewTask {
        user_id: auth.user_id.clone(),
        team_id: auth.team_id.clone(),
        source_url: source_url.clone(),
        source_type: source_type.to_string(),
        source_title: source_title.unwrap_or_else(|| "Video".to_string()),
        status: "queued".to_string(),
        font_family,
        font_size,
        font_color,
        caption_template,
        processing_mode,
        source_duration_seconds: duration_seconds.map(|value| value.round() as i32),
        workflow: workflow_spec.workflow.as_str().to_string(),
        workflow_options: Value::Object(workflow_spec.options.to_json()),
        edit_style: edit_style_value,
        source_metadata: Value::Object(metadata),
    };

    match tasks::create_task_with_source(pool, task).await {
        Ok(task_id) => Json(json!({
            "task_id": task_id,
            "job_id": null,
            "message": "Task created and queued for processing"
        }))
        .into_response(),
        Err(error) => storage_failure("Error creating task", error),
    }
}

/// Whether a task is a free preview that has not been unlocked by a plan.
fn is_locked_preview(task: &Value) -> bool {
    match task.get("preview") {
        Some(Value::Object(state)) => !matches!(
            state.get("unlocked_at"),
            Some(value) if !matches!(value, Value::Null | Value::Bool(false)) && value.as_str() != Some("")
        ),
        _ => false,
    }
}

fn preview_locked_response(summary: Value) -> Response {
    let body = json!({
        "detail": {
            "code": "PREVIEW_LOCKED",
            "message": "Editing this clip comes with a plan. Pick one to unlock every clip in this video.",
            "billing": summary,
        },
        "trace_id": crate::observability::get_trace_id(),
    });
    (StatusCode::PAYMENT_REQUIRED, Json(body)).into_response()
}

/// A locked free preview may still be deleted, cancelled or unlocked. Any other
/// edit needs a plan; the caller passes `allowed` when the route is one of those.
async fn refuse_locked_preview(
    pool: &sqlx::PgPool,
    config: &Config,
    user_id: &str,
    task: &Value,
    allowed: bool,
) -> Option<Response> {
    if allowed || !is_locked_preview(task) {
        return None;
    }
    let summary = billing::get_usage_summary(pool, config, user_id, None)
        .await
        .ok()?;
    let plan = summary.get("plan").and_then(Value::as_str).unwrap_or("");
    let status = summary
        .get("subscription_status")
        .and_then(Value::as_str)
        .unwrap_or("");
    let provider = summary.get("subscription_provider").and_then(Value::as_str);
    if billing::grants_paid_access(plan, status, provider) {
        return None;
    }
    Some(preview_locked_response(summary))
}

/// The caller and a task they own or reach through its team, for mutations.
///
/// Unlike [`authorize_reader`] this never grants the admin read bypass, matching
/// `_require_task_owner`, and it refuses edits to a locked free preview.
pub(crate) async fn authorize_owner(
    pool: &sqlx::PgPool,
    config: &Config,
    headers: &HeaderMap,
    task_id: &str,
    allow_locked_preview: bool,
) -> Result<(AuthContext, Value), Response> {
    let auth = resolve_auth_context(Some(pool), headers, config, false)
        .await
        .map_err(auth_failure)?;

    let task = match tasks::get_task_by_id(pool, task_id).await {
        Ok(Some(task)) => task,
        Ok(None) => return Err(error_body(StatusCode::NOT_FOUND, "Task not found")),
        Err(error) => return Err(storage_failure("Error retrieving task", error)),
    };

    let allowed = can_access_task(pool, &auth, &task)
        .await
        .map_err(|error| storage_failure("Error checking task access", error))?;
    if !allowed {
        return Err(error_body(
            StatusCode::FORBIDDEN,
            "Not authorized for this task",
        ));
    }

    if let Some(response) =
        refuse_locked_preview(pool, config, &auth.user_id, &task, allow_locked_preview).await
    {
        return Err(response);
    }

    Ok((auth, task))
}

/// `secrets.token_urlsafe(32)`: 32 random bytes, base64url without padding.
fn share_token() -> String {
    use base64::Engine as _;
    use rand::RngCore as _;

    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// Best-effort unlink of a local render. Object-store paths and missing files
/// are left alone; the process still succeeds.
async fn remove_local_file(path: &str) {
    if path.starts_with("s3://") {
        return;
    }
    if let Err(error) = tokio::fs::remove_file(path).await {
        if error.kind() != std::io::ErrorKind::NotFound {
            tracing::warn!(%error, path, "Could not remove clip file");
        }
    }
}

/// `PATCH /tasks/{task_id}`: rename the task's source.
pub async fn rename_task(
    State(state): State<AppState>,
    Path(task_id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let Some(pool) = state.db.as_ref() else {
        return error_body(
            StatusCode::SERVICE_UNAVAILABLE,
            "Database is not configured",
        );
    };

    let title = match body.get("title") {
        Some(Value::String(title)) if !title.trim().is_empty() => title.clone(),
        _ => return error_body(StatusCode::BAD_REQUEST, "Title is required"),
    };

    let (_auth, task) = match authorize_owner(pool, &state.config, &headers, &task_id, false).await
    {
        Ok(result) => result,
        Err(response) => return response,
    };

    let Some(source_id) = task.get("source_id").and_then(Value::as_str) else {
        return error_body(StatusCode::NOT_FOUND, "Task not found");
    };

    match tasks::update_source_title(pool, source_id, &title).await {
        Ok(()) => Json(json!({
            "message": "Task updated successfully",
            "task_id": task_id,
        }))
        .into_response(),
        Err(error) => storage_failure("Error updating task", error),
    }
}

/// `DELETE /tasks/{task_id}`: delete the task and its clips.
pub async fn delete_task(
    State(state): State<AppState>,
    Path(task_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let Some(pool) = state.db.as_ref() else {
        return error_body(
            StatusCode::SERVICE_UNAVAILABLE,
            "Database is not configured",
        );
    };

    if let Err(response) = authorize_owner(pool, &state.config, &headers, &task_id, true).await {
        return response;
    }

    // The clip rows cascade with the task; unlink their local files first.
    let paths = clips::file_paths_for_task(pool, &task_id)
        .await
        .unwrap_or_default();

    match tasks::delete_task(pool, &task_id).await {
        Ok(()) => {
            for path in paths {
                remove_local_file(&path).await;
            }
            Json(json!({ "message": "Task deleted successfully" })).into_response()
        }
        Err(error) => storage_failure("Error deleting task", error),
    }
}

/// `DELETE /tasks/{task_id}/clips/{clip_id}`: delete one clip.
pub async fn delete_clip(
    State(state): State<AppState>,
    Path((task_id, clip_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let Some(pool) = state.db.as_ref() else {
        return error_body(
            StatusCode::SERVICE_UNAVAILABLE,
            "Database is not configured",
        );
    };

    if let Err(response) = authorize_owner(pool, &state.config, &headers, &task_id, false).await {
        return response;
    }

    let clip = match clips::get_clip_file(pool, &clip_id).await {
        Ok(Some(clip)) if clip.task_id == task_id => clip,
        Ok(_) => return error_body(StatusCode::NOT_FOUND, "Clip not found"),
        Err(error) => return storage_failure("Error retrieving clip", error),
    };

    match clips::delete_clip(pool, &clip_id).await {
        Ok(()) => {
            remove_local_file(&clip.file_path).await;
            Json(json!({ "message": "Clip deleted successfully" })).into_response()
        }
        Err(error) => storage_failure("Error deleting clip", error),
    }
}

/// `POST /tasks/{task_id}/share`: enable a stable, read-only share URL.
pub async fn share_task(
    State(state): State<AppState>,
    Path(task_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let Some(pool) = state.db.as_ref() else {
        return error_body(
            StatusCode::SERVICE_UNAVAILABLE,
            "Database is not configured",
        );
    };

    let (_auth, task) = match authorize_owner(pool, &state.config, &headers, &task_id, false).await
    {
        Ok(result) => result,
        Err(response) => return response,
    };

    if task.get("status").and_then(Value::as_str) != Some("completed") {
        return error_body(
            StatusCode::CONFLICT,
            "Only completed generations can be shared",
        );
    }

    match tasks::enable_sharing(pool, &task_id, &share_token()).await {
        Ok(Some(token)) => Json(json!({
            "share_token": token,
            "share_path": format!("/share/{token}"),
        }))
        .into_response(),
        Ok(None) => error_body(StatusCode::NOT_FOUND, "Task not found"),
        Err(error) => storage_failure("Error sharing task", error),
    }
}

/// `DELETE /tasks/{task_id}/share`: revoke the public URL.
pub async fn unshare_task(
    State(state): State<AppState>,
    Path(task_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let Some(pool) = state.db.as_ref() else {
        return error_body(
            StatusCode::SERVICE_UNAVAILABLE,
            "Database is not configured",
        );
    };

    if let Err(response) = authorize_owner(pool, &state.config, &headers, &task_id, false).await {
        return response;
    }

    match tasks::disable_sharing(pool, &task_id).await {
        Ok(_) => Json(json!({ "message": "Share link disabled" })).into_response(),
        Err(error) => storage_failure("Error unsharing task", error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use axum::http::Request as HttpRequest;
    use http_body_util::BodyExt;

    use crate::api::create_app;
    use crate::config::Config;

    fn state_without_database() -> AppState {
        AppState {
            config: Arc::new(Config::default()),
            db: None,
        }
    }

    async fn body_json(response: Response) -> Value {
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn list_tasks_without_a_database_is_unavailable() {
        let response = create_app(state_without_database())
            .oneshot(
                HttpRequest::builder()
                    .uri("/tasks/")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            body_json(response).await["detail"],
            "Database is not configured"
        );
    }

    #[tokio::test]
    async fn task_detail_without_a_database_is_unavailable() {
        let response = create_app(state_without_database())
            .oneshot(
                HttpRequest::builder()
                    .uri("/tasks/task-1")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn clip_list_without_a_database_is_unavailable() {
        let response = create_app(state_without_database())
            .oneshot(
                HttpRequest::builder()
                    .uri("/tasks/task-1/clips")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn clip_file_without_a_database_is_unavailable() {
        let response = create_app(state_without_database())
            .oneshot(
                HttpRequest::builder()
                    .uri("/tasks/task-1/clips/clip-1/file")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn billing_summary_without_a_database_is_unavailable() {
        let response = create_app(state_without_database())
            .oneshot(
                HttpRequest::builder()
                    .uri("/tasks/billing/summary")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn workflows_without_a_database_is_unavailable() {
        let response = create_app(state_without_database())
            .oneshot(
                HttpRequest::builder()
                    .uri("/tasks/workflows")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn edit_styles_without_a_database_is_unavailable() {
        let response = create_app(state_without_database())
            .oneshot(
                HttpRequest::builder()
                    .uri("/tasks/edit-styles")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn rename_task_without_a_database_is_unavailable() {
        let response = create_app(state_without_database())
            .oneshot(
                HttpRequest::builder()
                    .method("PATCH")
                    .uri("/tasks/task-1")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"title":"New title"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            body_json(response).await["detail"],
            "Database is not configured"
        );
    }

    #[tokio::test]
    async fn delete_task_without_a_database_is_unavailable() {
        let response = create_app(state_without_database())
            .oneshot(
                HttpRequest::builder()
                    .method("DELETE")
                    .uri("/tasks/task-1")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn delete_clip_without_a_database_is_unavailable() {
        let response = create_app(state_without_database())
            .oneshot(
                HttpRequest::builder()
                    .method("DELETE")
                    .uri("/tasks/task-1/clips/clip-1")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn share_task_without_a_database_is_unavailable() {
        let response = create_app(state_without_database())
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/tasks/task-1/share")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn unshare_task_without_a_database_is_unavailable() {
        let response = create_app(state_without_database())
            .oneshot(
                HttpRequest::builder()
                    .method("DELETE")
                    .uri("/tasks/task-1/share")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn task_progress_without_a_database_is_unavailable() {
        let response = create_app(state_without_database())
            .oneshot(
                HttpRequest::builder()
                    .uri("/tasks/task-1/progress")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[test]
    fn upload_references_are_local_sources() {
        assert_eq!(determine_source_type("upload://abc.mp4"), Ok("video_url"));
    }

    #[test]
    fn recognised_platforms_get_their_own_source_type() {
        assert_eq!(
            determine_source_type("https://www.youtube.com/watch?v=dQw4w9WgXcQ"),
            Ok("youtube")
        );
        assert_eq!(
            determine_source_type("https://twitch.tv/videos/4242"),
            Ok("twitch")
        );
        assert_eq!(
            determine_source_type("https://example.com/a.mp4"),
            Ok("video_url")
        );
    }

    #[test]
    fn non_http_sources_are_rejected() {
        assert!(determine_source_type("ftp://example.com/a.mp4").is_err());
        assert!(determine_source_type("/local/file.mp4").is_err());
    }

    #[test]
    fn output_format_falls_back_to_vertical() {
        assert_eq!(normalize_output_format(None), "vertical");
        assert_eq!(
            normalize_output_format(Some(&Value::String("bogus".into()))),
            "vertical"
        );
        assert_eq!(
            normalize_output_format(Some(&Value::String("vertical_fit".into()))),
            "vertical_fit"
        );
        assert_eq!(
            normalize_output_format(Some(&Value::String("original".into()))),
            "original"
        );
    }

    #[test]
    fn font_size_is_clamped_and_defaults_when_unparseable() {
        assert_eq!(normalize_font_size(None, 24), None);
        assert_eq!(normalize_font_size(Some(&Value::Null), 24), None);
        assert_eq!(normalize_font_size(Some(&json!(48)), 24), Some(48));
        assert_eq!(normalize_font_size(Some(&json!("48")), 24), Some(48));
        assert_eq!(normalize_font_size(Some(&json!("nope")), 24), Some(24));
        assert_eq!(normalize_font_size(Some(&json!(1)), 24), Some(12));
        assert_eq!(normalize_font_size(Some(&json!(200)), 24), Some(72));
    }

    #[test]
    fn font_color_accepts_hex_and_falls_back_on_garbage() {
        assert_eq!(normalize_font_color(None, "#FFFFFF"), None);
        assert_eq!(normalize_font_color(Some(&Value::Null), "#FFFFFF"), None);
        assert_eq!(
            normalize_font_color(Some(&json!("#aabbcc")), "#FFFFFF"),
            Some("#AABBCC".to_string())
        );
        assert_eq!(
            normalize_font_color(Some(&json!("red")), "#FFFFFF"),
            Some("#FFFFFF".to_string())
        );
    }

    #[test]
    fn blank_font_family_is_none() {
        assert_eq!(normalize_font_family(None), None);
        assert_eq!(normalize_font_family(Some(&json!("  "))), None);
        assert_eq!(
            normalize_font_family(Some(&json!(" Inter "))),
            Some("Inter".to_string())
        );
    }
}
