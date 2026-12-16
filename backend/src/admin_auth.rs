//! Admin authorization helpers.
//!
//! `user_is_admin` reads the `users.is_admin` flag; `require_admin_user`
//! resolves the caller first, then rejects unknown users (401) and non-admins
//! (403) exactly like the Python helper.

use axum::http::{HeaderMap, StatusCode};
use sqlx::PgPool;

use crate::auth::{resolve_authenticated_user_id, AuthError};
use crate::config::Config;

/// The admin flag for a user, or `None` when the user row does not exist.
pub async fn admin_flag(pool: &PgPool, user_id: &str) -> Result<Option<bool>, sqlx::Error> {
    let row: Option<(Option<bool>,)> = sqlx::query_as("SELECT is_admin FROM users WHERE id = $1")
        .bind(user_id)
        .fetch_optional(pool)
        .await?;
    Ok(row.map(|(flag,)| flag.unwrap_or(false)))
}

/// Whether the user exists and is an admin.
pub async fn user_is_admin(pool: &PgPool, user_id: &str) -> Result<bool, sqlx::Error> {
    Ok(admin_flag(pool, user_id).await?.unwrap_or(false))
}

/// Resolve the caller and require an existing admin account.
pub async fn require_admin_user(
    pool: &PgPool,
    headers: &HeaderMap,
    config: &Config,
) -> Result<String, AuthError> {
    let user_id = resolve_authenticated_user_id(Some(pool), headers, config).await?;

    match admin_flag(pool, &user_id).await {
        Ok(Some(true)) => Ok(user_id),
        Ok(Some(false)) => Err(AuthError::new(
            StatusCode::FORBIDDEN,
            "Admin access required",
        )),
        Ok(None) => Err(AuthError::new(StatusCode::UNAUTHORIZED, "User not found")),
        Err(error) => {
            tracing::error!(%error, "Admin lookup failed");
            Err(AuthError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Admin lookup failed",
            ))
        }
    }
}
