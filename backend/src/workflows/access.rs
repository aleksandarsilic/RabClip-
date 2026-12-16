//! Workflow access: the `workflows` feature flag plus the `WORKFLOWS_ACCESS`
//! environment gate, ported from `workflows/options.py`.
//!
//! Both gates must allow a workflow: the per-platform feature flag first, then
//! the env gate (`all`, `admins` with an allowlist, or `off`). Plain highlights
//! never asks, and `workflows_info` still lists every workflow.

use std::collections::BTreeSet;

use sqlx::PgPool;

use crate::config::Config;
use crate::feature_flags::{self, Platform};
use crate::workflows::contracts::Workflow;

/// Workflows open to every user while access is `admins`.
pub fn public_workflows(config: &Config) -> BTreeSet<Workflow> {
    if config.workflows_access != "admins" {
        return BTreeSet::new();
    }
    config
        .workflows_public
        .iter()
        .filter_map(|name| Workflow::from_id(name))
        .collect()
}

/// The `WORKFLOWS_ACCESS` gate for this user.
///
/// `all` opens every workflow, `off` closes them all, and `admins` admits
/// admins and verified addresses on `WORKFLOWS_ALLOWED_EMAILS`. Sign-up does
/// not verify addresses, so an unverified account holding an allowlisted
/// address may belong to someone else.
pub async fn workflows_enabled_for(
    pool: Option<&PgPool>,
    user_id: &str,
    config: &Config,
) -> Result<bool, sqlx::Error> {
    match config.workflows_access.as_str() {
        "all" => Ok(true),
        "off" => Ok(false),
        _ => {
            let Some(pool) = pool else {
                return Ok(false);
            };
            if user_id.is_empty() {
                return Ok(false);
            }
            let row: Option<(Option<bool>, Option<String>, Option<bool>)> = sqlx::query_as(
                r#"SELECT is_admin, email, "emailVerified" AS email_verified
                   FROM users WHERE id = $1"#,
            )
            .bind(user_id)
            .fetch_optional(pool)
            .await?;

            Ok(match row {
                None => false,
                Some((is_admin, email, verified)) => {
                    let email = email.unwrap_or_default().trim().to_ascii_lowercase();
                    is_admin.unwrap_or(false)
                        || (verified.unwrap_or(false)
                            && config.workflows_allowed_emails.contains(&email))
                }
            })
        }
    }
}

/// The `workflows` feature flag for this platform (admins may bypass it).
pub async fn workflows_flag_on(pool: Option<&PgPool>, user_id: &str, platform: Platform) -> bool {
    feature_flags::is_enabled(pool, feature_flags::WORKFLOWS, platform, Some(user_id)).await
}

/// Every workflow [`workflows_enabled_for`] admits, for `workflows_info`.
pub async fn allowed_workflows(
    pool: Option<&PgPool>,
    user_id: &str,
    platform: Platform,
    config: &Config,
) -> Result<BTreeSet<Workflow>, sqlx::Error> {
    if !workflows_flag_on(pool, user_id, platform).await {
        return Ok(BTreeSet::new());
    }
    if workflows_enabled_for(pool, user_id, config).await? {
        return Ok(Workflow::ALL.into_iter().collect());
    }
    Ok(public_workflows(config))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(access: &str, public: &[&str]) -> Config {
        Config {
            workflows_access: access.to_string(),
            workflows_public: public.iter().map(|name| name.to_string()).collect(),
            ..Config::default()
        }
    }

    #[test]
    fn public_workflows_are_parsed_and_ignored_without_the_admin_gate() {
        let admins = config("admins", &["highlights", "series", "unknown"]);
        let public = public_workflows(&admins);
        assert_eq!(
            public.into_iter().map(Workflow::as_str).collect::<Vec<_>>(),
            vec!["highlights", "series"]
        );

        for access in ["all", "off"] {
            assert!(public_workflows(&config(access, &["series"])).is_empty());
        }
    }

    #[tokio::test]
    async fn access_modes_answer_without_a_database() {
        let all = config("all", &[]);
        assert!(workflows_enabled_for(None, "user-1", &all).await.unwrap());

        let off = config("off", &[]);
        assert!(!workflows_enabled_for(None, "user-1", &off).await.unwrap());

        let admins = config("admins", &[]);
        assert!(!workflows_enabled_for(None, "user-1", &admins)
            .await
            .unwrap());
        // `all` admits everyone, even an empty user id (Python parity).
        assert!(workflows_enabled_for(None, "", &all).await.unwrap());
    }

    #[tokio::test]
    async fn allowed_workflows_off_returns_none() {
        let off = config("off", &["series"]);
        let allowed = allowed_workflows(None, "user-1", Platform::Web, &off)
            .await
            .unwrap();
        assert!(allowed.is_empty());
    }
}
