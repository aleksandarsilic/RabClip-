//! Axum application: health endpoints and shared state.
//!
//! `create_app` mirrors the FastAPI factory: CORS for the configured origins,
//! a trace-id middleware, and the `/`, `/health`, `/health/db` and
//! `/health/redis` endpoints. The remaining routers are added as their Python
//! counterparts are ported.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{header, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde_json::{json, Map, Value};
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use tower_http::cors::{AllowOrigin, CorsLayer};

use crate::config::Config;
use crate::observability::{generate_trace_id, with_request_context, TRACE_HEADER};

pub mod api_keys;
pub mod catalog;
pub mod task_actions;
pub mod tasks;
pub mod upload;

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub db: Option<PgPool>,
}

impl AppState {
    pub fn new(config: Config) -> Self {
        let db = connect_pool(&config);
        Self {
            config: Arc::new(config),
            db,
        }
    }

    pub fn with_pool(config: Config, db: PgPool) -> Self {
        Self {
            config: Arc::new(config),
            db: Some(db),
        }
    }
}

/// Build a lazy PostgreSQL pool. Connecting happens on first use, so a
/// temporarily unavailable database does not stop the process from booting.
pub fn connect_pool(config: &Config) -> Option<PgPool> {
    PgPoolOptions::new()
        .max_connections(config.database_pool_size + config.database_max_overflow)
        .acquire_timeout(Duration::from_secs(config.database_pool_timeout_seconds))
        .idle_timeout(Duration::from_secs(config.database_pool_recycle_seconds))
        .connect_lazy(&config.sqlx_database_url())
        .ok()
}

pub fn create_app(state: AppState) -> Router {
    let cors = cors_layer(&state.config);
    let max_upload = (state.config.max_video_upload_bytes.max(1) as usize)
        .saturating_add(upload::UPLOAD_FRAMING_BYTES as usize);

    Router::new()
        .route("/", get(read_root))
        .route("/health", get(health_check))
        .route("/health/db", get(check_database_health))
        .route("/health/redis", get(check_redis_health))
        .route(
            "/upload",
            post(upload::upload_video).layer(DefaultBodyLimit::max(max_upload)),
        )
        .route("/upload/authorize", post(upload::authorize_upload))
        .route("/tasks", get(tasks::list_tasks).post(tasks::create_task))
        .route("/tasks/", get(tasks::list_tasks).post(tasks::create_task))
        .route("/tasks/billing/summary", get(tasks::billing_summary))
        .route("/tasks/workflows", get(tasks::list_workflows))
        .route("/tasks/edit-styles", get(tasks::edit_styles))
        .route("/tasks/source-check", post(task_actions::source_check))
        .route(
            "/tasks/shared/{share_token}",
            get(task_actions::get_shared_task),
        )
        .route(
            "/tasks/shared/{share_token}/clips/{clip_id}/file",
            get(task_actions::get_shared_clip_file),
        )
        .route(
            "/tasks/{task_id}",
            get(tasks::get_task)
                .patch(tasks::rename_task)
                .delete(tasks::delete_task),
        )
        .route(
            "/tasks/{task_id}/share",
            post(tasks::share_task).delete(tasks::unshare_task),
        )
        .route("/tasks/{task_id}/progress", get(tasks::task_progress))
        .route(
            "/tasks/{task_id}/settings",
            post(task_actions::apply_task_settings),
        )
        .route("/tasks/{task_id}/cancel", post(task_actions::cancel_task))
        .route("/tasks/{task_id}/resume", post(task_actions::resume_task))
        .route("/tasks/{task_id}/unlock", post(task_actions::unlock_task))
        .route("/tasks/{task_id}/clips", get(tasks::list_clips))
        .route(
            "/tasks/{task_id}/clips/zip/preflight",
            get(task_actions::zip_preflight),
        )
        .route(
            "/tasks/{task_id}/clips/zip",
            get(task_actions::download_zip),
        )
        .route(
            "/tasks/{task_id}/clips/{clip_id}",
            delete(tasks::delete_clip),
        )
        .route(
            "/tasks/{task_id}/clips/{clip_id}/file",
            get(tasks::get_clip_file),
        )
        .route(
            "/tasks/{task_id}/clips/{clip_id}/exports",
            post(task_actions::start_clip_export),
        )
        .route(
            "/tasks/{task_id}/clips/{clip_id}/exports/{export_id}",
            get(task_actions::get_clip_export),
        )
        .route(
            "/tasks/{task_id}/clips/{clip_id}/exports/{export_id}/file",
            get(task_actions::download_clip_export),
        )
        .route("/fonts", get(catalog::list_fonts))
        .route(
            "/fonts/upload",
            post(catalog::upload_font).layer(DefaultBodyLimit::max(
                catalog::MAX_FONT_UPLOAD_BYTES + 64 * 1024,
            )),
        )
        .route(
            "/fonts/{font_name}",
            get(catalog::get_font).delete(catalog::delete_font),
        )
        .route(
            "/api-keys/",
            get(api_keys::list_api_keys).post(api_keys::create_api_key),
        )
        .route(
            "/api-keys",
            get(api_keys::list_api_keys).post(api_keys::create_api_key),
        )
        .route("/api-keys/{key_id}", delete(api_keys::revoke_api_key))
        .route("/caption-templates", get(catalog::caption_templates))
        .route("/feature-flags", get(catalog::feature_flags))
        .route("/broll/status", get(catalog::broll_status))
        .layer(middleware::from_fn(trace_and_logging))
        .layer(cors)
        .with_state(state)
}

fn cors_layer(config: &Config) -> CorsLayer {
    let origins = config
        .cors_origins
        .iter()
        .filter_map(|origin| HeaderValue::from_str(origin).ok())
        .collect::<Vec<_>>();

    let mut layer = CorsLayer::new().allow_credentials(true).allow_methods([
        Method::GET,
        Method::POST,
        Method::PUT,
        Method::PATCH,
        Method::DELETE,
        Method::OPTIONS,
    ]);
    if !origins.is_empty() {
        layer = layer.allow_origin(AllowOrigin::list(origins));
    }
    layer.allow_headers([
        header::CONTENT_TYPE,
        header::AUTHORIZATION,
        header::HeaderName::from_static("x-rabclip-user-id"),
        header::HeaderName::from_static("x-rabclip-team-id"),
        header::HeaderName::from_static("x-rabclip-ts"),
        header::HeaderName::from_static("x-rabclip-signature"),
        header::HeaderName::from_static("x-trace-id"),
        header::HeaderName::from_static("x-api-key"),
        header::HeaderName::from_static("user_id"),
        header::HeaderName::from_static("idempotency-key"),
    ])
}

/// Attach a trace id to every request and echo it back.
async fn trace_and_logging(request: Request, next: Next) -> Response {
    let trace_id = request
        .headers()
        .get(TRACE_HEADER)
        .and_then(|value| value.to_str().ok())
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(generate_trace_id);

    let method = request.method().clone();
    let path = request.uri().path().to_string();

    tracing::info!(%method, path = %path, trace_id = %trace_id, "Incoming request");

    let mut response = with_request_context(trace_id.clone(), next.run(request)).await;

    response.headers_mut().insert(
        TRACE_HEADER,
        HeaderValue::from_str(&trace_id).unwrap_or_else(|_| HeaderValue::from_static("-")),
    );

    tracing::info!(
        %method,
        path = %path,
        status = response.status().as_u16(),
        trace_id = %trace_id,
        "Completed request"
    );

    response
}

async fn read_root() -> Json<Value> {
    Json(json!({
        "name": "RabClip API",
        "version": "0.2.0",
        "status": "running",
        "health": "/health",
        "architecture": "job queue",
    }))
}

async fn health_check() -> Json<Value> {
    Json(json!({ "status": "healthy" }))
}

async fn check_database_health(State(state): State<AppState>) -> Response {
    let Some(pool) = state.db.as_ref() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "status": "unhealthy", "database": "disconnected" })),
        )
            .into_response();
    };

    match sqlx::query("SELECT 1").execute(pool).await {
        Ok(_) => Json(json!({ "status": "healthy", "database": "connected" })).into_response(),
        Err(error) => {
            tracing::error!(%error, "Database health check failed");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({ "status": "unhealthy", "database": "disconnected" })),
            )
                .into_response()
        }
    }
}

async fn check_redis_health(State(state): State<AppState>) -> Response {
    let config = state.config.as_ref();
    match redis_ping(&config.redis_host, config.redis_port).await {
        Ok(()) => Json(json!({ "status": "healthy", "redis": "connected" })).into_response(),
        Err(error) => Json(json!({
            "status": "unhealthy",
            "redis": "disconnected",
            "error": error.to_string(),
        }))
        .into_response(),
    }
}

/// Minimal RESP `PING`, so the health endpoint does not pull in a full Redis
/// client before the queue port lands.
async fn redis_ping(host: &str, port: u16) -> std::io::Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    let mut stream = tokio::time::timeout(Duration::from_secs(3), TcpStream::connect((host, port)))
        .await
        .map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::TimedOut, "redis connect timed out")
        })??;

    stream.write_all(b"*1\r\n$4\r\nPING\r\n").await?;
    let mut buffer = [0u8; 32];
    let read = tokio::time::timeout(Duration::from_secs(3), stream.read(&mut buffer))
        .await
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "redis ping timed out"))??;
    let response = String::from_utf8_lossy(&buffer[..read]);
    if response.starts_with("+PONG") {
        Ok(())
    } else {
        Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("unexpected redis reply: {}", response.trim()),
        ))
    }
}

/// The error body shape FastAPI produces: `{"detail": ..., "trace_id": ...}`.
pub fn error_body(status: StatusCode, detail: &str) -> Response {
    error_body_value(status, Value::String(detail.to_string()))
}

/// Same envelope with an object `detail`, for structured API errors.
pub fn error_body_value(status: StatusCode, detail: Value) -> Response {
    let mut body = Map::new();
    body.insert("detail".to_string(), detail);
    body.insert(
        "trace_id".to_string(),
        Value::String(crate::observability::get_trace_id()),
    );
    (status, Json(Value::Object(body))).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request as HttpRequest;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    fn test_state() -> AppState {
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
    async fn root_describes_the_api() {
        let response = create_app(test_state())
            .oneshot(HttpRequest::builder().uri("/").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = body_json(response).await;
        assert_eq!(body["name"], "RabClip API");
        assert_eq!(body["version"], "0.2.0");
        assert_eq!(body["architecture"], "job queue");
    }

    #[tokio::test]
    async fn health_is_healthy() {
        let response = create_app(test_state())
            .oneshot(
                HttpRequest::builder()
                    .uri("/health")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(body_json(response).await, json!({ "status": "healthy" }));
    }

    #[tokio::test]
    async fn request_echoes_a_trace_id() {
        let response = create_app(test_state())
            .oneshot(
                HttpRequest::builder()
                    .uri("/health")
                    .header(TRACE_HEADER, "trace-123")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.headers().get(TRACE_HEADER).unwrap(), "trace-123");
    }

    #[tokio::test]
    async fn generated_trace_id_is_returned() {
        let response = create_app(test_state())
            .oneshot(
                HttpRequest::builder()
                    .uri("/health")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let trace_id = response
            .headers()
            .get(TRACE_HEADER)
            .unwrap()
            .to_str()
            .unwrap();
        assert_eq!(trace_id.len(), 32);
    }

    #[tokio::test]
    async fn database_health_without_a_pool_is_unavailable() {
        let response = create_app(test_state())
            .oneshot(
                HttpRequest::builder()
                    .uri("/health/db")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            body_json(response).await,
            json!({ "status": "unhealthy", "database": "disconnected" })
        );
    }
}
