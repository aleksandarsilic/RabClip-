//! Personal and team API-key management.
//!
//! Keys are minted, listed, and revoked only with the frontend's signed session
//! headers; an API key cannot manage keys. Only the SHA-256 hash is stored, so the
//! plaintext `sk_...` value is returned exactly once at creation.

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::Engine;
use rand::RngCore;
use serde::Deserialize;
use serde_json::json;
use sqlx::PgPool;

use super::{error_body, AppState};
use crate::auth::{hash_api_key, resolve_auth_context, AuthContext, API_KEY_PREFIX};

/// A workspace can keep at most this many active keys, matching the Python service.
const MAX_ACTIVE_KEYS: i64 = 25;
/// How much of the plaintext key is kept for display in the key list.
const KEY_PREFIX_LENGTH: usize = 11;
const DEFAULT_KEY_NAME: &str = "API Key";
const MAX_KEY_NAME_CHARS: usize = 120;

#[derive(Debug, Default, Deserialize)]
pub struct CreateApiKeyRequest {
    #[serde(default)]
    name: Option<String>,
}

#[derive(Debug, sqlx::FromRow)]
struct ApiKeyRow {
    id: String,
    team_id: Option<String>,
    name: String,
    key_prefix: String,
    created_at: Option<chrono::DateTime<chrono::Utc>>,
    last_used_at: Option<chrono::DateTime<chrono::Utc>>,
    revoked_at: Option<chrono::DateTime<chrono::Utc>>,
}

impl ApiKeyRow {
    fn to_json(&self) -> serde_json::Value {
        json!({
            "id": self.id,
            "team_id": self.team_id,
            "name": self.name,
            "key_prefix": self.key_prefix,
            "created_at": self.created_at.map(|value| value.to_rfc3339()),
            "last_used_at": self.last_used_at.map(|value| value.to_rfc3339()),
            "revoked_at": self.revoked_at.map(|value| value.to_rfc3339()),
            "revoked": self.revoked_at.is_some(),
        })
    }
}

fn auth_failure(error: crate::auth::AuthError) -> Response {
    error_body(error.status, &error.detail)
}

async fn session_context(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<(AuthContext, PgPool), Response> {
    let Some(pool) = state.db.clone() else {
        return Err(error_body(
            StatusCode::SERVICE_UNAVAILABLE,
            "Database is not configured",
        ));
    };

    let context = resolve_auth_context(Some(&pool), headers, &state.config, true)
        .await
        .map_err(auth_failure)?;
    Ok((context, pool))
}

fn generate_key() -> String {
    let mut entropy = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut entropy);
    format!(
        "{API_KEY_PREFIX}{}",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(entropy)
    )
}

fn clean_name(name: Option<String>) -> String {
    let cleaned: String = name
        .unwrap_or_default()
        .trim()
        .chars()
        .take(MAX_KEY_NAME_CHARS)
        .collect();
    if cleaned.is_empty() {
        DEFAULT_KEY_NAME.to_string()
    } else {
        cleaned
    }
}

/// `GET /api-keys/`: list the active workspace's keys without their secrets.
pub async fn list_api_keys(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let (context, pool) = match session_context(&state, &headers).await {
        Ok(value) => value,
        Err(response) => return response,
    };

    let rows = if let Some(team_id) = context.team_id.as_deref() {
        sqlx::query_as::<_, ApiKeyRow>(
            "SELECT id, team_id, name, key_prefix, created_at, last_used_at, revoked_at \
             FROM api_keys WHERE team_id = $1 ORDER BY created_at DESC",
        )
        .bind(team_id)
        .fetch_all(&pool)
        .await
    } else {
        sqlx::query_as::<_, ApiKeyRow>(
            "SELECT id, team_id, name, key_prefix, created_at, last_used_at, revoked_at \
             FROM api_keys WHERE user_id = $1 AND team_id IS NULL \
             ORDER BY created_at DESC",
        )
        .bind(&context.user_id)
        .fetch_all(&pool)
        .await
    };

    match rows {
        Ok(rows) => {
            let keys: Vec<_> = rows.iter().map(ApiKeyRow::to_json).collect();
            Json(json!({
                "api_keys": keys,
                "total": keys.len(),
                "team_id": context.team_id,
            }))
            .into_response()
        }
        Err(error) => {
            tracing::error!(%error, "Could not list API keys");
            error_body(StatusCode::INTERNAL_SERVER_ERROR, "Could not list API keys")
        }
    }
}

/// `POST /api-keys/`: mint a key and return the plaintext value once.
pub async fn create_api_key(
    State(state): State<AppState>,
    headers: HeaderMap,
    payload: Option<Json<CreateApiKeyRequest>>,
) -> Response {
    let (context, pool) = match session_context(&state, &headers).await {
        Ok(value) => value,
        Err(response) => return response,
    };

    if context.team_id.is_some() && !context.is_team_manager() {
        return error_body(
            StatusCode::FORBIDDEN,
            "Only team owners and admins can create team API keys.",
        );
    }

    // A hosted deployment requires a verified address; self-hosted installs have
    // no mail service, so their local accounts can mint keys without verification.
    if !state.config.self_host {
        let verified: Option<bool> =
            match sqlx::query_scalar("SELECT \"emailVerified\" FROM users WHERE id = $1")
                .bind(&context.user_id)
                .fetch_optional(&pool)
                .await
            {
                Ok(value) => value,
                Err(error) => {
                    tracing::error!(%error, "Could not read user verification state");
                    return error_body(StatusCode::INTERNAL_SERVER_ERROR, "Error creating API key");
                }
            };
        match verified {
            Some(true) => {}
            Some(false) => {
                return error_body(
                    StatusCode::FORBIDDEN,
                    "Verify your email address before creating an API key.",
                );
            }
            None => return error_body(StatusCode::NOT_FOUND, "User not found"),
        }
    }

    let active: i64 = match sqlx::query_scalar(
        "SELECT COUNT(*) FROM api_keys \
         WHERE user_id = $1 AND team_id IS NOT DISTINCT FROM $2 AND revoked_at IS NULL",
    )
    .bind(&context.user_id)
    .bind(context.team_id.as_deref())
    .fetch_one(&pool)
    .await
    {
        Ok(count) => count,
        Err(error) => {
            tracing::error!(%error, "Could not count API keys");
            return error_body(StatusCode::INTERNAL_SERVER_ERROR, "Error creating API key");
        }
    };
    if active >= MAX_ACTIVE_KEYS {
        return error_body(
            StatusCode::CONFLICT,
            &format!(
                "You can have at most {MAX_ACTIVE_KEYS} active API keys. \
                 Revoke an existing key before creating a new one."
            ),
        );
    }

    let name = clean_name(payload.and_then(|Json(body)| body.name));
    let raw_key = generate_key();
    let key_prefix: String = raw_key.chars().take(KEY_PREFIX_LENGTH).collect();
    let key_id = uuid::Uuid::new_v4().to_string();

    let inserted = sqlx::query_as::<_, ApiKeyRow>(
        "INSERT INTO api_keys (id, user_id, team_id, name, key_hash, key_prefix, created_at) \
         VALUES ($1, $2, $3, $4, $5, $6, NOW()) \
         RETURNING id, team_id, name, key_prefix, created_at, last_used_at, revoked_at",
    )
    .bind(&key_id)
    .bind(&context.user_id)
    .bind(context.team_id.as_deref())
    .bind(&name)
    .bind(hash_api_key(&raw_key))
    .bind(&key_prefix)
    .fetch_one(&pool)
    .await;

    match inserted {
        Ok(row) => {
            tracing::info!(key_id = %row.id, user_id = %context.user_id, "Created API key");
            let mut api_key = row.to_json();
            if let Some(object) = api_key.as_object_mut() {
                object.insert("key".to_string(), json!(raw_key));
            }
            Json(json!({
                "api_key": api_key,
                "message": "API key created. Copy it now — it won't be shown again.",
            }))
            .into_response()
        }
        Err(error) => {
            tracing::error!(%error, "Error creating API key");
            error_body(StatusCode::INTERNAL_SERVER_ERROR, "Error creating API key")
        }
    }
}

/// `DELETE /api-keys/{key_id}`: permanently revoke one key in this workspace.
pub async fn revoke_api_key(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(key_id): Path<String>,
) -> Response {
    let (context, pool) = match session_context(&state, &headers).await {
        Ok(value) => value,
        Err(response) => return response,
    };

    if context.team_id.is_some() && !context.is_team_manager() {
        return error_body(
            StatusCode::FORBIDDEN,
            "Only team owners and admins can revoke team API keys.",
        );
    }

    let revoked = if let Some(team_id) = context.team_id.as_deref() {
        sqlx::query_scalar::<_, String>(
            "UPDATE api_keys SET revoked_at = NOW() \
             WHERE id = $1 AND team_id = $2 AND revoked_at IS NULL RETURNING id",
        )
        .bind(&key_id)
        .bind(team_id)
        .fetch_optional(&pool)
        .await
    } else {
        sqlx::query_scalar::<_, String>(
            "UPDATE api_keys SET revoked_at = NOW() \
             WHERE id = $1 AND user_id = $2 AND team_id IS NULL AND revoked_at IS NULL \
             RETURNING id",
        )
        .bind(&key_id)
        .bind(&context.user_id)
        .fetch_optional(&pool)
        .await
    };

    match revoked {
        Ok(Some(_)) => {
            tracing::info!(key_id = %key_id, user_id = %context.user_id, "Revoked API key");
            Json(json!({ "message": "API key revoked" })).into_response()
        }
        Ok(None) => error_body(StatusCode::NOT_FOUND, "API key not found"),
        Err(error) => {
            tracing::error!(%error, "Could not revoke API key");
            error_body(StatusCode::INTERNAL_SERVER_ERROR, "Error revoking API key")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_keys_are_prefixed_and_url_safe() {
        let first = generate_key();
        let second = generate_key();
        assert!(first.starts_with(API_KEY_PREFIX));
        assert_ne!(first, second);
        assert!(first.len() > KEY_PREFIX_LENGTH);
        assert!(first
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-'));
        assert_eq!(hash_api_key(&first).len(), 64);
    }

    #[test]
    fn names_are_trimmed_capped_and_defaulted() {
        assert_eq!(clean_name(None), DEFAULT_KEY_NAME);
        assert_eq!(clean_name(Some("   ".to_string())), DEFAULT_KEY_NAME);
        assert_eq!(clean_name(Some("  laptop ".to_string())), "laptop");
        assert_eq!(
            clean_name(Some("x".repeat(MAX_KEY_NAME_CHARS + 10)))
                .chars()
                .count(),
            MAX_KEY_NAME_CHARS
        );
    }

    #[tokio::test]
    async fn key_management_without_a_database_is_unavailable() {
        use axum::body::Body;
        use axum::http::Request;
        use http_body_util::BodyExt;
        use tower::ServiceExt;

        let state = AppState {
            config: std::sync::Arc::new(crate::config::Config::default()),
            db: None,
        };
        let response = crate::api::create_app(state)
            .oneshot(
                Request::builder()
                    .uri("/api-keys/")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["detail"], "Database is not configured");
    }
}
