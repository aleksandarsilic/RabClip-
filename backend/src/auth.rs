//! Signed backend headers and API-key extraction.
//!
//! The frontend authenticates to the backend with an HMAC over
//! `user_id[:team_id]:timestamp`. Programmatic clients (the MCP server) send a
//! per-user API key instead, which is resolved against `api_keys` and verified
//! against `team_members` here.

use axum::http::{HeaderMap, StatusCode};
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use subtle::ConstantTimeEq;

use crate::config::Config;
use crate::observability::bind_request_user;

pub const USER_ID_HEADER: &str = "x-rabclip-user-id";
pub const TEAM_ID_HEADER: &str = "x-rabclip-team-id";
pub const TIMESTAMP_HEADER: &str = "x-rabclip-ts";
pub const SIGNATURE_HEADER: &str = "x-rabclip-signature";

pub const API_KEY_HEADER: &str = "x-api-key";
pub const API_KEY_PREFIX: &str = "sk_";

/// A verified caller identity and optional active team workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthContext {
    pub user_id: String,
    pub team_id: Option<String>,
    pub team_role: Option<String>,
    pub via_api_key: bool,
}

impl AuthContext {
    pub fn is_team_manager(&self) -> bool {
        matches!(self.team_role.as_deref(), Some("owner") | Some("admin"))
    }
}

/// An authentication failure that maps to an HTTP response.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{detail}")]
pub struct AuthError {
    pub status: StatusCode,
    pub detail: String,
}

impl AuthError {
    pub fn new(status: StatusCode, detail: impl Into<String>) -> Self {
        Self {
            status,
            detail: detail.into(),
        }
    }
}

/// Return the SHA-256 hex digest used to look an API key up in the database.
pub fn hash_api_key(raw_key: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(raw_key.trim().as_bytes());
    hex::encode(hasher.finalize())
}

/// Pull an API key out of `Authorization: Bearer <key>` or `x-api-key`.
pub fn extract_api_key(headers: &HeaderMap) -> Option<String> {
    if let Some(authorization) = header_str(headers, "authorization") {
        if authorization
            .get(..7)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("bearer "))
        {
            let token = authorization[7..].trim();
            if !token.is_empty() {
                return Some(token.to_string());
            }
        }
    }

    let header_key = header_str(headers, API_KEY_HEADER)?;
    let header_key = header_key.trim();
    if header_key.is_empty() {
        None
    } else {
        Some(header_key.to_string())
    }
}

fn normalize_team_id(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn header_str(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(ToOwned::to_owned)
}

type HmacSha256 = Hmac<Sha256>;

/// The expected hex signature for a signed request.
pub fn expected_signature(
    secret: &str,
    user_id: &str,
    timestamp: &str,
    team_id: Option<&str>,
) -> String {
    let payload = match team_id {
        Some(team_id) if !team_id.is_empty() => format!("{user_id}:{team_id}:{timestamp}"),
        _ => format!("{user_id}:{timestamp}"),
    };
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).expect("HMAC accepts any key");
    mac.update(payload.as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

/// Verify the frontend's HMAC-signed headers.
pub fn get_signed_identity(
    headers: &HeaderMap,
    config: &Config,
) -> Result<(String, Option<String>), AuthError> {
    let user_id = header_str(headers, USER_ID_HEADER);
    let team_id = normalize_team_id(header_str(headers, TEAM_ID_HEADER));
    let timestamp = header_str(headers, TIMESTAMP_HEADER);
    let signature = header_str(headers, SIGNATURE_HEADER);

    let (Some(user_id), Some(timestamp), Some(signature)) = (user_id, timestamp, signature) else {
        return Err(AuthError::new(
            StatusCode::UNAUTHORIZED,
            "Signed authentication required",
        ));
    };

    let Some(secret) = config.backend_auth_secret.as_deref() else {
        return Err(AuthError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Server authentication secret is not configured",
        ));
    };

    let timestamp_int: i64 = timestamp
        .trim()
        .parse()
        .map_err(|_| AuthError::new(StatusCode::UNAUTHORIZED, "Invalid auth timestamp"))?;

    let now = now_seconds();
    if (now - timestamp_int).abs() > config.auth_signature_ttl_seconds {
        return Err(AuthError::new(
            StatusCode::UNAUTHORIZED,
            "Expired auth signature",
        ));
    }

    let expected = expected_signature(secret, &user_id, &timestamp, team_id.as_deref());
    if expected.as_bytes().ct_eq(signature.as_bytes()).unwrap_u8() != 1 {
        return Err(AuthError::new(
            StatusCode::UNAUTHORIZED,
            "Invalid auth signature",
        ));
    }

    Ok((user_id, team_id))
}

pub fn get_signed_user_id(headers: &HeaderMap, config: &Config) -> Result<String, AuthError> {
    get_signed_identity(headers, config).map(|(user_id, _)| user_id)
}

fn get_authenticated_identity(
    headers: &HeaderMap,
    config: &Config,
) -> Result<(String, Option<String>), AuthError> {
    if config.backend_auth_secret.is_some() {
        let has_signed_headers =
            headers.contains_key(TIMESTAMP_HEADER) || headers.contains_key(SIGNATURE_HEADER);
        if has_signed_headers || !config.allow_unsigned_backend_auth {
            return get_signed_identity(headers, config);
        }
    }

    if config.allow_unsigned_backend_auth {
        let Some(user_id) = header_str(headers, USER_ID_HEADER) else {
            return Err(AuthError::new(
                StatusCode::UNAUTHORIZED,
                "User authentication required",
            ));
        };
        let team_id = normalize_team_id(header_str(headers, TEAM_ID_HEADER));
        return Ok((user_id, team_id));
    }

    Err(AuthError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "Server authentication is not configured",
    ))
}

/// Verify the caller and attach the user to the current request's logs.
pub fn get_authenticated_identity_with_logging(
    headers: &HeaderMap,
    config: &Config,
) -> Result<(String, Option<String>), AuthError> {
    let identity = get_authenticated_identity(headers, config)?;
    bind_request_user(&identity.0);
    Ok(identity)
}

pub fn get_authenticated_user_id(
    headers: &HeaderMap,
    config: &Config,
) -> Result<String, AuthError> {
    get_authenticated_identity_with_logging(headers, config).map(|(user_id, _)| user_id)
}

/// Current Unix timestamp in whole seconds.
pub fn now_seconds() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

/// Resolve an active API-key hash to its owner and optional team workspace.
///
/// Returns `None` when the key does not exist or has been revoked. A successful
/// lookup refreshes `last_used_at`, mirroring the Python repository.
pub async fn resolve_key_context(
    pool: &PgPool,
    key_hash: &str,
) -> Result<Option<(String, Option<String>)>, sqlx::Error> {
    let row: Option<(String, Option<String>)> = sqlx::query_as(
        "SELECT user_id, team_id FROM api_keys \
         WHERE key_hash = $1 AND revoked_at IS NULL LIMIT 1",
    )
    .bind(key_hash)
    .fetch_optional(pool)
    .await?;

    if row.is_some() {
        // Best-effort usage timestamp; a failure must not reject a valid key.
        if let Err(error) =
            sqlx::query("UPDATE api_keys SET last_used_at = NOW() WHERE key_hash = $1")
                .bind(key_hash)
                .execute(pool)
                .await
        {
            tracing::warn!(%error, "Failed to update api_keys.last_used_at");
        }
    }

    Ok(row)
}

/// The caller's role in a team, or `None` when they are not a member.
pub async fn get_member_role(
    pool: &PgPool,
    team_id: &str,
    user_id: &str,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT role FROM team_members WHERE team_id = $1 AND user_id = $2")
        .bind(team_id)
        .bind(user_id)
        .fetch_optional(pool)
        .await
}

fn auth_storage_error(error: sqlx::Error) -> AuthError {
    tracing::error!(%error, "Authentication lookup failed");
    AuthError::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Authentication lookup failed",
    )
}

async fn resolve_api_key_context(pool: &PgPool, raw_key: &str) -> Result<AuthContext, AuthError> {
    let key_hash = hash_api_key(raw_key);
    let Some((user_id, team_id)) = resolve_key_context(pool, &key_hash)
        .await
        .map_err(auth_storage_error)?
    else {
        return Err(AuthError::new(
            StatusCode::UNAUTHORIZED,
            "Invalid or revoked API key",
        ));
    };

    let team_id = normalize_team_id(team_id);
    bind_request_user(&user_id);
    let team_role = match team_id.as_deref() {
        Some(team_id) => {
            let role = get_member_role(pool, team_id, &user_id)
                .await
                .map_err(auth_storage_error)?;
            Some(role.ok_or_else(|| {
                AuthError::new(
                    StatusCode::FORBIDDEN,
                    "API key owner is no longer a member of this team",
                )
            })?)
        }
        None => None,
    };

    Ok(AuthContext {
        user_id,
        team_id,
        team_role,
        via_api_key: true,
    })
}

/// Resolve the verified caller, preferring an API key over signed headers.
///
/// Team membership is always checked against `team_members`; a signed
/// `x-rabclip-team-id` header or a team-scoped API key is never trusted on its
/// own.
pub async fn resolve_auth_context(
    pool: Option<&PgPool>,
    headers: &HeaderMap,
    config: &Config,
    session_only: bool,
) -> Result<AuthContext, AuthError> {
    if !session_only {
        if let Some(raw_key) = extract_api_key(headers) {
            let Some(pool) = pool else {
                return Err(AuthError::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Authentication database is not configured",
                ));
            };
            return resolve_api_key_context(pool, &raw_key).await;
        }
    }

    let (user_id, team_id) = get_authenticated_identity_with_logging(headers, config)?;
    let team_role = match team_id.as_deref() {
        Some(team_id) => {
            let Some(pool) = pool else {
                return Err(AuthError::new(
                    StatusCode::FORBIDDEN,
                    "Unable to verify team membership",
                ));
            };
            let role = get_member_role(pool, team_id, &user_id)
                .await
                .map_err(auth_storage_error)?;
            Some(role.ok_or_else(|| {
                AuthError::new(StatusCode::FORBIDDEN, "Not a member of this team")
            })?)
        }
        None => None,
    };

    Ok(AuthContext {
        user_id,
        team_id,
        team_role,
        via_api_key: false,
    })
}

/// Resolve just the user id for routes that do not need workspace context.
pub async fn resolve_authenticated_user_id(
    pool: Option<&PgPool>,
    headers: &HeaderMap,
    config: &Config,
) -> Result<String, AuthError> {
    if let Some(raw_key) = extract_api_key(headers) {
        let Some(pool) = pool else {
            return Err(AuthError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "Authentication database is not configured",
            ));
        };
        return resolve_api_key_context(pool, &raw_key)
            .await
            .map(|context| context.user_id);
    }

    get_authenticated_user_id(headers, config)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (key, value) in pairs {
            map.insert(
                axum::http::HeaderName::from_bytes(key.as_bytes()).unwrap(),
                HeaderValue::from_str(value).unwrap(),
            );
        }
        map
    }

    fn signed_config() -> Config {
        Config {
            backend_auth_secret: Some("secret".to_string()),
            ..Config::default()
        }
    }

    #[test]
    fn missing_headers_are_unauthorized() {
        let error = get_signed_user_id(&headers(&[]), &signed_config()).unwrap_err();
        assert_eq!(error.status, StatusCode::UNAUTHORIZED);
    }

    #[test]
    fn expired_signature_is_rejected() {
        let config = Config {
            auth_signature_ttl_seconds: 1,
            ..signed_config()
        };
        let stale = (now_seconds() - 10).to_string();
        let error = get_signed_user_id(
            &headers(&[
                (USER_ID_HEADER, "user-1"),
                (TIMESTAMP_HEADER, &stale),
                (SIGNATURE_HEADER, "invalid"),
            ]),
            &config,
        )
        .unwrap_err();
        assert_eq!(error.status, StatusCode::UNAUTHORIZED);
    }

    #[test]
    fn unsigned_fallback_is_allowed_when_enabled() {
        let config = Config {
            allow_unsigned_backend_auth: true,
            ..signed_config()
        };
        let user_id =
            get_authenticated_user_id(&headers(&[(USER_ID_HEADER, "user-1")]), &config).unwrap();
        assert_eq!(user_id, "user-1");
    }

    #[test]
    fn bad_signed_headers_still_fail_with_unsigned_fallback() {
        let config = Config {
            allow_unsigned_backend_auth: true,
            ..signed_config()
        };
        let now = now_seconds().to_string();
        let error = get_authenticated_user_id(
            &headers(&[
                (USER_ID_HEADER, "user-1"),
                (TIMESTAMP_HEADER, &now),
                (SIGNATURE_HEADER, "invalid"),
            ]),
            &config,
        )
        .unwrap_err();
        assert_eq!(error.status, StatusCode::UNAUTHORIZED);
    }

    #[test]
    fn valid_signed_headers_are_accepted() {
        let config = signed_config();
        let timestamp = now_seconds().to_string();
        let signature = expected_signature("secret", "user-1", &timestamp, None);
        let user_id = get_authenticated_user_id(
            &headers(&[
                (USER_ID_HEADER, "user-1"),
                (TIMESTAMP_HEADER, &timestamp),
                (SIGNATURE_HEADER, &signature),
            ]),
            &config,
        )
        .unwrap();
        assert_eq!(user_id, "user-1");
    }

    #[test]
    fn team_id_is_part_of_the_signature() {
        let timestamp = "1700000000";
        assert_ne!(
            expected_signature("secret", "user-1", timestamp, None),
            expected_signature("secret", "user-1", timestamp, Some("team-1"))
        );
        assert_eq!(
            expected_signature("secret", "user-1", timestamp, Some("team-1")),
            expected_signature("secret", "user-1", timestamp, Some("team-1"))
        );
    }

    #[test]
    fn api_key_comes_from_bearer_or_header() {
        let bearer = headers(&[("authorization", "Bearer sk_abc")]);
        assert_eq!(extract_api_key(&bearer).as_deref(), Some("sk_abc"));

        let header = headers(&[(API_KEY_HEADER, "  sk_xyz  ")]);
        assert_eq!(extract_api_key(&header).as_deref(), Some("sk_xyz"));

        assert_eq!(extract_api_key(&headers(&[])), None);
    }

    #[test]
    fn api_key_hash_matches_sha256_hex() {
        // SHA-256("sk_test")
        assert_eq!(
            hash_api_key("  sk_test  "),
            "12b2820cf1639904311da5771de1e5bb65c77073fdc7c555df395942df42896b"
        );
    }

    #[test]
    fn team_manager_roles() {
        let mut context = AuthContext {
            user_id: "u".to_string(),
            team_id: None,
            team_role: Some("admin".to_string()),
            via_api_key: false,
        };
        assert!(context.is_team_manager());
        context.team_role = Some("member".to_string());
        assert!(!context.is_team_manager());
        context.team_role = None;
        assert!(!context.is_team_manager());
    }
}
