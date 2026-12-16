//! Task queries.
//!
//! Mirrors `repositories/task_repository.py`: one page of a personal or team
//! workspace's tasks, newest first, plus the workspace-wide count. Clip
//! hydration and source-settings merging stay in the service layer, which is
//! ported next.

use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{json, Map, Value};
use sqlx::{FromRow, PgPool, Row};

const LIST_SELECT: &str = r#"
    SELECT t.id,
           t.user_id,
           t.team_id,
           t.source_id,
           t.status,
           t.processing_mode,
           t.completion_notification_sent_at,
           t.workflow,
           t.workflow_plan,
           t.created_at,
           t.updated_at,
           s.title AS source_title,
           s.type AS source_type,
           s.url AS source_url,
           u.name AS created_by_name,
           (SELECT COUNT(*) FROM generated_clips WHERE task_id = t.id) AS clips_count,
           (SELECT MAX(virality_score) FROM generated_clips WHERE task_id = t.id) AS top_virality_score,
           (SELECT id FROM generated_clips WHERE task_id = t.id
            ORDER BY CASE WHEN t.workflow IN ('series', 'recap', 'trailer') THEN clip_order END ASC NULLS LAST,
                     virality_score DESC NULLS LAST, clip_order ASC
            LIMIT 1) AS cover_clip_id
    FROM tasks t
    LEFT JOIN sources s ON t.source_id = s.id
    LEFT JOIN users u ON t.user_id = u.id
"#;

#[derive(Debug, FromRow)]
struct TaskListRow {
    id: String,
    user_id: String,
    team_id: Option<String>,
    source_id: Option<String>,
    status: String,
    processing_mode: Option<String>,
    completion_notification_sent_at: Option<DateTime<Utc>>,
    workflow: Option<String>,
    workflow_plan: Option<Value>,
    created_at: Option<DateTime<Utc>>,
    updated_at: Option<DateTime<Utc>>,
    source_title: Option<String>,
    source_type: Option<String>,
    source_url: Option<String>,
    created_by_name: Option<String>,
    clips_count: Option<i64>,
    top_virality_score: Option<i32>,
    cover_clip_id: Option<String>,
}

fn timestamp(value: Option<DateTime<Utc>>) -> Value {
    match value {
        Some(value) => Value::String(value.to_rfc3339_opts(SecondsFormat::AutoSi, false)),
        None => Value::Null,
    }
}

fn task_json(row: TaskListRow) -> Value {
    let plan = row.workflow_plan.unwrap_or(Value::Null);
    let workflow_title = plan.get("title").cloned().unwrap_or(Value::Null);
    let part_count = plan
        .get("parts")
        .and_then(Value::as_array)
        .map(|parts| parts.len())
        .filter(|count| *count > 0);

    let mut object = Map::new();
    object.insert("id".into(), Value::String(row.id));
    object.insert("user_id".into(), Value::String(row.user_id));
    object.insert("team_id".into(), opt_string(row.team_id));
    object.insert("created_by_name".into(), opt_string(row.created_by_name));
    object.insert("source_id".into(), opt_string(row.source_id));
    object.insert("source_title".into(), opt_string(row.source_title));
    object.insert("source_type".into(), opt_string(row.source_type));
    object.insert("status".into(), Value::String(row.status));
    object.insert(
        "processing_mode".into(),
        Value::String(row.processing_mode.unwrap_or_else(|| "fast".to_string())),
    );
    object.insert(
        "completion_notification_sent_at".into(),
        timestamp(row.completion_notification_sent_at),
    );
    object.insert("clips_count".into(), json!(row.clips_count.unwrap_or(0)));
    object.insert("source_url".into(), opt_string(row.source_url));
    object.insert(
        "top_virality_score".into(),
        row.top_virality_score
            .map_or(Value::Null, |score| json!(score)),
    );
    object.insert("cover_clip_id".into(), opt_string(row.cover_clip_id));
    object.insert(
        "workflow".into(),
        Value::String(row.workflow.unwrap_or_else(|| "highlights".to_string())),
    );
    object.insert("workflow_title".into(), workflow_title);
    object.insert(
        "part_count".into(),
        part_count.map_or(Value::Null, |count| json!(count)),
    );
    object.insert("created_at".into(), timestamp(row.created_at));
    object.insert("updated_at".into(), timestamp(row.updated_at));
    Value::Object(object)
}

fn opt_string(value: Option<String>) -> Value {
    value.map_or(Value::Null, Value::String)
}

/// One page of a personal or team workspace's tasks, newest first.
pub async fn get_user_tasks(
    pool: &PgPool,
    user_id: &str,
    team_id: Option<&str>,
    limit: i64,
    offset: i64,
) -> Result<Vec<Value>, sqlx::Error> {
    let rows: Vec<TaskListRow> = match team_id {
        Some(team_id) => {
            sqlx::query_as(&format!(
                "{LIST_SELECT} WHERE t.team_id = $1 \
                 ORDER BY t.created_at DESC, t.id DESC LIMIT $2 OFFSET $3"
            ))
            .bind(team_id)
            .bind(limit)
            .bind(offset)
            .fetch_all(pool)
            .await?
        }
        None => {
            sqlx::query_as(&format!(
                "{LIST_SELECT} WHERE t.user_id = $1 AND t.team_id IS NULL \
                 ORDER BY t.created_at DESC, t.id DESC LIMIT $2 OFFSET $3"
            ))
            .bind(user_id)
            .bind(limit)
            .bind(offset)
            .fetch_all(pool)
            .await?
        }
    };

    Ok(rows.into_iter().map(task_json).collect())
}

/// Every task in a personal or team workspace.
pub async fn count_user_tasks(
    pool: &PgPool,
    user_id: &str,
    team_id: Option<&str>,
) -> Result<i64, sqlx::Error> {
    match team_id {
        Some(team_id) => {
            sqlx::query_scalar("SELECT COUNT(*) FROM tasks WHERE team_id = $1")
                .bind(team_id)
                .fetch_one(pool)
                .await
        }
        None => {
            sqlx::query_scalar("SELECT COUNT(*) FROM tasks WHERE user_id = $1 AND team_id IS NULL")
                .bind(user_id)
                .fetch_one(pool)
                .await
        }
    }
}

/// The list envelope the frontend expects.
pub async fn list_envelope(
    pool: &PgPool,
    user_id: &str,
    team_id: Option<&str>,
    limit: i64,
    offset: i64,
) -> Result<Value, sqlx::Error> {
    let tasks = get_user_tasks(pool, user_id, team_id, limit, offset).await?;
    let total = tasks.len() as i64;
    let total_count = count_user_tasks(pool, user_id, team_id).await.ok();
    let has_more = match total_count {
        Some(count) => offset + total < count,
        None => limit > 0 && limit == total,
    };

    Ok(json!({
        "tasks": tasks,
        "total": total,
        "team_id": team_id,
        "total_count": total_count,
        "limit": limit,
        "offset": offset,
        "has_more": has_more,
        "next_offset": if has_more && total > 0 { Some(offset + total) } else { None },
    }))
}

#[derive(Debug, FromRow)]
struct TaskDetailRow {
    /// `to_jsonb(t)`: every task column without naming them, so a column added
    /// by a newer migration does not break this query.
    task: Value,
    source_title: Option<String>,
    source_type: Option<String>,
    source_url: Option<String>,
}

fn raw_field(raw: &Map<String, Value>, key: &str) -> Value {
    raw.get(key).cloned().unwrap_or(Value::Null)
}

/// The public task fields from `task_repository.py::get_task_by_id`.
///
/// Only these fields are returned: columns such as `share_token` and the raw
/// `source_metadata` stay internal.
fn task_record(row: TaskDetailRow) -> (Map<String, Value>, Map<String, Value>) {
    let raw = row.task.as_object().cloned().unwrap_or_default();
    let source_metadata = raw
        .get("source_metadata")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();

    let mut task = Map::new();
    task.insert("id".into(), raw_field(&raw, "id"));
    task.insert("user_id".into(), raw_field(&raw, "user_id"));
    task.insert("team_id".into(), raw_field(&raw, "team_id"));
    task.insert("source_id".into(), raw_field(&raw, "source_id"));
    task.insert("source_title".into(), opt_string(row.source_title));
    task.insert("source_type".into(), opt_string(row.source_type));
    task.insert("status".into(), raw_field(&raw, "status"));
    task.insert("progress".into(), raw_field(&raw, "progress"));
    task.insert(
        "progress_message".into(),
        raw_field(&raw, "progress_message"),
    );
    task.insert(
        "generated_clips_ids".into(),
        raw_field(&raw, "generated_clips_ids"),
    );
    task.insert("font_family".into(), raw_field(&raw, "font_family"));
    task.insert("font_size".into(), raw_field(&raw, "font_size"));
    task.insert("font_color".into(), raw_field(&raw, "font_color"));
    task.insert(
        "caption_template".into(),
        default_string(raw_field(&raw, "caption_template"), "default"),
    );
    task.insert(
        "include_broll".into(),
        default_bool(raw_field(&raw, "include_broll"), false),
    );
    task.insert(
        "processing_mode".into(),
        default_string(raw_field(&raw, "processing_mode"), "fast"),
    );
    task.insert(
        "cache_hit".into(),
        default_bool(raw_field(&raw, "cache_hit"), false),
    );
    task.insert("error_code".into(), raw_field(&raw, "error_code"));
    task.insert(
        "stage_timings_json".into(),
        raw_field(&raw, "stage_timings_json"),
    );
    task.insert("started_at".into(), raw_field(&raw, "started_at"));
    task.insert("completed_at".into(), raw_field(&raw, "completed_at"));
    task.insert(
        "completion_notification_sent_at".into(),
        raw_field(&raw, "completion_notification_sent_at"),
    );
    task.insert("source_url".into(), opt_string(row.source_url));
    task.insert(
        "source_duration_seconds".into(),
        raw_field(&raw, "source_duration_seconds"),
    );
    task.insert("share_enabled".into(), raw_field(&raw, "share_enabled"));
    task.insert(
        "workflow".into(),
        default_string(raw_field(&raw, "workflow"), "highlights"),
    );
    task.insert(
        "workflow_options".into(),
        default_object(raw_field(&raw, "workflow_options")),
    );
    task.insert("workflow_plan".into(), raw_field(&raw, "workflow_plan"));
    task.insert("edit_style".into(), raw_field(&raw, "edit_style"));
    task.insert("preview".into(), raw_field(&raw, "preview"));
    task.insert("created_at".into(), raw_field(&raw, "created_at"));
    task.insert("updated_at".into(), raw_field(&raw, "updated_at"));

    (task, source_metadata)
}

fn default_string(value: Value, fallback: &str) -> Value {
    match value {
        Value::Null => Value::String(fallback.to_string()),
        other => other,
    }
}

fn default_bool(value: Value, fallback: bool) -> Value {
    match value {
        Value::Null => Value::Bool(fallback),
        other => other,
    }
}

fn default_object(value: Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(map),
        _ => json!({}),
    }
}

/// A task with the source columns, or `None` when it does not exist.
pub async fn get_task_by_id(pool: &PgPool, task_id: &str) -> Result<Option<Value>, sqlx::Error> {
    let row: Option<TaskDetailRow> = sqlx::query_as(
        r#"SELECT to_jsonb(t) AS task,
                  s.title AS source_title,
                  s.type AS source_type,
                  s.url AS source_url
           FROM tasks t
           LEFT JOIN sources s ON t.source_id = s.id
           WHERE t.id = $1"#,
    )
    .bind(task_id)
    .fetch_optional(pool)
    .await?;

    Ok(row.map(|row| Value::Object(task_record(row).0)))
}

const VALID_OUTPUT_FORMATS: [&str; 5] = [
    "vertical",
    "vertical_fit",
    "vertical_pan",
    "vertical_split",
    "original",
];

/// The create settings a task carries, normalized like the Python service.
fn public_task_settings(metadata: &Map<String, Value>) -> Map<String, Value> {
    let mut settings = Map::new();

    let output_format = metadata
        .get("output_format")
        .and_then(Value::as_str)
        .filter(|format| VALID_OUTPUT_FORMATS.contains(format))
        .unwrap_or("vertical");
    settings.insert("output_format".into(), Value::String(output_format.into()));

    let add_subtitles = match metadata.get("add_subtitles") {
        Some(Value::Bool(flag)) => *flag,
        _ => true,
    };
    settings.insert("add_subtitles".into(), Value::Bool(add_subtitles));

    let clip_length = crate::clip_duration::normalize_clip_length(
        metadata.get("clip_length").unwrap_or(&Value::Null),
    );
    settings.insert("clip_length".into(), Value::String(clip_length));

    let cleanup = crate::clip_cleanup::normalize_clip_cleanup_settings(
        metadata.get("cut_long_pauses").unwrap_or(&Value::Null),
        metadata.get("pause_threshold_ms").unwrap_or(&Value::Null),
        metadata.get("remove_filler_words").unwrap_or(&Value::Null),
        metadata.get("filtered_words").unwrap_or(&Value::Null),
    );
    settings.insert("cut_long_pauses".into(), json!(cleanup.cut_long_pauses));
    settings.insert(
        "pause_threshold_ms".into(),
        json!(cleanup.pause_threshold_ms),
    );
    settings.insert(
        "remove_filler_words".into(),
        json!(cleanup.remove_filler_words),
    );
    settings.insert("filtered_words".into(), json!(cleanup.filtered_words));

    // Only a task made from a picked part of its video carries this.
    if crate::source_range::SourceRange::from_metadata(Some(metadata)).is_some() {
        if let Some(range) = metadata.get(crate::source_range::METADATA_KEY) {
            settings.insert(crate::source_range::METADATA_KEY.into(), range.clone());
        }
    }

    // A part of a stream that was live when the task was made.
    if let Some(Value::Object(live)) = metadata.get("live") {
        let mut public = Map::new();
        for key in [
            "platform",
            "channel",
            "channel_url",
            "started_at",
            "captured_at",
            "final",
            "session_id",
            "part_number",
        ] {
            if let Some(value) = live.get(key) {
                public.insert(key.to_string(), value.clone());
            }
        }
        settings.insert("live".into(), Value::Object(public));
    }

    settings
}

/// A task with its clips and create settings, or `None` when it does not exist.
pub async fn get_task_detail(pool: &PgPool, task_id: &str) -> Result<Option<Value>, sqlx::Error> {
    let row: Option<TaskDetailRow> = sqlx::query_as(
        r#"SELECT to_jsonb(t) AS task,
                  s.title AS source_title,
                  s.type AS source_type,
                  s.url AS source_url
           FROM tasks t
           LEFT JOIN sources s ON t.source_id = s.id
           WHERE t.id = $1"#,
    )
    .bind(task_id)
    .fetch_optional(pool)
    .await?;

    let Some(row) = row else {
        return Ok(None);
    };
    let (mut task, metadata) = task_record(row);

    let clips = super::clips::get_clips_by_task(pool, task_id).await?;
    let public_clips: Vec<Value> = clips.into_iter().map(super::clips::public_clip).collect();
    task.insert("clips_count".into(), json!(public_clips.len()));
    task.insert("clips".into(), Value::Array(public_clips));

    let mut settings = public_task_settings(&metadata);
    // Range fields come from the nested source_range before it is removed.
    if let Value::Object(fields) = crate::source_range::public_range_fields(Some(&settings)) {
        for (key, value) in fields {
            task.insert(key, value);
        }
    }
    settings.remove(crate::source_range::METADATA_KEY);
    for (key, value) in settings {
        task.insert(key, value);
    }

    Ok(Some(Value::Object(task)))
}

/// Enable sharing and return the stable token.
///
/// The token is stable while sharing stays enabled (repeat calls keep the same
/// URL), but rotates when re-enabling after a revoke so previously leaked links
/// stay dead.
pub async fn enable_sharing(
    pool: &PgPool,
    task_id: &str,
    share_token: &str,
) -> Result<Option<String>, sqlx::Error> {
    let row: Option<(Option<String>,)> = sqlx::query_as(
        r#"UPDATE tasks
           SET share_token = CASE
                   WHEN share_enabled THEN COALESCE(share_token, $2)
                   ELSE $2
               END,
               share_enabled = TRUE,
               updated_at = NOW()
           WHERE id = $1
           RETURNING share_token"#,
    )
    .bind(task_id)
    .bind(share_token)
    .fetch_optional(pool)
    .await?;
    Ok(row.and_then(|(token,)| token))
}

/// Disable an existing share URL without changing private task access.
pub async fn disable_sharing(pool: &PgPool, task_id: &str) -> Result<bool, sqlx::Error> {
    let row: Option<(String,)> = sqlx::query_as(
        "UPDATE tasks SET share_enabled = FALSE, updated_at = NOW() WHERE id = $1 RETURNING id",
    )
    .bind(task_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.is_some())
}

/// Rename the source behind a task.
pub async fn update_source_title(
    pool: &PgPool,
    source_id: &str,
    title: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE sources SET title = $2 WHERE id = $1")
        .bind(source_id)
        .bind(title)
        .execute(pool)
        .await?;
    Ok(())
}

/// Delete a task row. `generated_clips.task_id` cascades, so its clips go too.
pub async fn delete_task(pool: &PgPool, task_id: &str) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM tasks WHERE id = $1")
        .bind(task_id)
        .execute(pool)
        .await?;
    Ok(())
}

/// The row returned when a duplicate in-flight task is found.
#[derive(Debug, Clone)]
pub struct ActiveSourceTask {
    pub id: String,
    pub status: String,
}

/// Find a queued/processing task for the same source in the same workspace.
pub async fn find_active_source_task(
    pool: &PgPool,
    user_id: &str,
    team_id: Option<&str>,
    source_key: &str,
    output_format: &str,
) -> Result<Option<ActiveSourceTask>, sqlx::Error> {
    let row = match team_id {
        Some(team_id) => {
            sqlx::query(
                r#"SELECT id, status
                   FROM tasks
                   WHERE team_id = $1
                     AND status = ANY($2)
                     AND source_metadata->>'source_key' = $3
                     AND COALESCE(source_metadata->>'output_format', 'vertical') = $4
                   ORDER BY created_at DESC
                   LIMIT 1"#,
            )
            .bind(team_id)
            .bind(crate::source_identity::ACTIVE_TASK_STATUSES)
            .bind(source_key)
            .bind(output_format)
            .fetch_optional(pool)
            .await?
        }
        None => {
            sqlx::query(
                r#"SELECT id, status
                   FROM tasks
                   WHERE user_id = $1
                     AND team_id IS NULL
                     AND status = ANY($2)
                     AND source_metadata->>'source_key' = $3
                     AND COALESCE(source_metadata->>'output_format', 'vertical') = $4
                   ORDER BY created_at DESC
                   LIMIT 1"#,
            )
            .bind(user_id)
            .bind(crate::source_identity::ACTIVE_TASK_STATUSES)
            .bind(source_key)
            .bind(output_format)
            .fetch_optional(pool)
            .await?
        }
    };

    Ok(row.map(|row| ActiveSourceTask {
        id: row.get("id"),
        status: row.get("status"),
    }))
}

#[derive(Debug, Clone)]
pub struct NewTask {
    pub user_id: String,
    pub team_id: Option<String>,
    pub source_url: String,
    pub source_type: String,
    pub source_title: String,
    pub status: String,
    pub font_family: Option<String>,
    pub font_size: Option<i32>,
    pub font_color: Option<String>,
    pub caption_template: String,
    pub processing_mode: String,
    pub source_duration_seconds: Option<i32>,
    pub workflow: String,
    pub workflow_options: Value,
    pub edit_style: Option<Value>,
    pub source_metadata: Value,
}

/// Insert a source row and a queued task. Returns the task id.
pub async fn create_task_with_source(pool: &PgPool, task: NewTask) -> Result<String, sqlx::Error> {
    let mut tx = pool.begin().await?;

    let source_id: String = sqlx::query_scalar(
        r#"INSERT INTO sources (type, title, url, created_at, updated_at)
           VALUES ($1, $2, $3, NOW(), NOW())
           RETURNING id"#,
    )
    .bind(&task.source_type)
    .bind(&task.source_title)
    .bind(&task.source_url)
    .fetch_one(&mut *tx)
    .await?;

    let task_id: String = sqlx::query_scalar(
        r#"INSERT INTO tasks (
               user_id, team_id, source_id, status, progress, progress_message,
               source_metadata, source_duration_seconds,
               font_family, font_size, font_color, caption_template,
               processing_mode, workflow, workflow_options, edit_style,
               created_at, updated_at
           )
           VALUES (
               $1, $2, $3, $4, 0, $5,
               $6, $7,
               $8, $9, $10, $11,
               $12, $13, $14, $15,
               NOW(), NOW()
           )
           RETURNING id"#,
    )
    .bind(&task.user_id)
    .bind(&task.team_id)
    .bind(&source_id)
    .bind(&task.status)
    .bind("Queued for processing")
    .bind(&task.source_metadata)
    .bind(task.source_duration_seconds)
    .bind(&task.font_family)
    .bind(task.font_size)
    .bind(&task.font_color)
    .bind(&task.caption_template)
    .bind(&task.processing_mode)
    .bind(&task.workflow)
    .bind(&task.workflow_options)
    .bind(&task.edit_style)
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(task_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn detail_row(task: Value) -> TaskDetailRow {
        TaskDetailRow {
            task,
            source_title: Some("Founder interview".into()),
            source_type: Some("youtube".into()),
            source_url: Some("https://example.com/watch?v=demo".into()),
        }
    }

    #[test]
    fn task_record_applies_python_defaults_and_hides_internal_columns() {
        let (task, metadata) = task_record(detail_row(json!({
            "id": "task-1",
            "user_id": "user-1",
            "status": "completed",
            "share_token": "secret",
            "caption_template": null,
            "include_broll": null,
            "processing_mode": null,
            "cache_hit": null,
            "workflow": null,
            "workflow_options": null,
            "source_metadata": {"output_format": "original"}
        })));

        assert_eq!(task["source_title"], "Founder interview");
        assert_eq!(task["source_url"], "https://example.com/watch?v=demo");
        assert_eq!(task["caption_template"], "default");
        assert_eq!(task["include_broll"], false);
        assert_eq!(task["processing_mode"], "fast");
        assert_eq!(task["cache_hit"], false);
        assert_eq!(task["workflow"], "highlights");
        assert_eq!(task["workflow_options"], json!({}));
        assert!(!task.contains_key("share_token"));
        assert!(!task.contains_key("source_metadata"));
        assert_eq!(metadata["output_format"], "original");
    }

    #[test]
    fn public_settings_normalize_bad_values() {
        let settings = public_task_settings(
            &json!({
                "output_format": "diagonal",
                "add_subtitles": "yes",
                "clip_length": "forever",
                "cut_long_pauses": true,
                "pause_threshold_ms": 99,
                "remove_filler_words": true,
                "filtered_words": "Um, basically, um"
            })
            .as_object()
            .unwrap()
            .clone(),
        );

        assert_eq!(settings["output_format"], "vertical");
        assert_eq!(settings["add_subtitles"], true);
        assert_eq!(settings["clip_length"], "auto");
        assert_eq!(settings["cut_long_pauses"], true);
        assert_eq!(settings["pause_threshold_ms"], 250);
        assert_eq!(settings["remove_filler_words"], true);
        assert_eq!(settings["filtered_words"], json!(["um", "basically"]));
        assert!(!settings.contains_key(crate::source_range::METADATA_KEY));
    }

    #[test]
    fn public_settings_keep_a_picked_part_and_its_public_live_fields() {
        let settings = public_task_settings(
            &json!({
                "source_range": {
                    "start_seconds": 30,
                    "end_seconds": 90.5,
                    "source_duration_seconds": 300
                },
                "live": {
                    "platform": "twitch",
                    "channel": "example",
                    "secret": "not public",
                    "part_number": 2
                }
            })
            .as_object()
            .unwrap()
            .clone(),
        );

        assert_eq!(
            settings[crate::source_range::METADATA_KEY]["start_seconds"],
            30
        );
        assert_eq!(settings["live"]["platform"], "twitch");
        assert_eq!(settings["live"]["part_number"], 2);
        assert!(settings["live"].get("secret").is_none());

        let range = crate::source_range::public_range_fields(Some(&settings));
        assert_eq!(range["source_start_seconds"], 30);
        assert_eq!(range["source_end_seconds"], 90.5);
    }

    #[test]
    fn public_settings_default_to_a_whole_video() {
        let settings = public_task_settings(&Map::new());
        assert_eq!(settings["output_format"], "vertical");
        assert_eq!(settings["add_subtitles"], true);
        assert_eq!(settings["cut_long_pauses"], false);
        assert!(!settings.contains_key(crate::source_range::METADATA_KEY));
        assert!(!settings.contains_key("live"));

        let range = crate::source_range::public_range_fields(Some(&settings));
        assert_eq!(range["source_start_seconds"], Value::Null);
        assert_eq!(range["source_end_seconds"], Value::Null);
    }
}
