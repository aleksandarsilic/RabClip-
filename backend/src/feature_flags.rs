//! Feature flags from the `feature_flags` table, per platform.
//!
//! Admins switch them in /admin (the frontend writes the table directly), so a
//! change reaches every backend process within [`CACHE_TTL_SECONDS`]. A flag is
//! on when its platform column is on, or when the caller is an admin and
//! `admins_bypass` is set. A missing row or unreadable table falls back to the
//! defaults (off for everyone but admins), so a missing migration never opens a
//! feature.

use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use axum::http::HeaderMap;
use sqlx::{PgPool, Row};

pub const CLIENT_HEADER: &str = "x-rabclip-client";
pub const CACHE_TTL_SECONDS: f64 = 15.0;

pub const WORKFLOWS: &str = "workflows";
pub const TIKTOK_PUBLISHING: &str = "tiktok_publishing";
pub const INSTAGRAM_PUBLISHING: &str = "instagram_publishing";
pub const DYNAMIC_EDITS: &str = "dynamic_edits";
pub const CREATOR_AGENT: &str = "creator_agent";
pub const PEBBLE_ONBOARDING: &str = "pebble_onboarding";
pub const LIVE_CLIPPING: &str = "live_clipping";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Web,
    Ios,
}

impl Platform {
    pub fn as_str(self) -> &'static str {
        match self {
            Platform::Web => "web",
            Platform::Ios => "ios",
        }
    }

    pub fn parse(value: &str) -> Platform {
        if value.eq_ignore_ascii_case("ios") {
            Platform::Ios
        } else {
            Platform::Web
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeatureFlag {
    pub key: String,
    pub web_enabled: bool,
    pub ios_enabled: bool,
    pub admins_bypass: bool,
    pub description: String,
}

impl FeatureFlag {
    pub fn new(key: &str) -> Self {
        Self {
            key: key.to_string(),
            web_enabled: false,
            ios_enabled: false,
            admins_bypass: true,
            description: String::new(),
        }
    }

    pub fn with_flags(
        key: &str,
        web_enabled: bool,
        ios_enabled: bool,
        admins_bypass: bool,
        description: &str,
    ) -> Self {
        Self {
            key: key.to_string(),
            web_enabled,
            ios_enabled,
            admins_bypass,
            description: description.to_string(),
        }
    }

    pub fn enabled_on(&self, platform: Platform) -> bool {
        match platform {
            Platform::Ios => self.ios_enabled,
            Platform::Web => self.web_enabled,
        }
    }
}

/// Default flags: everything off except the admin bypass.
pub fn default_flags() -> BTreeMap<String, FeatureFlag> {
    let mut flags = BTreeMap::new();
    for key in [
        WORKFLOWS,
        TIKTOK_PUBLISHING,
        INSTAGRAM_PUBLISHING,
        DYNAMIC_EDITS,
        CREATOR_AGENT,
        PEBBLE_ONBOARDING,
        LIVE_CLIPPING,
    ] {
        let mut flag = FeatureFlag::new(key);
        if key == TIKTOK_PUBLISHING {
            flag.admins_bypass = false;
        }
        flags.insert(key.to_string(), flag);
    }
    flags
}

static CACHE: OnceLock<FlagCache> = OnceLock::new();

type FlagCache = Mutex<Option<(Instant, BTreeMap<String, FeatureFlag>)>>;

fn cache() -> &'static FlagCache {
    CACHE.get_or_init(|| Mutex::new(None))
}

/// `ios` when the request says it comes from the iOS app, else `web`.
pub fn client_platform(headers: &HeaderMap) -> Platform {
    let value = headers
        .get(CLIENT_HEADER)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if value == "ios" {
        Platform::Ios
    } else {
        Platform::Web
    }
}

pub fn clear_cache() {
    if let Ok(mut guard) = cache().lock() {
        *guard = None;
    }
}

/// Overwrite the cache with a known value. Used by tests and by callers that
/// already read the table in the same request.
pub fn set_cache(flags: BTreeMap<String, FeatureFlag>) {
    if let Ok(mut guard) = cache().lock() {
        *guard = Some((Instant::now(), flags));
    }
}

pub fn evaluate(flag: &FeatureFlag, platform: Platform, is_admin: bool) -> bool {
    flag.enabled_on(platform) || (flag.admins_bypass && is_admin)
}

/// Every flag, from the cache when it's fresh. Unknown keys get their default.
pub async fn load_flags(db: Option<&PgPool>) -> BTreeMap<String, FeatureFlag> {
    if let Ok(guard) = cache().lock() {
        if let Some((stored_at, flags)) = guard.as_ref() {
            if stored_at.elapsed().as_secs_f64() < CACHE_TTL_SECONDS {
                return flags.clone();
            }
        }
    }

    let mut flags = default_flags();
    if let Some(db) = db {
        match read_flags(db).await {
            Ok(read) => flags.extend(read),
            Err(error) => {
                tracing::warn!(%error, "Could not read feature flags, using defaults");
            }
        }
    }

    if let Ok(mut guard) = cache().lock() {
        *guard = Some((Instant::now(), flags.clone()));
    }
    flags
}

async fn read_flags(db: &PgPool) -> Result<BTreeMap<String, FeatureFlag>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT key, web_enabled, ios_enabled, admins_bypass, description FROM feature_flags",
    )
    .fetch_all(db)
    .await?;

    let mut flags = BTreeMap::new();
    for row in rows {
        let key: String = row.get("key");
        let flag = FeatureFlag {
            key: key.clone(),
            web_enabled: row.get::<bool, _>("web_enabled"),
            ios_enabled: row.get::<bool, _>("ios_enabled"),
            admins_bypass: row.get::<bool, _>("admins_bypass"),
            description: row
                .try_get::<Option<String>, _>("description")
                .ok()
                .flatten()
                .unwrap_or_default(),
        };
        flags.insert(key, flag);
    }
    Ok(flags)
}

async fn is_admin(db: Option<&PgPool>, user_id: Option<&str>) -> bool {
    let (Some(db), Some(user_id)) = (db, user_id) else {
        return false;
    };
    match sqlx::query("SELECT is_admin FROM users WHERE id = $1")
        .bind(user_id)
        .fetch_optional(db)
        .await
    {
        Ok(Some(row)) => row.try_get::<bool, _>("is_admin").unwrap_or(false),
        _ => false,
    }
}

/// Is `key` on for this user on this platform? Looks up the user only for the
/// admin bypass.
pub async fn is_enabled(
    db: Option<&PgPool>,
    key: &str,
    platform: Platform,
    user_id: Option<&str>,
) -> bool {
    let flags = load_flags(db).await;
    let fallback;
    let flag = match flags.get(key) {
        Some(flag) => flag,
        None => {
            fallback = default_flags()
                .remove(key)
                .unwrap_or_else(|| FeatureFlag::new(key));
            &fallback
        }
    };
    if flag.enabled_on(platform) {
        return true;
    }
    flag.admins_bypass && is_admin(db, user_id).await
}

/// Every flag as a boolean for this user and platform, for `GET /feature-flags`.
pub async fn evaluated_flags(
    db: Option<&PgPool>,
    platform: Platform,
    user_id: Option<&str>,
) -> BTreeMap<String, bool> {
    let flags = load_flags(db).await;
    let mut admin: Option<bool> = None;
    let mut result = BTreeMap::new();

    for (key, flag) in flags {
        if flag.enabled_on(platform) {
            result.insert(key, true);
            continue;
        }
        if flag.admins_bypass {
            let is_admin = match admin {
                Some(value) => value,
                None => {
                    let value = is_admin(db, user_id).await;
                    admin = Some(value);
                    value
                }
            };
            result.insert(key, evaluate(&flag, platform, is_admin));
        } else {
            result.insert(key, false);
        }
    }
    result
}

/// `rabclip-ios/N` when a request carries the iOS client token, else `web`.
pub fn client_label(user_agent: Option<&str>) -> String {
    let Some(user_agent) = user_agent else {
        return "web".to_string();
    };
    // rabclip-ios/<digits[.digits]>
    let lower = user_agent.to_ascii_lowercase();
    let Some(start) = lower.find("rabclip-ios/") else {
        return "web".to_string();
    };
    let rest = &user_agent[start + "rabclip-ios/".len()..];
    let token: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    let token = token.trim_matches('.');
    if token.is_empty() || token.starts_with('.') || token.ends_with('.') {
        return "web".to_string();
    }
    format!("rabclip-ios/{token}")
}

/// Which client made the request: `api_key`, `mcp`, `ios` or `web`.
pub fn request_client(headers: &HeaderMap) -> &'static str {
    let user_agent = headers
        .get("user-agent")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .trim()
        .to_string();

    if crate::auth::extract_api_key(headers).is_some() {
        return if user_agent.to_ascii_lowercase().starts_with("rabclip-mcp") {
            "mcp"
        } else {
            "api_key"
        };
    }
    if client_platform(headers) == Platform::Ios || client_label(Some(&user_agent)) != "web" {
        return "ios";
    }
    "web"
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{HeaderMap, HeaderName, HeaderValue};

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (key, value) in pairs {
            map.insert(
                HeaderName::from_bytes(key.as_bytes()).unwrap(),
                HeaderValue::from_str(value).unwrap(),
            );
        }
        map
    }

    #[test]
    fn platform_comes_from_the_client_header() {
        for (value, expected) in [
            (None, Platform::Web),
            (Some("ios"), Platform::Ios),
            (Some(" iOS "), Platform::Ios),
            (Some("web"), Platform::Web),
            (Some("android"), Platform::Web),
        ] {
            let map = match value {
                Some(value) => headers(&[(CLIENT_HEADER, value)]),
                None => HeaderMap::new(),
            };
            assert_eq!(client_platform(&map), expected);
        }
    }

    #[test]
    fn evaluate_uses_platform_or_admin_bypass() {
        for (flag, platform, is_admin, expected) in [
            (
                FeatureFlag::with_flags("x", true, false, true, ""),
                Platform::Web,
                false,
                true,
            ),
            (
                FeatureFlag::with_flags("x", true, false, true, ""),
                Platform::Ios,
                false,
                false,
            ),
            (
                FeatureFlag::with_flags("x", false, true, true, ""),
                Platform::Ios,
                false,
                true,
            ),
            (FeatureFlag::new("x"), Platform::Web, true, true),
            (
                FeatureFlag::with_flags("x", false, false, false, ""),
                Platform::Web,
                true,
                false,
            ),
            (FeatureFlag::new("x"), Platform::Ios, false, false),
        ] {
            assert_eq!(evaluate(&flag, platform, is_admin), expected);
        }
    }

    #[test]
    fn defaults_are_closed_with_the_admin_bypass() {
        let flags = default_flags();
        assert_eq!(
            flags.get(WORKFLOWS),
            Some(&FeatureFlag::with_flags(WORKFLOWS, false, false, true, ""))
        );
        assert_eq!(
            flags.get(INSTAGRAM_PUBLISHING),
            Some(&FeatureFlag::with_flags(
                INSTAGRAM_PUBLISHING,
                false,
                false,
                true,
                ""
            ))
        );
        assert!(!flags.get(TIKTOK_PUBLISHING).unwrap().admins_bypass);
    }

    #[test]
    fn ios_client_label_is_recognized() {
        assert_eq!(client_label(None), "web");
        assert_eq!(
            client_label(Some("RabClip rabclip-ios/12")),
            "rabclip-ios/12"
        );
        assert_eq!(
            client_label(Some("rabclip-ios/1.2.3")),
            "rabclip-ios/1.2.3"
        );
        assert_eq!(client_label(Some("rabclip-ios/")), "web");
        assert_eq!(client_label(Some("something else")), "web");
    }

    #[test]
    fn request_client_prefers_api_keys() {
        assert_eq!(request_client(&headers(&[])), "web");
        assert_eq!(
            request_client(&headers(&[("x-rabclip-client", "ios")])),
            "ios"
        );
        assert_eq!(
            request_client(&headers(&[("user-agent", "RabClip rabclip-ios/12")])),
            "ios"
        );
        assert_eq!(
            request_client(&headers(&[("authorization", "Bearer sk_test")])),
            "api_key"
        );
        assert_eq!(
            request_client(&headers(&[
                ("x-api-key", "sk_test"),
                ("user-agent", "python-httpx/0.28")
            ])),
            "api_key"
        );
        assert_eq!(
            request_client(&headers(&[
                ("authorization", "Bearer sk_test"),
                ("user-agent", "rabclip-mcp/0.1.0")
            ])),
            "mcp"
        );
        assert_eq!(
            request_client(&headers(&[("user-agent", "rabclip-mcp/0.1.0")])),
            "web"
        );
    }

    #[test]
    fn cache_can_be_reset() {
        clear_cache();
        let mut flags = default_flags();
        flags.get_mut(WORKFLOWS).unwrap().web_enabled = true;
        set_cache(flags);
        assert!(cache().lock().unwrap().is_some());
        clear_cache();
        assert!(cache().lock().unwrap().is_none());
    }
}
