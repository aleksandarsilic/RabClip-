//! Task actions ported from the Python task routes.
//!
//! This slice covers the non-editor actions the web app uses after a task is
//! made: source preflight, shared results, the download-all ZIP, cancel /
//! resume / unlock, project settings, and queued platform-preset exports.
//! Frame editing and the frame-editor exports are a separate subsystem and are
//! not part of the local, key-free build yet.

use std::fs::File;
use std::io::{BufWriter, Read, Seek, Write};
use std::path::Path as FsPath;
use std::process::Stdio;
use std::sync::LazyLock;
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, Request as HttpRequest, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tower::ServiceExt;
use tower_http::services::ServeFile;
use uuid::Uuid;

use super::tasks::{
    authorize_owner, authorize_reader, determine_source_type, normalize_font_color,
    normalize_font_family, normalize_font_size,
};
use super::{error_body, error_body_value, AppState};
use crate::billing;
use crate::clip_archive;
use crate::clip_cleanup;
use crate::clip_editor;
use crate::config::Config;
use crate::edit_style;
use crate::repositories::clips;
use crate::source_range::MIN_SOURCE_RANGE_SECONDS;

const SOURCE_CHECK_URL_MAX_CHARS: usize = 4096;
const CLIP_EXPORT_TTL_SECONDS: i64 = 7 * 24 * 60 * 60;
const EXPORT_STORAGE_DIR: &str = "clip-exports";

#[derive(Debug, Deserialize)]
pub struct SourceCheckBody {
    url: Option<String>,
}

/// `POST /tasks/source-check`: measure a link before a task is created.
pub async fn source_check(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<SourceCheckBody>,
) -> Response {
    let Some(pool) = state.db.as_ref() else {
        return error_body(
            StatusCode::SERVICE_UNAVAILABLE,
            "Database is not configured",
        );
    };

    let Some(raw_url) = body.url.as_deref().map(str::trim) else {
        return error_body(StatusCode::BAD_REQUEST, "A video link is required");
    };
    if raw_url.is_empty() || raw_url.chars().count() > SOURCE_CHECK_URL_MAX_CHARS {
        return error_body(StatusCode::BAD_REQUEST, "A video link is required");
    }
    let lower = raw_url.to_ascii_lowercase();
    if !lower.starts_with("http://") && !lower.starts_with("https://") {
        return error_body(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Only video links can be checked",
        );
    }

    let source_type = match determine_source_type(raw_url) {
        Ok(source_type) if matches!(source_type, "youtube" | "twitch" | "kick") => source_type,
        Ok(_) => {
            return error_body(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Only video links can be checked",
            )
        }
        Err(message) => return error_body(StatusCode::UNPROCESSABLE_ENTITY, message),
    };

    let auth =
        match crate::auth::resolve_auth_context(Some(pool), &headers, &state.config, false).await {
            Ok(auth) => auth,
            Err(error) => return error_body(error.status, &error.detail),
        };

    let limit = match billing::get_usage_summary(
        pool,
        &state.config,
        &auth.user_id,
        auth.team_id.as_deref(),
    )
    .await
    {
        Ok(summary) => summary
            .get("max_youtube_duration_seconds")
            .and_then(Value::as_f64),
        Err(error) => {
            tracing::warn!(%error, "Could not read the plan limit for a source check");
            None
        }
    };

    let facts = match probe_source(&state.config, raw_url, source_type).await {
        Ok(facts) => facts,
        Err(response) => return response,
    };

    let duration = facts.duration_seconds;
    let fits = limit.is_none_or(|limit| limit <= 0.0 || duration <= limit);
    Json(json!({
        "source_type": facts.source_type,
        "title": facts.title,
        "duration_seconds": duration,
        "max_duration_seconds": limit,
        "fits": fits,
        "min_range_seconds": MIN_SOURCE_RANGE_SECONDS,
    }))
    .into_response()
}

struct SourceFacts {
    source_type: &'static str,
    title: Option<String>,
    duration_seconds: f64,
}

/// Ask `yt-dlp` about a link without downloading it.
async fn probe_source(
    config: &Config,
    url: &str,
    source_type: &'static str,
) -> Result<SourceFacts, Response> {
    let output = match tokio::time::timeout(
        Duration::from_secs(90),
        tokio::process::Command::new(&config.yt_dlp)
            .args([
                "--dump-single-json",
                "--skip-download",
                "--no-warnings",
                "--no-playlist",
                url,
            ])
            .stdin(Stdio::null())
            .output(),
    )
    .await
    {
        Err(_) => {
            return Err(error_body(
                StatusCode::GATEWAY_TIMEOUT,
                "Reading this link timed out. Try again.",
            ))
        }
        Ok(Err(error)) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(error_body(
                StatusCode::SERVICE_UNAVAILABLE,
                "Link checks need yt-dlp installed on the server. Upload the video instead.",
            ))
        }
        Ok(Err(error)) => {
            tracing::error!(%error, "Could not start yt-dlp");
            return Err(error_body(
                StatusCode::BAD_GATEWAY,
                "Could not read this link. Try again.",
            ));
        }
        Ok(Ok(output)) => output,
    };

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        tracing::warn!(%source_type, stderr = %stderr.trim(), "Source check failed");
        return Err(error_body_value(
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({
                "code": "SOURCE_UNAVAILABLE",
                "message": "This link could not be read. Check that it is public and try again.",
                "platform": source_type,
            }),
        ));
    }

    let payload: Value = serde_json::from_slice(&output.stdout).map_err(|error| {
        tracing::warn!(%error, "yt-dlp returned unexpected JSON");
        error_body(
            StatusCode::BAD_GATEWAY,
            "Could not read this link. Try again.",
        )
    })?;

    let live_status = payload.get("live_status").and_then(Value::as_str);
    let is_live = payload
        .get("is_live")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || matches!(live_status, Some("is_live" | "is_upcoming"));
    if is_live {
        return Err(error_body_value(
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({
                "code": "SOURCE_IS_LIVE",
                "message": "This link is a livestream. Link the finished video instead.",
                "platform": source_type,
                "live_status": live_status.unwrap_or("is_live"),
            }),
        ));
    }

    let duration = payload.get("duration").and_then(Value::as_f64);
    let Some(duration) = duration.filter(|value| *value > 0.0) else {
        return Err(error_body_value(
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({
                "code": "VIDEO_DURATION_UNAVAILABLE",
                "message": "This video's length could not be read. Try another link or upload the file.",
                "platform": source_type,
            }),
        ));
    };

    Ok(SourceFacts {
        source_type,
        title: payload
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .map(ToOwned::to_owned),
        duration_seconds: duration,
    })
}

/// `GET /tasks/shared/{share_token}`: the read-only view behind a share link.
pub async fn get_shared_task(
    State(state): State<AppState>,
    Path(share_token): Path<String>,
) -> Response {
    let Some(pool) = state.db.as_ref() else {
        return error_body(
            StatusCode::SERVICE_UNAVAILABLE,
            "Database is not configured",
        );
    };

    let Some(task_id) = find_shared_task(pool, &share_token).await else {
        return error_body(StatusCode::NOT_FOUND, "Shared result not found");
    };

    match crate::repositories::tasks::get_task_detail(pool, &task_id).await {
        Ok(Some(task)) if task.get("status").and_then(Value::as_str) == Some("completed") => {
            Json(public_shared_task(&task, &share_token)).into_response()
        }
        Ok(_) => error_body(StatusCode::NOT_FOUND, "Shared result not found"),
        Err(error) => storage_failure("Error retrieving shared result", error),
    }
}

/// `GET /tasks/shared/{share_token}/clips/{clip_id}/file`.
pub async fn get_shared_clip_file(
    State(state): State<AppState>,
    Path((share_token, clip_id)): Path<(String, String)>,
    Query(query): Query<DownloadQuery>,
    headers: HeaderMap,
) -> Response {
    let Some(pool) = state.db.as_ref() else {
        return error_body(
            StatusCode::SERVICE_UNAVAILABLE,
            "Database is not configured",
        );
    };

    let Some(task_id) = find_shared_task(pool, &share_token).await else {
        return error_body(StatusCode::NOT_FOUND, "Shared result not found");
    };

    let clip = match clips::get_clip_file(pool, &clip_id).await {
        Ok(Some(clip)) if clip.task_id == task_id => clip,
        Ok(_) => return error_body(StatusCode::NOT_FOUND, "Clip not found"),
        Err(error) => return storage_failure("Error retrieving clip", error),
    };

    if clip.file_path.starts_with("s3://") {
        return error_body(
            StatusCode::SERVICE_UNAVAILABLE,
            "Object storage is not available in this build",
        );
    }

    serve_local_file(
        &clip.file_path,
        &headers,
        &clip.filename,
        query.download == Some(true),
    )
    .await
}

async fn find_shared_task(pool: &PgPool, share_token: &str) -> Option<String> {
    sqlx::query_scalar::<_, String>(
        r#"SELECT id FROM tasks
           WHERE share_token = $1 AND share_enabled = TRUE AND status = 'completed'"#,
    )
    .bind(share_token)
    .fetch_optional(pool)
    .await
    .unwrap_or_else(|error| {
        tracing::error!(%error, "Could not resolve a share token");
        None
    })
}

const PUBLIC_TASK_FIELDS: [&str; 7] = [
    "source_title",
    "source_type",
    "status",
    "clips_count",
    "workflow",
    "created_at",
    "updated_at",
];

const PUBLIC_CLIP_FIELDS: [&str; 20] = [
    "id",
    "filename",
    "start_time",
    "end_time",
    "duration",
    "text",
    "relevance_score",
    "reasoning",
    "clip_order",
    "created_at",
    "virality_score",
    "hook_score",
    "engagement_score",
    "value_score",
    "shareability_score",
    "hook_type",
    "hook_title",
    "part_number",
    "workflow_role",
    "workflow_meta",
];

fn pick(value: &Value, keys: &[&str]) -> Map<String, Value> {
    let mut picked = Map::new();
    if let Value::Object(object) = value {
        for key in keys {
            if let Some(value) = object.get(*key) {
                picked.insert((*key).to_string(), value.clone());
            }
        }
    }
    picked
}

fn picked_list(value: Option<&Value>, keys: &[&str]) -> Value {
    let Some(Value::Array(items)) = value else {
        return Value::Array(Vec::new());
    };
    Value::Array(
        items
            .iter()
            .filter(|item| item.is_object())
            .map(|item| Value::Object(pick(item, keys)))
            .collect(),
    )
}

fn public_workflow_plan(value: Option<&Value>) -> Value {
    let Some(value @ Value::Object(plan)) = value else {
        return Value::Null;
    };
    let mut public = pick(value, &["version", "workflow", "title"]);
    for key in ["notes", "parts", "points", "beats"] {
        if plan.contains_key(key) {
            let keys: &[&str] = match key {
                "notes" => &["code", "params"],
                "parts" => &["part_number", "title"],
                "points" => &["label"],
                "beats" => &["role"],
                _ => &[],
            };
            public.insert(key.to_string(), picked_list(plan.get(key), keys));
        }
    }
    if let Some(topic) = plan.get("topic") {
        public.insert(
            "topic".into(),
            Value::Object(pick(topic, &["query", "canonical", "coverage", "found"])),
        );
    }
    Value::Object(public)
}

fn public_workflow_meta(value: &Value) -> Value {
    let Value::Object(meta) = value else {
        return json!({});
    };
    let mut public = pick(value, &["title", "ends_on", "part_count"]);
    if meta.contains_key("points") {
        public.insert(
            "points".into(),
            picked_list(
                meta.get("points"),
                &["label", "kind", "range_index", "output_start"],
            ),
        );
    }
    if meta.contains_key("beats") {
        public.insert(
            "beats".into(),
            picked_list(meta.get("beats"), &["role", "range_index", "output_start"]),
        );
    }
    Value::Object(public)
}

fn public_shared_task(task: &Value, share_token: &str) -> Value {
    let mut public = pick(task, &PUBLIC_TASK_FIELDS);
    public.insert(
        "workflow_plan".into(),
        public_workflow_plan(task.get("workflow_plan")),
    );

    let mut shared_clips = Vec::new();
    if let Some(Value::Array(task_clips)) = task.get("clips") {
        for clip in task_clips {
            let mut public_clip = pick(clip, &PUBLIC_CLIP_FIELDS);
            let meta = clip
                .get("workflow_meta")
                .map(public_workflow_meta)
                .unwrap_or_else(|| json!({}));
            public_clip.insert("workflow_meta".into(), meta);
            if let Some(id) = clip.get("id").and_then(Value::as_str) {
                public_clip.insert(
                    "video_url".into(),
                    Value::String(format!("/tasks/shared/{share_token}/clips/{id}/file")),
                );
            }
            shared_clips.push(Value::Object(public_clip));
        }
    }
    public.insert("clips".into(), Value::Array(shared_clips));
    Value::Object(public)
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct DownloadQuery {
    download: Option<bool>,
}

/// `GET /tasks/{task_id}/clips/zip/preflight`.
pub async fn zip_preflight(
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

    let entries = match archive_entries(pool, &task_id).await {
        Ok(entries) if !entries.is_empty() => entries,
        Ok(_) => {
            return error_body(
                StatusCode::NOT_FOUND,
                "This generation has no clip files to download.",
            )
        }
        Err(error) => return storage_failure("Could not list clip files", error),
    };

    let title = task.get("source_title").and_then(Value::as_str);
    Json(json!({
        "filename": clip_archive::archive_filename(title),
        "clip_count": entries.len(),
        "total_bytes": entries.iter().map(|entry| entry.1).sum::<i64>(),
    }))
    .into_response()
}

/// `GET /tasks/{task_id}/clips/zip`: every local clip as one ZIP.
pub async fn download_zip(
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

    let entries = match archive_entries(pool, &task_id).await {
        Ok(entries) if !entries.is_empty() => entries,
        Ok(_) => {
            return error_body(
                StatusCode::NOT_FOUND,
                "This generation has no clip files to download.",
            )
        }
        Err(error) => return storage_failure("Could not list clip files", error),
    };

    let title = task
        .get("source_title")
        .and_then(Value::as_str)
        .unwrap_or("rabclip")
        .to_string();
    let filename = clip_archive::archive_filename(Some(&title));
    let dir = FsPath::new(&state.config.temp_dir).join("archives");
    let zip_path = dir.join(format!("{}.zip", Uuid::new_v4()));

    let write_entries = entries.clone();
    let write_path = zip_path.clone();
    let written = tokio::task::spawn_blocking(move || {
        std::fs::create_dir_all(&dir)?;
        sweep_old_archives(&dir);
        write_zip(&write_entries, &write_path)
    })
    .await;

    match written {
        Ok(Ok(())) => {}
        Ok(Err(error)) => {
            tracing::error!(%error, "Could not build the clip archive");
            return error_body(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Could not build the ZIP archive. Try again.",
            );
        }
        Err(error) => {
            tracing::error!(%error, "Clip archive task failed");
            return error_body(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Could not build the ZIP archive. Try again.",
            );
        }
    }

    let mut request = HttpRequest::builder()
        .method(Method::GET)
        .uri("/")
        .body(Body::empty())
        .expect("a valid static request");
    *request.headers_mut() = headers;

    let mut response = match ServeFile::new(&zip_path).oneshot(request).await {
        Ok(response) => response.map(Body::new),
        Err(error) => {
            tracing::error!(%error, "Could not serve the clip archive");
            return error_body(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Could not read the ZIP archive.",
            );
        }
    };

    if let Ok(value) = HeaderValue::from_str(&clip_archive::content_disposition(&filename)) {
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

/// `(entry name, size, local path)`, in archive order.
type ArchiveEntry = (String, i64, String);

async fn archive_entries(pool: &PgPool, task_id: &str) -> Result<Vec<ArchiveEntry>, sqlx::Error> {
    let clips = clips::get_clips_by_task(pool, task_id).await?;
    let workflow =
        sqlx::query_scalar::<_, Option<String>>("SELECT workflow FROM tasks WHERE id = $1")
            .bind(task_id)
            .fetch_optional(pool)
            .await?
            .flatten();
    Ok(archive_entries_from(clips, workflow.as_deref()))
}

fn archive_entries_from(clips: Vec<Value>, workflow: Option<&str>) -> Vec<ArchiveEntry> {
    clip_archive::resolve_entries(&clips, workflow, |reference| {
        if reference.starts_with("s3://") {
            return None;
        }
        std::fs::metadata(reference)
            .ok()
            .map(|meta| meta.len() as i64)
    })
    .into_iter()
    .map(|entry| (entry.name, entry.size, entry.reference))
    .collect()
}

static CRC_TABLE: LazyLock<[u32; 256]> = LazyLock::new(|| {
    let mut table = [0u32; 256];
    let mut index = 0usize;
    while index < 256 {
        let mut value = index as u32;
        let mut bit = 0;
        while bit < 8 {
            value = if value & 1 == 1 {
                0xEDB8_8320 ^ (value >> 1)
            } else {
                value >> 1
            };
            bit += 1;
        }
        table[index] = value;
        index += 1;
    }
    table
});

fn crc32_update(mut crc: u32, data: &[u8]) -> u32 {
    for byte in data {
        crc = CRC_TABLE[((crc ^ u32::from(*byte)) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc
}

/// The CRC-32 ZIP stores: initial and final values complemented.
#[cfg(test)]
fn crc32(data: &[u8]) -> u32 {
    crc32_update(0xFFFF_FFFF, data) ^ 0xFFFF_FFFF
}

/// Write a stored (uncompressed) ZIP. MP4 data does not compress, and this
/// keeps the archive readable without another dependency.
fn write_zip(entries: &[ArchiveEntry], destination: &FsPath) -> std::io::Result<()> {
    let file = File::create(destination)?;
    let mut out = BufWriter::new(file);
    let mut central: Vec<u8> = Vec::new();
    let mut count = 0u64;

    for (name, _, path) in entries {
        let name_bytes = name.as_bytes();
        let offset = out.stream_position()?;
        let mut source = File::open(path)?;
        let mut crc = 0xFFFF_FFFFu32;
        let mut size = 0u64;

        write_u32(&mut out, 0x0403_4b50)?;
        write_u16(&mut out, 20)?;
        write_u16(&mut out, 0x0808)?;
        write_u16(&mut out, 0)?;
        write_u16(&mut out, 0)?;
        write_u16(&mut out, 0)?;
        write_u32(&mut out, 0)?;
        write_u32(&mut out, 0)?;
        write_u32(&mut out, 0)?;
        write_u16(&mut out, name_bytes.len() as u16)?;
        write_u16(&mut out, 0)?;
        out.write_all(name_bytes)?;

        let mut buffer = [0u8; 64 * 1024];
        loop {
            let read = source.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            crc = crc32_update(crc, &buffer[..read]);
            size += read as u64;
            out.write_all(&buffer[..read])?;
        }
        let crc = crc ^ 0xFFFF_FFFF;

        write_u32(&mut out, 0x0807_4b50)?;
        write_u32(&mut out, crc)?;
        write_u32(&mut out, size as u32)?;
        write_u32(&mut out, size as u32)?;

        write_u32(&mut central, 0x0201_4b50)?;
        write_u16(&mut central, 20)?;
        write_u16(&mut central, 20)?;
        write_u16(&mut central, 0x0808)?;
        write_u16(&mut central, 0)?;
        write_u16(&mut central, 0)?;
        write_u16(&mut central, 0)?;
        write_u32(&mut central, crc)?;
        write_u32(&mut central, size as u32)?;
        write_u32(&mut central, size as u32)?;
        write_u16(&mut central, name_bytes.len() as u16)?;
        write_u16(&mut central, 0)?;
        write_u16(&mut central, 0)?;
        write_u16(&mut central, 0)?;
        write_u16(&mut central, 0)?;
        write_u32(&mut central, 0)?;
        write_u32(&mut central, offset as u32)?;
        central.extend_from_slice(name_bytes);

        count += 1;
    }

    let central_offset = out.stream_position()?;
    out.write_all(&central)?;
    let central_size = out.stream_position()? - central_offset;

    write_u32(&mut out, 0x0605_4b50)?;
    write_u16(&mut out, 0)?;
    write_u16(&mut out, 0)?;
    write_u16(&mut out, count as u16)?;
    write_u16(&mut out, count as u16)?;
    write_u32(&mut out, central_size as u32)?;
    write_u32(&mut out, central_offset as u32)?;
    write_u16(&mut out, 0)?;
    out.flush()
}

fn write_u16(out: &mut impl Write, value: u16) -> std::io::Result<()> {
    out.write_all(&value.to_le_bytes())
}

fn write_u32(out: &mut impl Write, value: u32) -> std::io::Result<()> {
    out.write_all(&value.to_le_bytes())
}

fn sweep_old_archives(dir: &FsPath) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let cutoff = std::time::SystemTime::now()
        .checked_sub(Duration::from_secs(3600))
        .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|value| value.to_str()) != Some("zip") {
            continue;
        }
        let old = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .map(|modified| modified < cutoff)
            .unwrap_or(false);
        if old {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// `POST /tasks/{task_id}/cancel`.
pub async fn cancel_task(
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

    let (_auth, task) = match authorize_owner(pool, &state.config, &headers, &task_id, true).await {
        Ok(result) => result,
        Err(response) => return response,
    };

    let status = task.get("status").and_then(Value::as_str).unwrap_or("");
    if matches!(status, "completed" | "error" | "cancelled") {
        return Json(json!({
            "message": format!("Task already in terminal state: {status}")
        }))
        .into_response();
    }

    match sqlx::query(
        r#"UPDATE tasks
           SET status = 'cancelled',
               progress = 0,
               progress_message = 'Cancelled by user',
               updated_at = NOW()
           WHERE id = $1 AND status IN ('queued', 'processing')"#,
    )
    .bind(&task_id)
    .execute(pool)
    .await
    {
        Ok(_) => Json(json!({ "message": "Task cancellation requested" })).into_response(),
        Err(error) => storage_failure("Error cancelling task", error),
    }
}

/// `POST /tasks/{task_id}/resume`: queue a cancelled or failed task again.
pub async fn resume_task(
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

    let (_auth, task) = match authorize_owner(pool, &state.config, &headers, &task_id, true).await {
        Ok(result) => result,
        Err(response) => return response,
    };

    requeue_task(pool, &task_id, &task, "Generation retry queued", false).await
}

/// `POST /tasks/{task_id}/unlock`: render every clip of a free preview.
pub async fn unlock_task(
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

    let (_auth, task) = match authorize_owner(pool, &state.config, &headers, &task_id, true).await {
        Ok(result) => result,
        Err(response) => return response,
    };

    if task.get("preview").is_none_or(Value::is_null) {
        return error_body(
            StatusCode::BAD_REQUEST,
            "Only a free preview can be unlocked",
        );
    }

    requeue_task(pool, &task_id, &task, "Unlocking every clip", true).await
}

async fn requeue_task(
    pool: &PgPool,
    task_id: &str,
    task: &Value,
    message: &str,
    unlock: bool,
) -> Response {
    let status = task.get("status").and_then(Value::as_str).unwrap_or("");
    if status == "queued" {
        return Json(json!({ "message": "Task already queued" })).into_response();
    }
    if status == "processing" {
        return error_body(
            StatusCode::CONFLICT,
            "This task is still processing. Wait for it to finish.",
        );
    }
    if !matches!(status, "cancelled" | "error") {
        return error_body(
            StatusCode::BAD_REQUEST,
            "Only cancelled or failed tasks can be retried",
        );
    }

    let preview = if unlock {
        let mut state = task
            .get("preview")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        state.insert(
            "unlocked_at".into(),
            Value::String(chrono::Utc::now().to_rfc3339()),
        );
        Some(Value::Object(state))
    } else {
        None
    };

    let result = sqlx::query(
        r#"UPDATE tasks
           SET status = 'queued',
               progress = 0,
               progress_message = $2,
               error_code = NULL,
               preview = COALESCE($3, preview),
               completed_at = NULL,
               updated_at = NOW()
           WHERE id = $1"#,
    )
    .bind(task_id)
    .bind(message)
    .bind(preview)
    .execute(pool)
    .await;

    match result {
        Ok(_) => Json(json!({ "message": message, "job_id": Value::Null })).into_response(),
        Err(error) => storage_failure("Error retrying generation", error),
    }
}

/// `POST /tasks/{task_id}/settings`: store project styling settings.
///
/// The local engine always renders clips with the style it was queued with, so
/// this build stores the settings for the next generation instead of
/// re-rendering existing clips.
pub async fn apply_task_settings(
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

    let (_auth, task) = match authorize_owner(pool, &state.config, &headers, &task_id, false).await
    {
        Ok(result) => result,
        Err(response) => return response,
    };

    let Some(payload) = body.as_object() else {
        return error_body(StatusCode::BAD_REQUEST, "Request body must be an object");
    };

    let font_family = normalize_font_family(payload.get("font_family"));
    let font_size = normalize_font_size(payload.get("font_size"), 24);
    let font_color = normalize_font_color(payload.get("font_color"), "#FFFFFF");

    let stored_template = task
        .get("caption_template")
        .and_then(Value::as_str)
        .unwrap_or("default");
    let caption_template = payload
        .get("caption_template")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(stored_template)
        .to_string();

    let include_broll = match payload.get("include_broll") {
        Some(Value::Bool(value)) => *value,
        _ => task
            .get("include_broll")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    };

    let edit_style = match payload.get("edit_style") {
        None | Some(Value::Null) => None,
        Some(value) => match edit_style::parse_edit_style(Some(value)) {
            Ok(style) => Some(Value::Object(style.to_json())),
            Err(error) => {
                return error_body_value(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    json!({ "code": "INVALID_EDIT_STYLE", "message": error.0 }),
                )
            }
        },
    };

    let stored_metadata =
        sqlx::query_scalar::<_, Option<Value>>("SELECT source_metadata FROM tasks WHERE id = $1")
            .bind(&task_id)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten()
            .flatten()
            .and_then(|value| value.as_object().cloned())
            .unwrap_or_default();

    let cleanup = clip_cleanup::updated_cleanup_settings(payload, Some(&stored_metadata));
    let cleanup_json = json!({
        "cut_long_pauses": cleanup.cut_long_pauses,
        "pause_threshold_ms": cleanup.pause_threshold_ms,
        "remove_filler_words": cleanup.remove_filler_words,
        "filtered_words": cleanup.filtered_words,
    });

    let update = sqlx::query(
        r#"UPDATE tasks
           SET font_family = COALESCE($2, font_family),
               font_size = COALESCE($3, font_size),
               font_color = COALESCE($4, font_color),
               caption_template = $5,
               include_broll = $6,
               edit_style = COALESCE($7, edit_style),
               source_metadata = COALESCE(source_metadata, '{}'::jsonb) || $8::jsonb,
               updated_at = NOW()
           WHERE id = $1"#,
    )
    .bind(&task_id)
    .bind(font_family)
    .bind(font_size)
    .bind(font_color)
    .bind(&caption_template)
    .bind(include_broll)
    .bind(edit_style)
    .bind(cleanup_json)
    .execute(pool)
    .await;

    if let Err(error) = update {
        return storage_failure("Error updating task settings", error);
    }

    match crate::repositories::tasks::get_task_detail(pool, &task_id).await {
        Ok(Some(task)) => Json(json!({
            "task": task,
            "message": "Task settings updated"
        }))
        .into_response(),
        Ok(None) => error_body(StatusCode::NOT_FOUND, "Task not found"),
        Err(error) => storage_failure("Error retrieving task", error),
    }
}

// ---------------------------------------------------------------------------
// Queued platform-preset exports
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct ExportRow {
    id: String,
    status: String,
    progress: i32,
    preset: String,
    error_message: Option<String>,
    file_path: Option<String>,
    download_filename: String,
}

impl ExportRow {
    fn serialize(&self, task_id: &str, clip_id: &str) -> Value {
        let download_url = (self.status == "succeeded")
            .then(|| format!("/tasks/{task_id}/clips/{clip_id}/exports/{}/file", self.id));
        json!({
            "id": self.id,
            "status": self.status,
            "progress": self.progress,
            "preset": self.preset,
            "error": if self.status == "failed" { self.error_message.clone() } else { None },
            "download_url": download_url,
        })
    }
}

async fn load_export(
    pool: &PgPool,
    export_id: &str,
    task_id: &str,
    clip_id: &str,
) -> Result<Option<ExportRow>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT id, status, progress, preset, error_message, file_path, download_filename
           FROM clip_exports
           WHERE id = $1 AND task_id = $2 AND clip_id = $3"#,
    )
    .bind(export_id)
    .bind(task_id)
    .bind(clip_id)
    .fetch_optional(pool)
    .await?;

    Ok(row.map(|row| {
        use sqlx::Row as _;
        ExportRow {
            id: row.get("id"),
            status: row.get("status"),
            progress: row.try_get("progress").unwrap_or(0),
            preset: row.get("preset"),
            error_message: row.try_get("error_message").ok(),
            file_path: row.try_get("file_path").ok(),
            download_filename: row.get("download_filename"),
        }
    }))
}

/// `POST /tasks/{task_id}/clips/{clip_id}/exports`.
pub async fn start_clip_export(
    State(state): State<AppState>,
    Path((task_id, clip_id)): Path<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<Value>,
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

    let preset_name = body
        .get("preset")
        .and_then(Value::as_str)
        .unwrap_or("tiktok")
        .trim()
        .to_ascii_lowercase();
    let Some(preset) = clip_editor::export_preset(&preset_name) else {
        let names = clip_editor::EXPORT_PRESETS
            .iter()
            .map(|(name, _)| *name)
            .collect::<Vec<_>>()
            .join(", ");
        return error_body(
            StatusCode::BAD_REQUEST,
            &format!("Invalid preset. Use one of: {names}"),
        );
    };

    let clip = match clips::get_clip_file(pool, &clip_id).await {
        Ok(Some(clip)) if clip.task_id == task_id && !clip.file_path.is_empty() => clip,
        Ok(_) => return error_body(StatusCode::NOT_FOUND, "Clip not found"),
        Err(error) => return storage_failure("Error retrieving clip", error),
    };

    if clip.file_path.starts_with("s3://") {
        return error_body(
            StatusCode::SERVICE_UNAVAILABLE,
            "Object storage is not available in this build",
        );
    }

    let options_hash = export_options_hash(&preset_name, &clip.file_path);

    match existing_export(pool, &clip_id, &options_hash).await {
        Ok(Some(row)) if row.status == "queued" || row.status == "running" => {
            return Json(row.serialize(&task_id, &clip_id)).into_response()
        }
        Ok(Some(row))
            if row.status == "succeeded"
                && row
                    .file_path
                    .as_deref()
                    .is_some_and(|path| std::path::Path::new(path).is_file()) =>
        {
            return Json(row.serialize(&task_id, &clip_id)).into_response()
        }
        Ok(_) => {}
        Err(error) => return storage_failure("Error checking existing exports", error),
    }

    let export_id = Uuid::new_v4().to_string();
    let download_filename = export_filename(&clip.filename, &preset_name);
    let user_id = task
        .get("user_id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();

    let inserted = sqlx::query(
        r#"INSERT INTO clip_exports (
               id, task_id, clip_id, user_id, preset, options_hash, source_file_path,
               status, progress, download_filename, created_at, updated_at, expires_at
           ) VALUES (
               $1, $2, $3, $4, $5, $6, $7, 'queued', 0, $8, NOW(), NOW(),
               NOW() + make_interval(secs => $9)
           )"#,
    )
    .bind(&export_id)
    .bind(&task_id)
    .bind(&clip_id)
    .bind(&user_id)
    .bind(&preset_name)
    .bind(&options_hash)
    .bind(&clip.file_path)
    .bind(&download_filename)
    .bind(CLIP_EXPORT_TTL_SECONDS)
    .execute(pool)
    .await;

    match inserted {
        Ok(_) => {}
        Err(sqlx::Error::Database(error)) if error.is_unique_violation() => {
            // Another request queued the same options first; follow that row.
            return match existing_export(pool, &clip_id, &options_hash).await {
                Ok(Some(row)) => Json(row.serialize(&task_id, &clip_id)).into_response(),
                Ok(None) => error_body(
                    StatusCode::CONFLICT,
                    "This export is already being prepared",
                ),
                Err(error) => storage_failure("Error checking existing exports", error),
            };
        }
        Err(error) => return storage_failure("Error creating clip export", error),
    }

    let export = ExportRow {
        id: export_id.clone(),
        status: "queued".to_string(),
        progress: 0,
        preset: preset_name.clone(),
        error_message: None,
        file_path: None,
        download_filename,
    };

    let pool_clone = pool.clone();
    let config = (*state.config).clone();
    let input = clip.file_path.clone();
    let name = preset_name.clone();
    tokio::spawn(async move {
        run_export(pool_clone, config, export_id, input, name, *preset).await;
    });

    Json(export.serialize(&task_id, &clip_id)).into_response()
}

async fn existing_export(
    pool: &PgPool,
    clip_id: &str,
    options_hash: &str,
) -> Result<Option<ExportRow>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT id, status, progress, preset, error_message, file_path, download_filename
           FROM clip_exports
           WHERE clip_id = $1 AND options_hash = $2
             AND status IN ('queued', 'running', 'succeeded')
           ORDER BY created_at DESC
           LIMIT 1"#,
    )
    .bind(clip_id)
    .bind(options_hash)
    .fetch_optional(pool)
    .await?;

    Ok(row.map(|row| {
        use sqlx::Row as _;
        ExportRow {
            id: row.get("id"),
            status: row.get("status"),
            progress: row.try_get("progress").unwrap_or(0),
            preset: row.get("preset"),
            error_message: row.try_get("error_message").ok(),
            file_path: row.try_get("file_path").ok(),
            download_filename: row.get("download_filename"),
        }
    }))
}

async fn run_export(
    pool: PgPool,
    config: Config,
    export_id: String,
    input_path: String,
    preset_name: String,
    preset: clip_editor::ExportPreset,
) {
    let dir = FsPath::new(&config.temp_dir)
        .join(EXPORT_STORAGE_DIR)
        .join(&export_id);
    if let Err(error) = tokio::fs::create_dir_all(&dir).await {
        mark_export_failed(&pool, &export_id, &format!("Export failed: {error}")).await;
        return;
    }
    let destination = dir.join(format!("{preset_name}.mp4"));

    let _ = sqlx::query(
        "UPDATE clip_exports SET status = 'running', progress = 10, updated_at = NOW() WHERE id = $1",
    )
    .bind(&export_id)
    .execute(&pool)
    .await;

    let destination_string = destination.to_string_lossy().to_string();
    let command = clip_editor::export_command(&input_path, &destination_string, &preset, None);
    let result = tokio::task::spawn_blocking(move || {
        std::process::Command::new(&command[0])
            .args(&command[1..])
            .stdin(Stdio::null())
            .output()
    })
    .await;

    let succeeded = match result {
        Ok(Ok(output)) if output.status.success() && destination.is_file() => true,
        Ok(Ok(output)) => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            tracing::warn!(
                export_id = %export_id,
                stderr = %stderr.trim(),
                "Clip export failed"
            );
            false
        }
        Ok(Err(error)) => {
            tracing::warn!(%error, export_id = %export_id, "Could not start ffmpeg");
            false
        }
        Err(error) => {
            tracing::warn!(%error, export_id = %export_id, "Clip export task failed");
            false
        }
    };

    if succeeded {
        let _ = sqlx::query(
            r#"UPDATE clip_exports
               SET status = 'succeeded', progress = 100, file_path = $2, updated_at = NOW()
               WHERE id = $1"#,
        )
        .bind(&export_id)
        .bind(destination_string)
        .execute(&pool)
        .await;
    } else {
        mark_export_failed(&pool, &export_id, "Export failed. Try again.").await;
    }
}

async fn mark_export_failed(pool: &PgPool, export_id: &str, message: &str) {
    let _ = sqlx::query(
        r#"UPDATE clip_exports
           SET status = 'failed', error_message = $2, updated_at = NOW()
           WHERE id = $1"#,
    )
    .bind(export_id)
    .bind(message)
    .execute(pool)
    .await;
}

/// `GET /tasks/{task_id}/clips/{clip_id}/exports/{export_id}`.
pub async fn get_clip_export(
    State(state): State<AppState>,
    Path((task_id, clip_id, export_id)): Path<(String, String, String)>,
    headers: HeaderMap,
) -> Response {
    let Some(pool) = state.db.as_ref() else {
        return error_body(
            StatusCode::SERVICE_UNAVAILABLE,
            "Database is not configured",
        );
    };

    if let Err(response) = authorize_reader(pool, &state.config, &headers, &task_id).await {
        return response;
    }

    match load_export(pool, &export_id, &task_id, &clip_id).await {
        Ok(Some(row)) => Json(row.serialize(&task_id, &clip_id)).into_response(),
        Ok(None) => error_body(StatusCode::NOT_FOUND, "Export not found"),
        Err(error) => storage_failure("Error retrieving export", error),
    }
}

/// `GET /tasks/{task_id}/clips/{clip_id}/exports/{export_id}/file`.
pub async fn download_clip_export(
    State(state): State<AppState>,
    Path((task_id, clip_id, export_id)): Path<(String, String, String)>,
    headers: HeaderMap,
) -> Response {
    let Some(pool) = state.db.as_ref() else {
        return error_body(
            StatusCode::SERVICE_UNAVAILABLE,
            "Database is not configured",
        );
    };

    if let Err(response) = authorize_reader(pool, &state.config, &headers, &task_id).await {
        return response;
    }

    let row = match load_export(pool, &export_id, &task_id, &clip_id).await {
        Ok(Some(row)) => row,
        Ok(None) => return error_body(StatusCode::NOT_FOUND, "Export not found"),
        Err(error) => return storage_failure("Error retrieving export", error),
    };

    if row.status != "succeeded" {
        return error_body(StatusCode::CONFLICT, "Export is not ready");
    }
    let Some(path) = row.file_path else {
        return error_body(StatusCode::NOT_FOUND, "Export file is no longer available.");
    };
    if !std::path::Path::new(&path).is_file() {
        return error_body(StatusCode::NOT_FOUND, "Export file is no longer available.");
    }

    serve_local_file(&path, &headers, &row.download_filename, true).await
}

fn export_options_hash(preset: &str, source_file_path: &str) -> String {
    let payload = json!({
        "preset": preset,
        "source_file_path": source_file_path,
    });
    let canonical = serde_json::to_string(&payload).unwrap_or_default();
    let mut hasher = Sha256::new();
    hasher.update(canonical.as_bytes());
    hex::encode(hasher.finalize())
}

fn export_filename(clip_filename: &str, preset: &str) -> String {
    let suffix = format!("_{preset}.mp4");
    let name = FsPath::new(clip_filename)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("clip.mp4");
    let mut stem = name.to_string();
    if stem.to_ascii_lowercase().ends_with(".mp4") {
        stem.truncate(stem.len() - 4);
    }
    for character in ['"', '\r', '\n', '/', '\\'] {
        stem = stem.replace(character, "");
    }
    let stem = stem.trim();
    let stem = if stem.is_empty() { "clip" } else { stem };
    let limit = 255usize.saturating_sub(suffix.len());
    let stem: String = stem.chars().take(limit).collect();
    format!("{stem}{suffix}")
}

async fn serve_local_file(
    path: &str,
    headers: &HeaderMap,
    filename: &str,
    attachment: bool,
) -> Response {
    match tokio::fs::metadata(path).await {
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => return error_body(StatusCode::NOT_FOUND, "Clip file not found"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return error_body(StatusCode::NOT_FOUND, "Clip file not found")
        }
        Err(error) => {
            tracing::error!(%error, path, "Could not stat clip file");
            return error_body(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Could not read clip file",
            );
        }
    }

    let mut request = HttpRequest::builder()
        .method(Method::GET)
        .uri("/")
        .body(Body::empty())
        .expect("a valid static request");
    *request.headers_mut() = headers.clone();

    let mut response = match ServeFile::new(path).oneshot(request).await {
        Ok(response) => response.map(Body::new),
        Err(error) => {
            tracing::error!(%error, path, "Could not serve clip file");
            return error_body(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Could not read clip file",
            );
        }
    };

    let disposition = if attachment { "attachment" } else { "inline" };
    let filename = filename.replace(['"', '\r', '\n'], "");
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

fn storage_failure(context: &str, error: sqlx::Error) -> Response {
    tracing::error!(%error, "{context}");
    error_body(
        StatusCode::INTERNAL_SERVER_ERROR,
        &format!("{context}: {error}"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_options_hash_is_stable_and_path_sensitive() {
        let first = export_options_hash("tiktok", "clips/a.mp4");
        assert_eq!(first, export_options_hash("tiktok", "clips/a.mp4"));
        assert_ne!(first, export_options_hash("reels", "clips/a.mp4"));
        assert_ne!(first, export_options_hash("tiktok", "clips/b.mp4"));
        assert_eq!(first.len(), 64);
    }

    #[test]
    fn export_filename_removes_unsafe_characters() {
        assert_eq!(
            export_filename("my clip \"final\".mp4", "tiktok"),
            "my clip final_tiktok.mp4"
        );
        assert_eq!(export_filename(".mp4", "reels"), "clip_reels.mp4");
    }

    #[test]
    fn public_task_keeps_only_share_safe_fields() {
        let task = json!({
            "source_title": "Demo",
            "source_type": "youtube",
            "status": "completed",
            "clips_count": 1,
            "workflow": "highlights",
            "created_at": "2026-01-01T00:00:00Z",
            "updated_at": "2026-01-01T00:00:00Z",
            "user_id": "private",
            "share_token": "private",
            "workflow_plan": {
                "title": "Plan",
                "version": 1,
                "workflow": "highlights",
                "unit_ids": ["private"]
            },
            "clips": [{
                "id": "clip-1",
                "filename": "a.mp4",
                "file_path": "/private/a.mp4",
                "start_time": "00:10",
                "end_time": "00:40",
                "duration": 30.0,
                "workflow_meta": {"title": "Part", "unit_id": "private"}
            }]
        });
        let public = public_shared_task(&task, "token");

        assert_eq!(public["source_title"], "Demo");
        assert!(public.get("user_id").is_none());
        assert!(public.get("share_token").is_none());
        assert!(public["workflow_plan"].get("unit_ids").is_none());
        assert!(public["clips"][0].get("file_path").is_none());
        assert_eq!(
            public["clips"][0]["video_url"],
            "/tasks/shared/token/clips/clip-1/file"
        );
        assert_eq!(public["clips"][0]["workflow_meta"]["title"], "Part");
    }

    #[test]
    fn zip_writer_round_trips_stored_entries() {
        let dir = std::env::temp_dir().join(format!("rabclip-zip-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let first = dir.join("a.txt");
        let second = dir.join("b.txt");
        std::fs::write(&first, b"hello").unwrap();
        std::fs::write(&second, b"world!").unwrap();
        let archive = dir.join("out.zip");
        let entries = vec![
            ("a.txt".to_string(), 5, first.to_string_lossy().to_string()),
            ("b.txt".to_string(), 6, second.to_string_lossy().to_string()),
        ];
        write_zip(&entries, &archive).unwrap();

        let bytes = std::fs::read(&archive).unwrap();
        assert_eq!(&bytes[0..4], &0x0403_4b50u32.to_le_bytes());
        assert_eq!(
            &bytes[bytes.len() - 22..bytes.len() - 18],
            &0x0605_4b50u32.to_le_bytes()
        );
        assert!(bytes.windows(5).any(|window| window == b"hello"));
        assert!(bytes.windows(6).any(|window| window == b"world!"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn archive_entries_skip_missing_files() {
        let clips = vec![json!({"id": "1", "hook_title": "Gone", "file_path": "missing.mp4"})];
        assert!(archive_entries_from(clips, None).is_empty());
    }

    #[test]
    fn crc32_matches_the_standard_value() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }
}
