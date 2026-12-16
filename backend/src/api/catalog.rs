//! Read-only catalog routes: fonts, caption templates, feature flags and B-roll
//! status.
//!
//! These are the small endpoints the task page and editor ask for before a
//! render. They are local-only: bundled fonts come from `backend/fonts`, custom
//! fonts stay on this machine, caption templates are compiled in, and the
//! no-key build never contacts a B-roll provider.

use std::path::Path as FilePath;

use axum::body::Body;
use axum::extract::{Multipart, Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, Request as HttpRequest, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use tower::ServiceExt;
use tower_http::services::ServeFile;

use super::{error_body, AppState};
use crate::auth::resolve_authenticated_user_id;
use crate::feature_flags::{self, client_platform};
use crate::font_registry;

/// Same cap as the Python route: one uploaded font may be up to 10 MiB.
pub(crate) const MAX_FONT_UPLOAD_BYTES: usize = 10 * 1024 * 1024;

#[derive(Debug, Deserialize)]
pub struct CaptionTemplatesQuery {
    include: Option<String>,
}

fn auth_failure(error: crate::auth::AuthError) -> Response {
    error_body(error.status, &error.detail)
}

async fn authenticated_user(state: &AppState, headers: &HeaderMap) -> Result<String, Response> {
    resolve_authenticated_user_id(state.db.as_ref(), headers, &state.config)
        .await
        .map_err(auth_failure)
}

/// `GET /fonts`: bundled fonts plus the caller's own uploads.
pub async fn list_fonts(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let user_id = match authenticated_user(&state, &headers).await {
        Ok(user_id) => user_id,
        Err(response) => return response,
    };

    match tokio::task::spawn_blocking(move || font_registry::get_available_fonts(Some(&user_id)))
        .await
    {
        Ok(fonts) => Json(json!({ "fonts": fonts })).into_response(),
        Err(error) => {
            tracing::error!(%error, "Could not list fonts");
            error_body(StatusCode::INTERNAL_SERVER_ERROR, "Could not list fonts")
        }
    }
}

/// `GET /fonts/{font_name}`: one bundled or user-owned font file.
pub async fn get_font(
    State(state): State<AppState>,
    Path(font_name): Path<String>,
    headers: HeaderMap,
) -> Response {
    let user_id = match authenticated_user(&state, &headers).await {
        Ok(user_id) => user_id,
        Err(response) => return response,
    };

    let requested = font_name.clone();
    let owner = user_id.clone();
    let found = tokio::task::spawn_blocking(move || {
        font_registry::find_font_path(&requested, Some(owner.as_str()), false)
    })
    .await;

    let Some(font_path) = (match found {
        Ok(path) => path,
        Err(error) => {
            tracing::error!(%error, font = %font_name, "Could not resolve font");
            return error_body(StatusCode::INTERNAL_SERVER_ERROR, "Could not read font");
        }
    }) else {
        return error_body(StatusCode::NOT_FOUND, "Font not found");
    };

    let extension = font_path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let media_type = if extension == "otf" {
        "font/otf"
    } else {
        "font/ttf"
    };

    let request = HttpRequest::builder()
        .method(Method::GET)
        .uri("/")
        .body(Body::empty())
        .expect("a valid static request");

    let mut response = match ServeFile::new(&font_path).oneshot(request).await {
        Ok(response) => response.map(Body::new),
        Err(error) => {
            tracing::error!(%error, path = %font_path.display(), "Could not serve font");
            return error_body(StatusCode::INTERNAL_SERVER_ERROR, "Could not read font");
        }
    };

    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(media_type));
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-cache"),
    );
    response.headers_mut().insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    response
}

/// `POST /fonts/upload`: store a custom `.ttf` or `.otf` for this user.
pub async fn upload_font(
    State(state): State<AppState>,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> Response {
    let user_id = match authenticated_user(&state, &headers).await {
        Ok(user_id) => user_id,
        Err(response) => return response,
    };

    let mut original_filename: Option<String> = None;
    let mut contents: Vec<u8> = Vec::new();
    let mut saw_file = false;

    loop {
        let field = match multipart.next_field().await {
            Ok(Some(field)) => field,
            Ok(None) => break,
            Err(error) => {
                tracing::warn!(%error, "Invalid font upload");
                return error_body(StatusCode::BAD_REQUEST, "A multipart upload is required");
            }
        };
        if field.name() != Some("file") {
            continue;
        }

        let mut field = field;
        original_filename = field.file_name().map(ToOwned::to_owned);
        saw_file = true;
        loop {
            match field.chunk().await {
                Ok(Some(chunk)) => {
                    if contents.len().saturating_add(chunk.len()) > MAX_FONT_UPLOAD_BYTES {
                        return error_body(
                            StatusCode::PAYLOAD_TOO_LARGE,
                            "Font files may be at most 10 MB",
                        );
                    }
                    contents.extend_from_slice(&chunk);
                }
                Ok(None) => break,
                Err(error) => {
                    tracing::warn!(%error, "Could not read font upload");
                    return error_body(StatusCode::BAD_REQUEST, "Could not read the font file");
                }
            }
        }
        break;
    }

    if !saw_file {
        return error_body(StatusCode::BAD_REQUEST, "A font file is required");
    }
    let Some(original_filename) = original_filename.filter(|name| !name.trim().is_empty()) else {
        return error_body(StatusCode::BAD_REQUEST, "Missing file name");
    };
    let extension = FilePath::new(&original_filename)
        .extension()
        .and_then(|value| value.to_str())
        .map(|value| format!(".{}", value.to_ascii_lowercase()))
        .unwrap_or_default();
    if !font_registry::SUPPORTED_FONT_EXTENSIONS.contains(&extension.as_str()) {
        return error_body(
            StatusCode::BAD_REQUEST,
            "Only .ttf and .otf fonts are supported",
        );
    }

    let original_stem = match font_registry::sanitize_font_stem(&original_filename) {
        Ok(stem) => stem,
        Err(_) => return error_body(StatusCode::BAD_REQUEST, "Invalid font file name"),
    };
    let stored_stem = match font_registry::build_user_font_stem(&user_id, &original_stem) {
        Ok(stem) => stem,
        Err(_) => return error_body(StatusCode::BAD_REQUEST, "Invalid font file name"),
    };

    let directory = font_registry::get_user_fonts_dir(&user_id);
    if let Err(error) = tokio::fs::create_dir_all(&directory).await {
        tracing::error!(%error, path = %directory.display(), "Could not create font folder");
        return error_body(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not store the font",
        );
    }

    let mut target = directory.join(format!("{stored_stem}{extension}"));
    let mut suffix = 2;
    while target.exists() {
        target = directory.join(format!("{stored_stem}-{suffix}{extension}"));
        suffix += 1;
    }

    if let Err(error) = tokio::fs::write(&target, &contents).await {
        tracing::error!(%error, path = %target.display(), "Could not write font");
        return error_body(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not store the font",
        );
    }

    let stored_name = target
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or(&stored_stem)
        .to_string();
    let display_name = font_registry::display_name(&original_stem);

    Json(json!({
        "font": {
            "name": stored_name,
            "display_name": display_name,
            "filename": target.file_name().and_then(|name| name.to_str()).unwrap_or_default(),
            "format": extension.trim_start_matches('.'),
            "scope": "user",
        },
        "message": "Font uploaded successfully"
    }))
    .into_response()
}

/// `DELETE /fonts/{font_name}`: remove one custom font owned by the caller.
pub async fn delete_font(
    State(state): State<AppState>,
    Path(font_name): Path<String>,
    headers: HeaderMap,
) -> Response {
    let user_id = match authenticated_user(&state, &headers).await {
        Ok(user_id) => user_id,
        Err(response) => return response,
    };

    let requested = font_name.clone();
    let owner = user_id.clone();
    let user_font =
        tokio::task::spawn_blocking(move || font_registry::find_user_font_path(&requested, &owner))
            .await;

    let user_font = match user_font {
        Ok(path) => path,
        Err(error) => {
            tracing::error!(%error, font = %font_name, "Could not resolve custom font");
            return error_body(StatusCode::INTERNAL_SERVER_ERROR, "Could not read font");
        }
    };

    let Some(path) = user_font else {
        let bundled = tokio::task::spawn_blocking(move || {
            font_registry::find_font_path(&font_name, None, false)
        })
        .await
        .ok()
        .flatten();
        if bundled.is_some() {
            return error_body(
                StatusCode::FORBIDDEN,
                "Bundled system fonts cannot be deleted",
            );
        }
        return error_body(StatusCode::NOT_FOUND, "Custom font not found");
    };

    if let Err(error) = tokio::fs::remove_file(&path).await {
        if error.kind() != std::io::ErrorKind::NotFound {
            tracing::error!(%error, path = %path.display(), "Could not delete font");
            return error_body(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Could not delete the font",
            );
        }
    }

    let deleted_name = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or(&font_name);
    Json(json!({
        "font_name": deleted_name,
        "message": "Font deleted successfully"
    }))
    .into_response()
}

/// `GET /caption-templates` and `GET /caption-templates?include=fx`.
pub async fn caption_templates(Query(query): Query<CaptionTemplatesQuery>) -> Response {
    let include_fx = query
        .include
        .unwrap_or_default()
        .split(',')
        .any(|part| part.trim().eq_ignore_ascii_case("fx"));
    Json(json!({ "templates": crate::caption_templates::get_template_info(include_fx) }))
        .into_response()
}

/// `GET /feature-flags`: every flag evaluated for this caller and client.
pub async fn feature_flags(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let user_id = match authenticated_user(&state, &headers).await {
        Ok(user_id) => user_id,
        Err(response) => return response,
    };
    let platform = client_platform(&headers);
    let flags =
        feature_flags::evaluated_flags(state.db.as_ref(), platform, Some(user_id.as_str())).await;

    Json(json!({
        "platform": platform.as_str(),
        "flags": flags,
    }))
    .into_response()
}

/// `GET /broll/status`: the local build has no stock-footage provider.
pub async fn broll_status() -> Response {
    Json(json!({
        "configured": false,
        "provider": Value::Null,
    }))
    .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Request as TestRequest;
    use http_body_util::BodyExt;
    use std::sync::Arc;
    use tower::ServiceExt;

    use crate::config::Config;

    fn test_state() -> AppState {
        AppState {
            config: Arc::new(Config {
                backend_auth_secret: Some("test-secret".to_string()),
                ..Config::default()
            }),
            db: None,
        }
    }

    async fn body_json(response: Response) -> Value {
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn caption_templates_list_the_legacy_catalogue() {
        let response = crate::api::create_app(test_state())
            .oneshot(
                TestRequest::builder()
                    .uri("/caption-templates")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = body_json(response).await;
        let templates = body["templates"].as_array().unwrap();
        assert!(!templates.is_empty());
        assert!(templates.iter().all(|template| template["fx"].is_null()));
    }

    #[tokio::test]
    async fn caption_templates_include_fx_on_request() {
        let response = crate::api::create_app(test_state())
            .oneshot(
                TestRequest::builder()
                    .uri("/caption-templates?include=fx")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let body = body_json(response).await;
        let templates = body["templates"].as_array().unwrap();
        assert!(templates.iter().any(|template| template["fx"] == true));
    }

    #[tokio::test]
    async fn broll_is_not_configured_without_a_provider() {
        let response = crate::api::create_app(test_state())
            .oneshot(
                TestRequest::builder()
                    .uri("/broll/status")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = body_json(response).await;
        assert_eq!(body["configured"], false);
        assert!(body["provider"].is_null());
    }

    #[tokio::test]
    async fn fonts_require_authentication() {
        let response = crate::api::create_app(test_state())
            .oneshot(
                TestRequest::builder()
                    .uri("/fonts")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }
}
