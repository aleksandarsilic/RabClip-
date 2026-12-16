//! Clip queries.
//!
//! Mirrors `repositories/clip_repository.py::get_clips_by_task`: clip rows in
//! `clip_order`, with the score breakdown, workflow metadata and the FX summary
//! only when the clip was rendered with dynamic edits.

use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{json, Map, Value};
use sqlx::{FromRow, PgPool};

#[derive(Debug, FromRow)]
struct ClipRow {
    id: String,
    task_id: String,
    filename: String,
    file_path: String,
    start_time: String,
    end_time: String,
    duration: f64,
    text: Option<String>,
    relevance_score: f64,
    reasoning: Option<String>,
    clip_order: i32,
    virality_score: Option<i32>,
    hook_score: Option<i32>,
    engagement_score: Option<i32>,
    value_score: Option<i32>,
    shareability_score: Option<i32>,
    hook_type: Option<String>,
    hook_title: Option<String>,
    workflow_role: Option<String>,
    part_number: Option<i32>,
    workflow_meta: Option<Value>,
    fx_meta: Option<Value>,
    created_at: Option<DateTime<Utc>>,
}

const CLIP_SELECT: &str = r#"
    SELECT id, task_id, filename, file_path, start_time, end_time, duration,
           text, relevance_score, reasoning, clip_order,
           virality_score, hook_score, engagement_score, value_score, shareability_score,
           hook_type, hook_title,
           workflow_role, part_number, workflow_meta, fx_meta,
           created_at
    FROM generated_clips
    WHERE task_id = $1
    ORDER BY clip_order ASC
"#;

fn opt_string(value: Option<String>) -> Value {
    value.map_or(Value::Null, Value::String)
}

fn clip_json(row: ClipRow) -> Value {
    let mut object = Map::new();
    object.insert("id".into(), Value::String(row.id.clone()));
    object.insert("filename".into(), Value::String(row.filename));
    object.insert("file_path".into(), Value::String(row.file_path));
    object.insert("start_time".into(), Value::String(row.start_time));
    object.insert("end_time".into(), Value::String(row.end_time));
    object.insert("duration".into(), json!(row.duration));
    object.insert("text".into(), opt_string(row.text));
    object.insert("relevance_score".into(), json!(row.relevance_score));
    object.insert("reasoning".into(), opt_string(row.reasoning));
    object.insert("clip_order".into(), json!(row.clip_order));
    object.insert(
        "created_at".into(),
        row.created_at.map_or(Value::Null, |created| {
            Value::String(created.to_rfc3339_opts(SecondsFormat::Micros, false))
        }),
    );
    object.insert(
        "video_url".into(),
        Value::String(format!("/tasks/{}/clips/{}/file", row.task_id, row.id)),
    );
    object.insert(
        "virality_score".into(),
        json!(row.virality_score.unwrap_or(0)),
    );
    object.insert("hook_score".into(), json!(row.hook_score.unwrap_or(0)));
    object.insert(
        "engagement_score".into(),
        json!(row.engagement_score.unwrap_or(0)),
    );
    object.insert("value_score".into(), json!(row.value_score.unwrap_or(0)));
    object.insert(
        "shareability_score".into(),
        json!(row.shareability_score.unwrap_or(0)),
    );
    object.insert("hook_type".into(), opt_string(row.hook_type));
    object.insert("hook_title".into(), opt_string(row.hook_title));
    object.insert("workflow_role".into(), opt_string(row.workflow_role));
    object.insert(
        "part_number".into(),
        row.part_number.map_or(Value::Null, |part| json!(part)),
    );
    object.insert(
        "workflow_meta".into(),
        match row.workflow_meta {
            Some(Value::Object(map)) => Value::Object(map),
            _ => json!({}),
        },
    );
    // Legacy clips keep their payload unchanged; only FX renders carry fx_meta.
    if let Some(Value::Object(fx)) = row.fx_meta {
        if !fx.is_empty() {
            object.insert("fx_meta".into(), Value::Object(fx));
        }
    }
    Value::Object(object)
}

/// All clips for a task, in render order.
pub async fn get_clips_by_task(pool: &PgPool, task_id: &str) -> Result<Vec<Value>, sqlx::Error> {
    let rows: Vec<ClipRow> = sqlx::query_as(CLIP_SELECT)
        .bind(task_id)
        .fetch_all(pool)
        .await?;
    Ok(rows.into_iter().map(clip_json).collect())
}

/// The clip shape the API exposes: no storage path, caption settings attached.
///
/// Caption style is read from the rendered file by media storage, which is
/// ported later; absent is the documented null.
pub fn public_clip(clip: Value) -> Value {
    match clip {
        Value::Object(mut clip) => {
            clip.remove("file_path");
            clip.insert("caption_settings".into(), Value::Null);
            Value::Object(clip)
        }
        other => other,
    }
}

/// A clip's stored file and the task it belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipFile {
    pub task_id: String,
    pub filename: String,
    pub file_path: String,
}

/// The stored path for one clip, or `None` when the clip does not exist.
pub async fn get_clip_file(pool: &PgPool, clip_id: &str) -> Result<Option<ClipFile>, sqlx::Error> {
    let row: Option<(String, String, String)> =
        sqlx::query_as("SELECT task_id, filename, file_path FROM generated_clips WHERE id = $1")
            .bind(clip_id)
            .fetch_optional(pool)
            .await?;
    Ok(row.map(|(task_id, filename, file_path)| ClipFile {
        task_id,
        filename,
        file_path,
    }))
}

/// Every clip file path for a task, so a delete can unlink local renders.
pub async fn file_paths_for_task(pool: &PgPool, task_id: &str) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT file_path FROM generated_clips WHERE task_id = $1")
        .bind(task_id)
        .fetch_all(pool)
        .await
}

/// Delete one clip row. Its file is unlinked by the caller.
pub async fn delete_clip(pool: &PgPool, clip_id: &str) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM generated_clips WHERE id = $1")
        .bind(clip_id)
        .execute(pool)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_clip_hides_the_storage_path_and_attaches_caption_settings() {
        let clip = public_clip(json!({
            "id": "clip-1",
            "filename": "clip.mp4",
            "file_path": "/secret/clip.mp4",
            "video_url": "/tasks/t/clips/clip-1/file"
        }));

        assert_eq!(clip["id"], "clip-1");
        assert_eq!(clip["filename"], "clip.mp4");
        assert_eq!(clip["caption_settings"], Value::Null);
        assert!(clip.get("file_path").is_none());
        assert_eq!(clip["video_url"], "/tasks/t/clips/clip-1/file");
    }
}
