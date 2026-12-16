//! Bearer authentication for the hosted MCP server.
//!
//! Every HTTP transport runs behind the same API-key check, so a request is
//! accepted or refused the same way whichever endpoint it reaches. Refusals come
//! back as JSON that says what was wrong and how to fix the client config.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::client::USER_AGENT_VALUE;

pub const REQUIRED_SCOPE: &str = "rabclip";

const PLACEHOLDER_KEYS: &[&str] = &[
    "sk_your_rabclip_api_key",
    "sk_your_key_here",
    "sk_your_api_key",
    "sk_...",
    "sk_…",
];

const CACHE_LIMIT: usize = 10_000;

#[derive(Debug, Clone)]
pub struct BackendUnavailable(pub String);

#[derive(Debug, Clone)]
pub struct AccessToken {
    pub token: String,
    pub client_id: String,
    pub scopes: Vec<String>,
    pub expires_at: Option<i64>,
}

impl AccessToken {
    pub fn fingerprint(token: &str) -> String {
        let digest = Sha256::digest(token.as_bytes());
        hex::encode(digest)[..16].to_owned()
    }
}

pub fn is_placeholder_key(token: &str) -> bool {
    let value = token.trim().to_lowercase();
    if PLACEHOLDER_KEYS.contains(&value.as_str()) || value.starts_with("sk_your") {
        return true;
    }
    let rest = value.strip_prefix("sk_").unwrap_or("");
    rest.chars().count() >= 3 && rest.chars().all(|ch| ch == 'x' || ch == '.')
}

fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|value| value.to_str().ok())
}

/// Return the API key from `Authorization: Bearer` or `x-api-key`.
///
/// A doubled `Bearer Bearer sk_...` is accepted.
pub fn extract_token(headers: &HeaderMap) -> Option<String> {
    let authorization = header_str(headers, "authorization").unwrap_or("").trim();
    if !authorization.is_empty() {
        let mut value = authorization.to_owned();
        while value
            .get(..7)
            .map(|prefix| prefix.eq_ignore_ascii_case("bearer "))
            .unwrap_or(false)
        {
            value = value[7..].trim().to_owned();
        }
        if value != authorization && !value.is_empty() {
            return Some(value);
        }
    }
    let api_key = header_str(headers, "x-api-key").unwrap_or("").trim();
    if api_key.is_empty() {
        None
    } else {
        Some(api_key.to_owned())
    }
}

#[derive(Clone)]
pub struct RabClipApiKeyVerifier {
    api_url: String,
    timeout: f64,
    cache: std::sync::Arc<Mutex<HashMap<String, (Instant, bool)>>>,
    http: reqwest::Client,
}

impl RabClipApiKeyVerifier {
    pub fn new(api_url: &str, timeout: f64) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs_f64(timeout.max(0.001)))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            api_url: api_url.trim_end_matches('/').to_owned(),
            timeout,
            cache: std::sync::Arc::new(Mutex::new(HashMap::new())),
            http,
        }
    }

    pub async fn verify_token(
        &self,
        token: &str,
    ) -> Result<Option<AccessToken>, BackendUnavailable> {
        let raw_token = token.trim();
        if !raw_token.starts_with("sk_") || is_placeholder_key(raw_token) {
            return Ok(None);
        }

        let token_hash = hex::encode(Sha256::digest(raw_token.as_bytes()));
        let now = Instant::now();
        {
            let cache = self
                .cache
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            if let Some((expires, valid)) = cache.get(&token_hash) {
                if *expires > now {
                    return Ok(if *valid {
                        Some(self.access_token(raw_token))
                    } else {
                        None
                    });
                }
            }
        }

        let valid = self.is_valid_key(raw_token).await?;
        let ttl = if valid { 60 } else { 10 };
        {
            let mut cache = self
                .cache
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            if cache.len() >= CACHE_LIMIT {
                cache.retain(|_, (expires, _)| *expires > now);
                if cache.len() >= CACHE_LIMIT {
                    cache.clear();
                }
            }
            cache.insert(token_hash, (now + Duration::from_secs(ttl), valid));
        }
        Ok(if valid {
            Some(self.access_token(raw_token))
        } else {
            None
        })
    }

    async fn is_valid_key(&self, token: &str) -> Result<bool, BackendUnavailable> {
        let url = format!("{}/tasks/billing/summary", self.api_url);
        let response = self
            .http
            .get(url)
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .header(header::USER_AGENT, USER_AGENT_VALUE)
            .send()
            .await
            .map_err(|_| BackendUnavailable("RabClip API unreachable".to_owned()))?;

        let status = response.status().as_u16();
        if status >= 500 {
            return Err(BackendUnavailable(format!(
                "RabClip API answered {status}"
            )));
        }
        Ok(status < 400)
    }

    fn access_token(&self, token: &str) -> AccessToken {
        AccessToken {
            token: token.to_owned(),
            client_id: format!("rabclip-api-key-{}", AccessToken::fingerprint(token)),
            scopes: vec![REQUIRED_SCOPE.to_owned()],
            expires_at: None,
        }
    }

    pub fn timeout(&self) -> f64 {
        self.timeout
    }
}

#[derive(Clone)]
pub struct AuthHelp {
    pub public_url: String,
    pub app_url: String,
    pub oauth: bool,
}

impl AuthHelp {
    pub const DOCS_URL: &'static str =
        "https://github.com/FujiwaraChoki/rabclip/blob/main/mcp/README.md";

    pub fn new(public_url: &str, app_url: &str, oauth: bool) -> Self {
        Self {
            public_url: public_url.trim_end_matches('/').to_owned(),
            app_url: app_url.trim_end_matches('/').to_owned(),
            oauth,
        }
    }

    pub fn endpoint(&self) -> String {
        format!("{}/mcp", self.public_url)
    }

    pub fn sse_endpoint(&self) -> String {
        format!("{}/sse", self.public_url)
    }

    pub fn keys_url(&self) -> String {
        format!("{}/settings/api-keys", self.app_url)
    }

    pub fn upgrade_url(&self) -> String {
        format!("{}/settings#plan", self.app_url)
    }

    pub fn setup(&self) -> Value {
        let mut setup = json!({
            "url": self.endpoint(),
            "header": "Authorization: Bearer sk_...",
            "claude_code": format!(
                "claude mcp add --transport http rabclip {} --header \"Authorization: Bearer sk_...\"",
                self.endpoint()
            ),
            "json": {
                "mcpServers": {
                    "rabclip": {
                        "url": self.endpoint(),
                        "headers": {"Authorization": "Bearer sk_..."}
                    }
                }
            },
            "legacy_sse_url": self.sse_endpoint(),
            "note": "Put only the URL in the URL field and the key in the Authorization header. Replace sk_... with your own key.",
            "docs": Self::DOCS_URL,
        });
        if self.oauth {
            setup["connectors"] = json!(format!(
                "In claude.ai, ChatGPT or another app with custom connectors, add {} and sign in with your RabClip account. No key needed.",
                self.endpoint()
            ));
        }
        setup
    }
}

/// Return `(error, human message)` for a request that was not authenticated.
pub fn auth_failure(headers: &HeaderMap, help: &AuthHelp) -> (String, String) {
    let token = extract_token(headers);
    let Some(token) = token else {
        let raw = header_str(headers, "authorization").unwrap_or("").trim();
        if !raw.is_empty() {
            return (
                "invalid_request".to_owned(),
                format!(
                    "The Authorization header must be 'Bearer ' followed by your RabClip API key, e.g. 'Authorization: Bearer sk_...'. Create a key at {}.",
                    help.keys_url()
                ),
            );
        }
        return (
            "invalid_token".to_owned(),
            format!(
                "Missing RabClip API key. Create one at {} and send it as 'Authorization: Bearer sk_...'.",
                help.keys_url()
            ),
        );
    };

    if is_placeholder_key(&token) {
        let shown: String = token.chars().take(40).collect();
        return (
            "invalid_token".to_owned(),
            format!(
                "'{shown}' is the placeholder from the setup instructions, not a real key. Create your own key at {} and put it in place of the placeholder.",
                help.keys_url()
            ),
        );
    }
    if !token.starts_with("sk_") {
        return (
            "invalid_token".to_owned(),
            format!(
                "That is not a RabClip API key (keys start with 'sk_'). Create one at {}.",
                help.keys_url()
            ),
        );
    }
    (
        "invalid_token".to_owned(),
        format!(
            "This RabClip API key is invalid or was revoked. Create a new one at {}.",
            help.keys_url()
        ),
    )
}

pub fn unauthorized_response(
    headers: &HeaderMap,
    help: &AuthHelp,
    resource_metadata: Option<&str>,
) -> Response {
    let (error, message) = auth_failure(headers, help);
    let body = json!({
        "error": error,
        "error_description": message,
        "create_key_url": help.keys_url(),
        "setup": help.setup(),
    });
    let description = message.replace('"', "'");
    let mut challenge = format!(
        "Bearer realm=\"rabclip\", error=\"{error}\", error_description=\"{description}\""
    );
    if let Some(resource_metadata) = resource_metadata {
        challenge.push_str(&format!(", resource_metadata=\"{resource_metadata}\""));
    }
    (
        StatusCode::UNAUTHORIZED,
        [(header::WWW_AUTHENTICATE, challenge)],
        Json(body),
    )
        .into_response()
}

pub fn backend_unavailable_response() -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        [("Retry-After", "30")],
        Json(json!({
            "error": "temporarily_unavailable",
            "error_description": "Could not check your API key with RabClip right now. Try again in a minute.",
        })),
    )
        .into_response()
}

/// Check a request's API key. `Ok(None)` means authentication is disabled.
pub async fn authenticate(
    headers: &HeaderMap,
    verifier: Option<&RabClipApiKeyVerifier>,
    help: &AuthHelp,
    resource_metadata: Option<&str>,
) -> Result<Option<AccessToken>, Response> {
    let Some(verifier) = verifier else {
        return Ok(None);
    };
    let Some(token) = extract_token(headers) else {
        return Err(unauthorized_response(headers, help, resource_metadata));
    };
    match verifier.verify_token(&token).await {
        Ok(Some(access)) => Ok(Some(access)),
        Ok(None) => Err(unauthorized_response(headers, help, resource_metadata)),
        Err(_) => Err(backend_unavailable_response()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn headers(values: &[(&str, &str)]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for (name, value) in values {
            headers.insert(
                name.parse::<header::HeaderName>().unwrap(),
                HeaderValue::from_str(value).unwrap(),
            );
        }
        headers
    }

    #[test]
    fn placeholder_detection() {
        for token in [
            "sk_your_rabclip_api_key",
            "sk_your_key_here",
            "sk_xxxxxxxxxxxxxxxxxxxx",
            "sk_...",
        ] {
            assert!(is_placeholder_key(token), "{token}");
        }
        for token in ["sk_live_abc123", "sk_1a2b3c"] {
            assert!(!is_placeholder_key(token), "{token}");
        }
    }

    #[test]
    fn token_spellings() {
        assert_eq!(
            extract_token(&headers(&[("authorization", "Bearer sk_live_key")])),
            Some("sk_live_key".to_owned())
        );
        assert_eq!(
            extract_token(&headers(&[("authorization", "Bearer Bearer sk_live_key")])),
            Some("sk_live_key".to_owned())
        );
        assert_eq!(
            extract_token(&headers(&[("x-api-key", "sk_live_key")])),
            Some("sk_live_key".to_owned())
        );
        assert_eq!(
            extract_token(&headers(&[("authorization", "sk_live_key")])),
            None
        );
        assert_eq!(extract_token(&headers(&[])), None);
    }

    #[test]
    fn auth_failure_explains_each_case() {
        let help = AuthHelp::new("https://mcp.example", "https://app.example", false);
        let (error, message) = auth_failure(&headers(&[]), &help);
        assert_eq!(error, "invalid_token");
        assert!(message.contains("Missing RabClip API key"));
        assert!(message.contains("https://app.example/settings/api-keys"));

        let (error, message) = auth_failure(&headers(&[("authorization", "sk_nope")]), &help);
        assert_eq!(error, "invalid_request");
        assert!(message.contains("Bearer"));

        let (error, message) = auth_failure(
            &headers(&[("authorization", "Bearer invalid-format")]),
            &help,
        );
        assert_eq!(error, "invalid_token");
        assert!(message.contains("not a RabClip API key"));

        let (error, message) = auth_failure(
            &headers(&[("authorization", "Bearer sk_your_rabclip_api_key")]),
            &help,
        );
        assert_eq!(error, "invalid_token");
        assert!(message.contains("placeholder"));

        let (error, message) =
            auth_failure(&headers(&[("authorization", "Bearer sk_rejected")]), &help);
        assert_eq!(error, "invalid_token");
        assert!(message.contains("invalid or was revoked"));
    }

    #[test]
    fn setup_contains_copy_paste_config() {
        let help = AuthHelp::new("https://mcp.example/", "https://app.example/", true);
        let setup = help.setup();
        assert_eq!(setup["url"], "https://mcp.example/mcp");
        assert_eq!(setup["legacy_sse_url"], "https://mcp.example/sse");
        assert!(setup["claude_code"]
            .as_str()
            .unwrap()
            .contains("claude mcp add --transport http rabclip"));
        assert!(setup["connectors"].as_str().unwrap().contains("sign in"));
    }
}
