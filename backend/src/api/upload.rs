//! Local video uploads.
//!
//! Mirrors `api/routes/media.py::upload_video` for the local, key-free build:
//! the multipart `video` field streams to `{TEMP_DIR}/uploads/<uuid><ext>` and
//! the response carries the `upload://` reference stored on the task. Object
//! storage is not part of this build, so `/upload/authorize` always answers
//! `{"storage":"local"}` and the browser falls back to this endpoint.

use std::path::{Path, PathBuf};

use axum::extract::{Multipart, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;
use tokio::io::AsyncWriteExt;
use uuid::Uuid;

use super::{error_body, AppState};
use crate::auth::resolve_authenticated_user_id;

/// Room the multipart framing may take around a file exactly on the cap.
pub const UPLOAD_FRAMING_BYTES: u64 = 1024 * 1024;

/// Extensions the engine can hand to ffmpeg.
const VIDEO_EXTENSIONS: [&str; 9] = [
    ".mp4", ".m4v", ".mov", ".mkv", ".webm", ".avi", ".flv", ".ts", ".mpg",
];

/// Pick a safe stored extension from the client filename or content type.
pub fn video_extension(filename: &str, content_type: Option<&str>) -> String {
    if let Some(extension) = Path::new(filename)
        .extension()
        .and_then(|value| value.to_str())
    {
        let candidate = format!(".{}", extension.trim().to_ascii_lowercase());
        if VIDEO_EXTENSIONS.contains(&candidate.as_str()) {
            return candidate;
        }
    }

    match content_type
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
    {
        "video/quicktime" => ".mov".to_string(),
        "video/webm" => ".webm".to_string(),
        "video/x-matroska" => ".mkv".to_string(),
        "video/x-msvideo" => ".avi".to_string(),
        "video/x-flv" => ".flv".to_string(),
        "video/mp2t" => ".ts".to_string(),
        _ => ".mp4".to_string(),
    }
}

/// Human-readable upload cap, matching the frontend wording.
pub fn human_bytes(bytes: u64) -> String {
    if bytes >= 1_000_000_000 {
        let gigabytes = bytes as f64 / 1_000_000_000.0;
        let rounded = (gigabytes * 10.0).round() / 10.0;
        if (rounded - rounded.trunc()).abs() < f64::EPSILON {
            format!("{} GB", rounded as u64)
        } else {
            format!("{rounded} GB")
        }
    } else {
        format!("{} MB", (bytes / 1_000_000).max(1))
    }
}

fn uploads_dir(temp_dir: &str) -> PathBuf {
    Path::new(temp_dir).join("uploads")
}

fn content_length(headers: &HeaderMap) -> Option<u64> {
    headers
        .get(axum::http::header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
}

async fn discard(path: &Path) {
    if let Err(error) = tokio::fs::remove_file(path).await {
        if error.kind() != std::io::ErrorKind::NotFound {
            tracing::warn!(%error, path = %path.display(), "Could not remove rejected upload");
        }
    }
}

/// `POST /upload`: stream one video into local storage.
pub async fn upload_video(
    State(state): State<AppState>,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> Response {
    let Some(pool) = state.db.as_ref() else {
        return error_body(
            StatusCode::SERVICE_UNAVAILABLE,
            "Database is not configured",
        );
    };

    if let Err(error) = resolve_authenticated_user_id(Some(pool), &headers, &state.config).await {
        return error_body(error.status, &error.detail);
    }

    let max_bytes = state.config.max_video_upload_bytes.max(1) as u64;
    if let Some(length) = content_length(&headers) {
        if length > max_bytes + UPLOAD_FRAMING_BYTES {
            return error_body(
                StatusCode::PAYLOAD_TOO_LARGE,
                &format!(
                    "This video is too large. The limit is {}.",
                    human_bytes(max_bytes)
                ),
            );
        }
    }

    let directory = uploads_dir(&state.config.temp_dir);
    if let Err(error) = tokio::fs::create_dir_all(&directory).await {
        tracing::error!(%error, path = %directory.display(), "Could not create the uploads directory");
        return error_body(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not store the upload",
        );
    }

    loop {
        let field = match multipart.next_field().await {
            Ok(Some(field)) => field,
            Ok(None) => break,
            Err(error) => {
                tracing::warn!(%error, "Could not read the upload form");
                return error_body(StatusCode::BAD_REQUEST, "Could not read the upload");
            }
        };

        if field.name() != Some("video") {
            continue;
        }

        let filename = field.file_name().unwrap_or("upload.mp4").to_string();
        let content_type = field.content_type().map(str::to_string);
        let extension = video_extension(&filename, content_type.as_deref());
        let stored_name = format!("{}{extension}", Uuid::new_v4());
        let path = directory.join(&stored_name);

        let mut field = field;
        let mut file = match tokio::fs::File::create(&path).await {
            Ok(file) => file,
            Err(error) => {
                tracing::error!(%error, path = %path.display(), "Could not create the upload file");
                return error_body(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Could not store the upload",
                );
            }
        };

        let mut total = 0u64;
        let mut rejected = None;
        loop {
            match field.chunk().await {
                Ok(Some(chunk)) => {
                    total += chunk.len() as u64;
                    if total > max_bytes {
                        rejected = Some("too_large");
                        break;
                    }
                    if let Err(error) = file.write_all(&chunk).await {
                        tracing::error!(%error, path = %path.display(), "Could not write the upload");
                        rejected = Some("write_failed");
                        break;
                    }
                }
                Ok(None) => break,
                Err(error) => {
                    tracing::warn!(%error, "Could not read the upload body");
                    rejected = Some("read_failed");
                    break;
                }
            }
        }

        if let Err(error) = file.flush().await {
            tracing::error!(%error, path = %path.display(), "Could not flush the upload");
        }
        drop(file);

        match rejected {
            Some("too_large") => {
                discard(&path).await;
                return error_body(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    &format!(
                        "This video is too large. The limit is {}.",
                        human_bytes(max_bytes)
                    ),
                );
            }
            Some(_) => {
                discard(&path).await;
                return error_body(
                    StatusCode::BAD_REQUEST,
                    "The upload could not be stored. Please try again.",
                );
            }
            None if total == 0 => {
                discard(&path).await;
                return error_body(StatusCode::BAD_REQUEST, "No video file provided");
            }
            None => {}
        }

        tracing::info!(video_path = %format!("upload://{stored_name}"), "Video stored locally");
        return Json(json!({
            "message": "Video uploaded successfully",
            "video_path": format!("upload://{stored_name}"),
        }))
        .into_response();
    }

    error_body(StatusCode::BAD_REQUEST, "No video file provided")
}

/// `POST /upload/authorize`: this build only stores files through `/upload`.
pub async fn authorize_upload(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let Some(pool) = state.db.as_ref() else {
        return error_body(
            StatusCode::SERVICE_UNAVAILABLE,
            "Database is not configured",
        );
    };

    if let Err(error) = resolve_authenticated_user_id(Some(pool), &headers, &state.config).await {
        return error_body(error.status, &error.detail);
    }

    Json(json!({ "storage": "local" })).into_response()
}

/// Resolve `upload://<name>` to its file under `TEMP_DIR`.
pub fn resolve_upload_path(temp_dir: &str, url: &str) -> Option<PathBuf> {
    let name = url.strip_prefix("upload://")?;
    if name.is_empty() || name.contains('/') || name.contains('\\') || name.contains("..") {
        return None;
    }
    Some(uploads_dir(temp_dir).join(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_supported_filename_extensions() {
        assert_eq!(video_extension("Holiday.MP4", None), ".mp4");
        assert_eq!(video_extension("clip.mov", Some("video/mp4")), ".mov");
        assert_eq!(video_extension("clip.mkv", None), ".mkv");
    }

    #[test]
    fn falls_back_to_the_content_type_then_mp4() {
        assert_eq!(video_extension("clip", Some("video/webm")), ".webm");
        assert_eq!(
            video_extension("clip.unknownext", Some("video/quicktime")),
            ".mov"
        );
        assert_eq!(video_extension("clip", None), ".mp4");
        assert_eq!(
            video_extension("clip.exe", Some("application/octet-stream")),
            ".mp4"
        );
    }

    #[test]
    fn formats_the_upload_limit() {
        assert_eq!(human_bytes(4_000_000_000), "4 GB");
        assert_eq!(human_bytes(4_500_000_000), "4.5 GB");
        assert_eq!(human_bytes(250_000_000), "250 MB");
    }

    #[test]
    fn resolves_upload_paths_without_traversal() {
        let root = "temp";
        assert_eq!(
            resolve_upload_path(root, "upload://abc.mp4"),
            Some(Path::new(root).join("uploads").join("abc.mp4"))
        );
        assert_eq!(resolve_upload_path(root, "upload://../secret.mp4"), None);
        assert_eq!(resolve_upload_path(root, "upload://a/b.mp4"), None);
        assert_eq!(resolve_upload_path(root, "https://example.com/a.mp4"), None);
    }
}
