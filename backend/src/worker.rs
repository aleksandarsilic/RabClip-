//! DB-polling render worker for the local, no-key build.
//!
//! It claims queued tasks, runs the local Rust engine, stores clips, and updates
//! task status/progress. This keeps the product working without Arq/Redis queues.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use tokio::process::Command;

use crate::api::upload::resolve_upload_path;
use crate::config::Config;
use crate::progress::ProgressTracker;

#[derive(Debug, Clone)]
struct ClaimedTask {
    id: String,
    source_url: String,
    source_type: String,
    source_metadata: Value,
    font_family: Option<String>,
    font_size: Option<i32>,
    font_color: Option<String>,
    caption_template: Option<String>,
}

pub fn spawn(pool: PgPool, config: Config) {
    tokio::spawn(async move {
        run_loop(pool, config).await;
    });
}

/// Run the worker loop on the current task (used by the standalone binary).
pub async fn run(pool: PgPool, config: Config) {
    run_loop(pool, config).await;
}

async fn run_loop(pool: PgPool, config: Config) {
    let poll = Duration::from_secs(config.worker_poll_seconds.max(1));
    loop {
        match claim_next_task(&pool).await {
            Ok(Some(task)) => {
                if let Err(error) = process_task(&pool, &config, task.clone()).await {
                    tracing::error!(task_id = %task.id, %error, "Task processing failed");
                    let _ = mark_error(&pool, &task.id, &error).await;
                    if let Ok(tracker) = ProgressTracker::from_config(&config, task.id.clone()) {
                        let _ = tracker.error(&error).await;
                    }
                }
            }
            Ok(None) => tokio::time::sleep(poll).await,
            Err(error) => {
                tracing::error!(%error, "Worker poll failed");
                tokio::time::sleep(poll).await;
            }
        }
    }
}

async fn claim_next_task(pool: &PgPool) -> Result<Option<ClaimedTask>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let row = sqlx::query(
        r#"SELECT t.id,
                  s.url AS source_url,
                  s.type AS source_type,
                  t.source_metadata,
                  t.font_family,
                  t.font_size,
                  t.font_color,
                  t.caption_template
           FROM tasks t
           JOIN sources s ON t.source_id = s.id
           WHERE t.status = 'queued'
           ORDER BY t.created_at ASC
           FOR UPDATE SKIP LOCKED
           LIMIT 1"#,
    )
    .fetch_optional(&mut *tx)
    .await?;

    let Some(row) = row else {
        tx.commit().await?;
        return Ok(None);
    };

    let id: String = row.get("id");
    sqlx::query(
        r#"UPDATE tasks
           SET status = 'processing',
               progress = 5,
               progress_message = $2,
               started_at = COALESCE(started_at, NOW()),
               updated_at = NOW()
           WHERE id = $1"#,
    )
    .bind(&id)
    .bind("Starting local processing...")
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    Ok(Some(ClaimedTask {
        id,
        source_url: row.get("source_url"),
        source_type: row.get("source_type"),
        source_metadata: row
            .try_get::<Value, _>("source_metadata")
            .unwrap_or_else(|_| json!({})),
        font_family: row.try_get("font_family").ok(),
        font_size: row.try_get("font_size").ok(),
        font_color: row.try_get("font_color").ok(),
        caption_template: row.try_get("caption_template").ok(),
    }))
}

/// Whether the task is still ours to render.
///
/// `/tasks/{id}/cancel` sets `cancelled`, so every status write and the clip
/// store check this first and leave a cancelled task alone.
async fn task_is_processing(pool: &PgPool, task_id: &str) -> bool {
    sqlx::query_scalar::<_, String>("SELECT status FROM tasks WHERE id = $1")
        .bind(task_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .as_deref()
        == Some("processing")
}

async fn mark_error(pool: &PgPool, task_id: &str, message: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE tasks
           SET status = 'error',
               progress = 0,
               progress_message = $2,
               completed_at = NOW(),
               updated_at = NOW()
           WHERE id = $1 AND status = 'processing'"#,
    )
    .bind(task_id)
    .bind(message)
    .execute(pool)
    .await?;
    Ok(())
}

async fn update_progress(
    pool: &PgPool,
    tracker: Option<&ProgressTracker>,
    task_id: &str,
    progress: i64,
    message: &str,
) {
    let updated = sqlx::query(
        r#"UPDATE tasks
           SET status = 'processing',
               progress = $2,
               progress_message = $3,
               updated_at = NOW()
           WHERE id = $1 AND status = 'processing'"#,
    )
    .bind(task_id)
    .bind(progress)
    .bind(message)
    .execute(pool)
    .await;

    if matches!(updated, Ok(result) if result.rows_affected() > 0) {
        if let Some(tracker) = tracker {
            let _ = tracker.update(progress, message, "processing").await;
        }
    }
}

fn metadata_object(task: &ClaimedTask) -> serde_json::Map<String, Value> {
    task.source_metadata
        .as_object()
        .cloned()
        .unwrap_or_default()
}

fn seconds_to_mmss(seconds: f64) -> String {
    let total = seconds.max(0.0).round() as i64;
    let minutes = total / 60;
    let secs = total % 60;
    format!("{minutes:02}:{secs:02}")
}

async fn resolve_input(config: &Config, task: &ClaimedTask) -> Result<PathBuf, String> {
    if task.source_url.starts_with("upload://") {
        let path = resolve_upload_path(&config.temp_dir, &task.source_url)
            .ok_or_else(|| "Invalid upload reference".to_string())?;
        if !path.is_file() {
            return Err("Uploaded video file was not found on disk".to_string());
        }
        return Ok(path);
    }

    if task.source_type == "youtube"
        || task.source_type == "twitch"
        || task.source_type == "kick"
        || task.source_type == "video_url"
    {
        return download_remote(config, task).await;
    }

    Err(format!("Unsupported source type '{}'", task.source_type))
}

async fn download_remote(config: &Config, task: &ClaimedTask) -> Result<PathBuf, String> {
    let dir = Path::new(&config.temp_dir).join("downloads");
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|error| format!("could not create download directory: {error}"))?;
    let output = dir.join(format!("{}.%(ext)s", task.id));
    let output_template = output.to_string_lossy().to_string();

    let mut command = Command::new(&config.yt_dlp);
    command
        .arg("-f")
        .arg("mp4/best")
        .arg("-o")
        .arg(&output_template)
        .arg(&task.source_url)
        .stdout(Stdio::null())
        .stderr(Stdio::piped());

    let result = command.output().await.map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            "yt-dlp is not installed, so remote URLs cannot be downloaded in this local build. Upload a local video file instead.".to_string()
        } else {
            format!("could not start yt-dlp: {error}")
        }
    })?;

    if !result.status.success() {
        let stderr = String::from_utf8_lossy(&result.stderr);
        let tail = stderr
            .lines()
            .filter(|line| !line.trim().is_empty())
            .rev()
            .take(3)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
            .join(" | ");
        return Err(if tail.is_empty() {
            "yt-dlp could not download this video".to_string()
        } else {
            format!("yt-dlp could not download this video: {tail}")
        });
    }

    find_downloaded_file(&dir, &task.id)
        .await
        .ok_or_else(|| "yt-dlp finished but the downloaded video file was not found".to_string())
}

async fn find_downloaded_file(dir: &Path, task_id: &str) -> Option<PathBuf> {
    let mut entries = tokio::fs::read_dir(dir).await.ok()?;
    let prefix = format!("{task_id}.");
    while let Ok(Some(entry)) = entries.next_entry().await {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if name.starts_with(&prefix) && path.is_file() {
            return Some(path);
        }
    }
    None
}

fn build_engine_options(
    config: &Config,
    task: &ClaimedTask,
    input: PathBuf,
    output: PathBuf,
) -> Result<rabclip_core::cli::Options, String> {
    let metadata = metadata_object(task);
    let clip_length = crate::clip_duration::normalize_clip_length(
        metadata.get("clip_length").unwrap_or(&Value::Null),
    );
    let duration = crate::clip_duration::clip_duration(&clip_length).unwrap_or(
        crate::clip_duration::ClipDuration {
            minimum: 15,
            maximum: 60,
            ideal_minimum: 25,
            ideal_maximum: 50,
        },
    );

    let add_subtitles = metadata.get("add_subtitles").and_then(Value::as_bool) != Some(false);
    let range = crate::source_range::SourceRange::from_metadata(Some(&metadata));

    let mut options = rabclip_core::cli::Options {
        input,
        output,
        clips: config.max_clips.max(1),
        min_seconds: duration.minimum as f64,
        max_seconds: duration.maximum as f64,
        jobs: config.render_jobs.max(1),
        whisper_model: config.whisper_model.clone(),
        whisper_bin: config.whisper_bin.as_ref().map(PathBuf::from),
        whisper_engine: rabclip_core::cli::WhisperEngine::parse(&config.whisper_engine)
            .unwrap_or(rabclip_core::cli::WhisperEngine::Auto),
        no_captions: !add_subtitles,
        ..rabclip_core::cli::Options::default()
    };

    if let Some(range) = range {
        options.range_start = Some(range.start as f64);
        options.range_end = Some(range.end);
    }

    // Caption/font styling is not rendered by the local engine yet; keep metadata.
    let _ = (
        &task.font_family,
        &task.font_size,
        &task.font_color,
        &task.caption_template,
    );
    Ok(options)
}

/// Remove clip rows and rendered files left by an earlier run.
///
/// The engine always renders a task from scratch, so a retried task must start
/// with no clips, or the resume would duplicate them.
async fn clear_previous_clips(
    pool: &PgPool,
    task_id: &str,
    output_dir: &Path,
) -> Result<(), String> {
    let paths = crate::repositories::clips::file_paths_for_task(pool, task_id)
        .await
        .map_err(|error| format!("could not list previous clip files: {error}"))?;

    sqlx::query("DELETE FROM generated_clips WHERE task_id = $1")
        .bind(task_id)
        .execute(pool)
        .await
        .map_err(|error| format!("could not clear previous clips: {error}"))?;

    for path in paths {
        if path.starts_with("s3://") {
            continue;
        }
        let path = Path::new(&path);
        if path.starts_with(output_dir) {
            continue;
        }
        let _ = tokio::fs::remove_file(path).await;
    }
    let _ = tokio::fs::remove_dir_all(output_dir).await;
    Ok(())
}

async fn process_task(pool: &PgPool, config: &Config, task: ClaimedTask) -> Result<(), String> {
    let tracker = ProgressTracker::from_config(config, task.id.clone()).ok();
    update_progress(
        pool,
        tracker.as_ref(),
        &task.id,
        10,
        "Preparing source video...",
    )
    .await;

    let input = resolve_input(config, &task).await?;
    let output = config.clips_dir_path().join(&task.id);
    clear_previous_clips(pool, &task.id, &output).await?;
    tokio::fs::create_dir_all(&output)
        .await
        .map_err(|error| format!("could not create clip output directory: {error}"))?;

    if !task_is_processing(pool, &task.id).await {
        let _ = tokio::fs::remove_dir_all(&output).await;
        return Ok(());
    }

    let options = build_engine_options(config, &task, input, output.clone())?;
    update_progress(
        pool,
        tracker.as_ref(),
        &task.id,
        35,
        "Finding highlights locally...",
    )
    .await;

    let generation =
        tokio::task::spawn_blocking(move || rabclip_core::pipeline::generate(&options))
            .await
            .map_err(|error| format!("local engine task failed: {error}"))??;

    // A cancel during the render must not save the clips that just finished.
    if !task_is_processing(pool, &task.id).await {
        let _ = tokio::fs::remove_dir_all(&output).await;
        return Ok(());
    }

    update_progress(pool, tracker.as_ref(), &task.id, 85, "Saving clips...").await;
    store_clips(pool, &task, &output, &generation).await?;

    let completed = sqlx::query(
        r#"UPDATE tasks
           SET status = 'completed',
               progress = 100,
               progress_message = $2,
               completed_at = NOW(),
               updated_at = NOW()
           WHERE id = $1 AND status = 'processing'"#,
    )
    .bind(&task.id)
    .bind(format!(
        "Completed - {} clips generated",
        generation
            .clips
            .iter()
            .filter(|clip| clip.error.is_none())
            .count()
    ))
    .execute(pool)
    .await
    .map_err(|error| format!("could not update completed task: {error}"))?;

    if completed.rows_affected() == 0 {
        // Cancelled while storing; leave no half-finished result behind.
        clear_previous_clips(pool, &task.id, &output).await?;
        return Ok(());
    }

    if let Some(tracker) = tracker {
        let _ = tracker.complete("Processing complete").await;
    }

    Ok(())
}

async fn store_clips(
    pool: &PgPool,
    task: &ClaimedTask,
    output_dir: &Path,
    generation: &rabclip_core::pipeline::Generation,
) -> Result<(), String> {
    let mut clip_ids: Vec<String> = Vec::new();
    let mut order = 0i32;

    for clip in &generation.clips {
        if clip.error.is_some() {
            continue;
        }
        let Some(file) = clip.file.as_ref() else {
            continue;
        };
        order += 1;
        let file_path = output_dir.join(file);
        let id: String = sqlx::query_scalar(
            r#"INSERT INTO generated_clips (
                   task_id, filename, file_path, start_time, end_time, duration,
                   text, relevance_score, reasoning, clip_order, created_at, updated_at
               )
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, NOW(), NOW())
               RETURNING id"#,
        )
        .bind(&task.id)
        .bind(file)
        .bind(file_path.to_string_lossy().to_string())
        .bind(seconds_to_mmss(clip.start))
        .bind(seconds_to_mmss(clip.end))
        .bind(clip.duration())
        .bind(&clip.text)
        .bind(clip.score)
        .bind(&clip.reason)
        .bind(order)
        .fetch_one(pool)
        .await
        .map_err(|error| format!("could not store generated clip: {error}"))?;
        clip_ids.push(id);
    }

    if clip_ids.is_empty() {
        return Err("No clips were rendered successfully".to_string());
    }

    sqlx::query(r#"UPDATE tasks SET generated_clips_ids = $2, updated_at = NOW() WHERE id = $1"#)
        .bind(&task.id)
        .bind(&clip_ids)
        .execute(pool)
        .await
        .map_err(|error| format!("could not update task clips: {error}"))?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_seconds_as_mmss() {
        assert_eq!(seconds_to_mmss(0.0), "00:00");
        assert_eq!(seconds_to_mmss(61.2), "01:01");
        assert_eq!(seconds_to_mmss(3599.0), "59:59");
    }

    #[test]
    fn build_options_uses_clip_length_and_range() {
        let config = Config {
            max_clips: 3,
            render_jobs: 2,
            whisper_engine: "auto".to_string(),
            ..Config::default()
        };
        let task = ClaimedTask {
            id: "t1".to_string(),
            source_url: "upload://a.mp4".to_string(),
            source_type: "video_url".to_string(),
            source_metadata: json!({
                "clip_length": "short",
                "add_subtitles": false,
                "source_range": {"start_seconds": 30, "end_seconds": 90.0}
            }),
            font_family: None,
            font_size: None,
            font_color: None,
            caption_template: Some("default".to_string()),
        };

        let options = build_engine_options(
            &config,
            &task,
            PathBuf::from("in.mp4"),
            PathBuf::from("out"),
        )
        .unwrap();
        assert_eq!(options.clips, 3);
        assert_eq!(options.min_seconds, 15.0);
        assert_eq!(options.max_seconds, 30.0);
        assert_eq!(options.jobs, 2);
        assert!(options.no_captions);
        assert_eq!(options.range_start, Some(30.0));
        assert_eq!(options.range_end, Some(90.0));
    }
}
