//! Thin async HTTP client for the RabClip backend API.
//!
//! Authentication is resolved from [`crate::config::Settings`] and supports three
//! modes, tried in priority order:
//!
//! 1. `api_key`         -> `Authorization: Bearer <key>` (recommended).
//! 2. `signed_headers`  -> the frontend's HMAC scheme.
//! 3. `unsigned_user_id` -> a bare `x-rabclip-user-id` header.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hmac::{Hmac, Mac};
use reqwest::header::{HeaderMap, HeaderValue, ACCEPT, USER_AGENT};
use reqwest::{Method, StatusCode};
use serde_json::{json, Map, Value};
use sha2::Sha256;
use url::Url;

use crate::config::{Settings, DEFAULT_APP_URL};

/// Lets the backend tell MCP traffic apart from other API-key clients in its
/// product analytics.
pub const USER_AGENT_VALUE: &str = concat!("rabclip-mcp/", env!("CARGO_PKG_VERSION"));

#[derive(Debug, Clone, thiserror::Error)]
pub enum ClientError {
    #[error("{0}")]
    AuthNotConfigured(String),
    #[error("{0}")]
    Message(String),
}

impl ClientError {
    pub fn message(value: impl Into<String>) -> Self {
        Self::Message(value.into())
    }
}

fn signed_headers(user_id: &str, secret: &str) -> Vec<(String, String)> {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        .to_string();
    let payload = format!("{user_id}:{timestamp}");
    let mut mac =
        Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC accepts keys of any size");
    mac.update(payload.as_bytes());
    let signature = hex::encode(mac.finalize().into_bytes());
    vec![
        ("x-rabclip-user-id".to_owned(), user_id.to_owned()),
        ("x-rabclip-ts".to_owned(), timestamp),
        ("x-rabclip-signature".to_owned(), signature),
    ]
}

fn origin(url: &Url) -> (&str, Option<&str>, Option<u16>) {
    (url.scheme(), url.host_str(), url.port_or_known_default())
}

fn same_origin(left: &Url, right: &Url) -> bool {
    origin(left) == origin(right)
}

fn expand_user(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/").or_else(|| path.strip_prefix('~')) {
        if let Ok(home) = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")) {
            if rest.is_empty() {
                return PathBuf::from(home);
            }
            return PathBuf::from(home).join(rest.trim_start_matches(['/', '\\']));
        }
    }
    PathBuf::from(path)
}

#[derive(Clone)]
pub struct RabClipClient {
    pub settings: Settings,
    token: Option<String>,
    http: reqwest::Client,
    download_http: reqwest::Client,
}

impl RabClipClient {
    pub fn new(settings: Settings) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs_f64(settings.timeout.max(0.001)))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        let download_http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            settings,
            token: None,
            http,
            download_http,
        }
    }

    /// A client that authenticates with a per-request bearer token (OAuth or
    /// the HTTP transport's API key) instead of the static environment.
    pub fn with_token(settings: Settings, token: impl Into<String>) -> Self {
        let mut client = Self::new(settings);
        client.token = Some(token.into());
        client
    }

    pub fn http(&self) -> &reqwest::Client {
        &self.http
    }

    pub fn has_token(&self) -> bool {
        self.token.is_some()
    }

    fn auth_headers(&self) -> Vec<(String, String)> {
        if let Some(token) = &self.token {
            return vec![("Authorization".to_owned(), format!("Bearer {token}"))];
        }
        match self.settings.auth_mode() {
            "api_key" => vec![(
                "Authorization".to_owned(),
                format!(
                    "Bearer {}",
                    self.settings.api_key.as_deref().unwrap_or_default()
                ),
            )],
            "signed_headers" => signed_headers(
                self.settings.user_id.as_deref().unwrap_or_default(),
                self.settings.auth_secret.as_deref().unwrap_or_default(),
            ),
            "unsigned_user_id" => vec![(
                "x-rabclip-user-id".to_owned(),
                self.settings.user_id.clone().unwrap_or_default(),
            )],
            _ => Vec::new(),
        }
    }

    fn require_auth(&self) -> Result<(), ClientError> {
        if self.token.is_some() || self.settings.is_authenticated() {
            return Ok(());
        }
        Err(ClientError::AuthNotConfigured(
            "No credentials configured. Set RABCLIP_API_KEY to a key created in your \
             RabClip account (Settings -> API Keys). For a self-hosted backend you may \
             instead set RABCLIP_USER_ID (+ RABCLIP_AUTH_SECRET if signing is enforced)."
                .to_owned(),
        ))
    }

    /// Make a JSON request and return the decoded body.
    pub async fn request(
        &self,
        method: &str,
        path: &str,
        params: Option<&[(String, String)]>,
        body: Option<&Value>,
        authenticated: bool,
    ) -> Result<Value, ClientError> {
        if authenticated {
            self.require_auth()?;
        }

        let mut headers = HeaderMap::new();
        headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
        headers.insert(USER_AGENT, HeaderValue::from_static(USER_AGENT_VALUE));
        if authenticated {
            for (name, value) in self.auth_headers() {
                if let (Ok(name), Ok(value)) = (
                    name.parse::<reqwest::header::HeaderName>(),
                    HeaderValue::from_str(&value),
                ) {
                    headers.insert(name, value);
                }
            }
        }

        let url = format!("{}{}", self.settings.api_url, path);
        let method = Method::from_bytes(method.as_bytes()).unwrap_or(Method::GET);
        let mut request = self.http.request(method, &url).headers(headers);
        if let Some(params) = params {
            request = request.query(params);
        }
        if let Some(body) = body {
            request = request.json(body);
        }

        let response = match request.send().await {
            Ok(response) => response,
            Err(error) if error.is_timeout() => {
                return Err(ClientError::message(format!(
                    "Request to {path} timed out after {}s.",
                    format_timeout(self.settings.timeout)
                )));
            }
            Err(error) => {
                return Err(ClientError::message(format!(
                    "Could not reach RabClip at {url}: {error}"
                )));
            }
        };

        self.parse_response(response, path).await
    }

    async fn parse_response(
        &self,
        response: reqwest::Response,
        path: &str,
    ) -> Result<Value, ClientError> {
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        if status.as_u16() >= 400 {
            return Err(ClientError::message(error_message(
                status.as_u16(),
                &text,
                path,
                &self.settings.app_url,
            )));
        }
        if text.is_empty() {
            return Ok(json!({}));
        }
        Ok(serde_json::from_str(&text).unwrap_or_else(|_| json!({ "raw": text })))
    }

    /// Stream a binary file (a clip) to `destination_dir` and return its path.
    pub async fn download(
        &self,
        path: &str,
        destination_dir: &str,
        filename: &str,
        params: Option<&[(String, String)]>,
    ) -> Result<Value, ClientError> {
        self.require_auth()?;

        let dest_dir = expand_user(destination_dir);
        tokio::fs::create_dir_all(&dest_dir)
            .await
            .map_err(|error| {
                ClientError::message(format!(
                    "Could not create download directory {}: {error}",
                    dest_dir.display()
                ))
            })?;
        let dest_path = dest_dir.join(filename);
        let temporary = dest_dir.join(format!(
            ".{}.{}.part",
            dest_path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| "download".to_owned()),
            uuid::Uuid::new_v4().simple()
        ));

        let backend_url = Url::parse(&self.settings.api_url).ok();
        let result = self
            .download_inner(path, &dest_path, &temporary, params, backend_url)
            .await;
        let _ = tokio::fs::remove_file(&temporary).await;

        let bytes_written = result?;
        let absolute = std::fs::canonicalize(&dest_path).unwrap_or(dest_path);
        Ok(json!({
            "path": absolute.to_string_lossy(),
            "filename": filename,
            "bytes": bytes_written,
        }))
    }

    async fn download_inner(
        &self,
        path: &str,
        dest_path: &Path,
        temporary: &Path,
        params: Option<&[(String, String)]>,
        backend_url: Option<Url>,
    ) -> Result<u64, ClientError> {
        let mut download_url = format!("{}{}", self.settings.api_url, path);
        let mut headers = self.auth_headers();
        headers.push(("User-Agent".to_owned(), USER_AGENT_VALUE.to_owned()));
        let mut query = params.map(|values| values.to_vec());
        let mut bytes_written: u64 = 0;

        for _ in 0..6 {
            let mut request = self.download_http.get(&download_url).headers(
                headers
                    .iter()
                    .filter_map(|(name, value)| {
                        Some((
                            name.parse::<reqwest::header::HeaderName>().ok()?,
                            HeaderValue::from_str(value).ok()?,
                        ))
                    })
                    .collect::<HeaderMap>(),
            );
            if let Some(query) = &query {
                request = request.query(query);
            }

            let response = match request.send().await {
                Ok(response) => response,
                Err(_) => {
                    return Err(ClientError::message(format!(
                        "Download from {path} failed (reqwest::Error)."
                    )));
                }
            };
            let status = response.status();

            if status.is_redirection() {
                let location = response
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|value| value.to_str().ok())
                    .map(str::to_owned);
                let Some(location) = location else {
                    return Err(ClientError::message(
                        "Download redirect has no destination.".to_owned(),
                    ));
                };
                let base = Url::parse(&download_url).map_err(|_| {
                    ClientError::message("Download redirect has no destination.".to_owned())
                })?;
                let target = base.join(&location).map_err(|_| {
                    ClientError::message("Download redirect has no destination.".to_owned())
                })?;
                if target.scheme() != "http" && target.scheme() != "https" {
                    return Err(ClientError::message(
                        "Download redirect must use HTTPS for external storage.".to_owned(),
                    ));
                }
                let same_backend = backend_url
                    .as_ref()
                    .map(|backend| same_origin(backend, &target))
                    .unwrap_or(false);
                if !same_backend && target.scheme() != "https" {
                    return Err(ClientError::message(
                        "Download redirect must use HTTPS for external storage.".to_owned(),
                    ));
                }
                download_url = target.to_string();
                // HTTP clients do not automatically strip custom HMAC headers on
                // a cross-origin redirect. Send no backend credentials to
                // storage; the URL carries its own grant.
                headers = if same_backend {
                    let mut headers = self.auth_headers();
                    headers.push(("User-Agent".to_owned(), USER_AGENT_VALUE.to_owned()));
                    headers
                } else {
                    Vec::new()
                };
                query = None;
                continue;
            }

            if status != StatusCode::OK && status != StatusCode::PARTIAL_CONTENT {
                let same_backend = backend_url
                    .as_ref()
                    .and_then(|backend| {
                        Url::parse(&download_url)
                            .ok()
                            .map(|url| same_origin(backend, &url))
                    })
                    .unwrap_or(false);
                if !same_backend {
                    return Err(ClientError::message(format!(
                        "Storage download failed ({}). Please retry.",
                        status.as_u16()
                    )));
                }
                let body = response.text().await.unwrap_or_default();
                return Err(ClientError::message(error_message(
                    status.as_u16(),
                    &body,
                    path,
                    &self.settings.app_url,
                )));
            }

            let mut response = response;
            let mut file = tokio::fs::File::create(temporary).await.map_err(|error| {
                ClientError::message(format!("Could not write download: {error}"))
            })?;
            use tokio::io::AsyncWriteExt;
            while let Some(chunk) = response.chunk().await.map_err(|_| {
                ClientError::message(format!("Download from {path} failed (reqwest::Error)."))
            })? {
                file.write_all(&chunk).await.map_err(|error| {
                    ClientError::message(format!("Could not write download: {error}"))
                })?;
                bytes_written += chunk.len() as u64;
            }
            file.flush().await.map_err(|error| {
                ClientError::message(format!("Could not write download: {error}"))
            })?;
            drop(file);
            tokio::fs::rename(temporary, dest_path)
                .await
                .map_err(|error| {
                    ClientError::message(format!("Could not save download: {error}"))
                })?;
            return Ok(bytes_written);
        }

        Err(ClientError::message(
            "Download redirected too many times.".to_owned(),
        ))
    }
}

fn format_timeout(timeout: f64) -> String {
    if timeout.fract() == 0.0 {
        format!("{}", timeout as i64)
    } else {
        format!("{timeout}")
    }
}

fn value_text(value: &Value) -> String {
    match value {
        Value::String(value) => value.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn value_truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(Value::Number(value)) => value.as_f64().map(|v| v != 0.0).unwrap_or(false),
        Some(Value::String(value)) => !value.is_empty(),
        Some(Value::Array(value)) => !value.is_empty(),
        Some(Value::Object(value)) => !value.is_empty(),
    }
}

fn plan_message(detail: &Map<String, Value>, app_url: &str) -> String {
    let upgrade_url = format!("{}/settings#plan", app_url.trim_end_matches('/'));
    let billing = detail
        .get("billing")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let reason = {
        let detail_message = detail.get("message").map(value_text).unwrap_or_default();
        let billing_reason = billing.get("reason").map(value_text).unwrap_or_default();
        let value = if detail_message.trim().is_empty() {
            billing_reason
        } else {
            detail_message
        };
        value.trim().to_owned()
    };
    let remaining_is_zero = match billing.get("remaining_minutes") {
        None | Some(Value::Null) => true,
        Some(Value::Bool(value)) => !*value,
        Some(Value::Number(number)) => number.as_f64() == Some(0.0),
        _ => false,
    };
    let no_plan = !value_truthy(billing.get("minute_limit"))
        && remaining_is_zero
        && (billing
            .get("plan")
            .map(value_text)
            .unwrap_or_else(|| "free".to_owned())
            .to_lowercase()
            == "free"
            || reason.starts_with("Choose a paid plan"));

    if no_plan {
        return format!(
            "This RabClip account has no paid plan, and making clips needs one \
             (Pro or Creator). Choose a plan at {upgrade_url}, then try again. \
             Nothing was charged and no task was created."
        );
    }

    let mut parts = vec![if reason.is_empty() {
        "This account has no video minutes left for this video.".to_owned()
    } else {
        reason
    }];
    if let (Some(limit), Some(usage)) = (
        billing.get("minute_limit").filter(|value| !value.is_null()),
        billing
            .get("usage_minutes")
            .filter(|value| !value.is_null()),
    ) {
        parts.push(format!(
            "Used {} of {} minutes this month.",
            value_text(usage),
            value_text(limit)
        ));
    }
    if let Some(period_end) = billing.get("period_end").filter(|value| !value.is_null()) {
        parts.push(format!("Minutes reset at {}.", value_text(period_end)));
    }
    parts.push(format!(
        "Upgrade or check your plan at {upgrade_url}. No minutes were used."
    ));
    parts.join(" ")
}

/// Turn a backend error response into an actionable message.
pub fn error_message(status: u16, body: &str, path: &str, app_url: &str) -> String {
    let parsed: Option<Value> = serde_json::from_str(body).ok();
    let detail = match parsed {
        Some(Value::Object(object)) => object
            .get("detail")
            .cloned()
            .unwrap_or(Value::Object(object)),
        Some(value) => value,
        None => Value::String(body.to_owned()),
    };
    let code = detail
        .get("code")
        .and_then(Value::as_str)
        .map(str::to_owned);

    if status == 402 || code.as_deref() == Some("SUBSCRIPTION_REQUIRED") {
        let object = detail.as_object().cloned().unwrap_or_else(|| {
            Map::from_iter([("message".to_owned(), Value::String(value_text(&detail)))])
        });
        return plan_message(&object, app_url);
    }

    let detail = if let Some(message) = detail.get("message").and_then(Value::as_str) {
        match &code {
            Some(code) => format!("{message} ({code})"),
            None => message.to_owned(),
        }
    } else {
        value_text(&detail)
    };

    let app_url = app_url.trim_end_matches('/');
    match status {
        401 => format!(
            "Authentication failed (401). Check your RabClip API key is valid and not \
             revoked; create a new one at {app_url}/settings/api-keys. Backend said: {detail}"
        ),
        403 => {
            if detail.to_lowercase().contains("paid plan") {
                format!("{detail}. Choose a plan at {app_url}/settings#plan.")
            } else {
                format!("Permission denied (403): {detail}")
            }
        }
        404 => format!("Not found (404) for {path}: {detail}"),
        429 => "Rate limited (429). Wait a moment and try again.".to_owned(),
        _ => format!("RabClip API error ({status}) for {path}: {detail}"),
    }
}

pub fn default_app_url() -> &'static str {
    DEFAULT_APP_URL
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn body(detail: Value) -> String {
        json!({ "detail": detail }).to_string()
    }

    const APP: &str = "https://www.rabclip.test";

    fn free_402() -> Value {
        json!({
            "code": "SUBSCRIPTION_REQUIRED",
            "message": "Choose a paid plan to process videos.",
            "billing": {"plan": "free", "minute_limit": 0, "remaining_minutes": 0, "reason": "Choose a paid plan to process videos."}
        })
    }

    #[test]
    fn free_account_gets_the_upgrade_link() {
        let message = error_message(402, &body(free_402()), "/tasks/", APP);
        assert!(message.contains("no paid plan"));
        assert!(message.contains(&format!("{APP}/settings#plan")));
        assert!(!message.contains("billing"));
    }

    #[test]
    fn lapsed_subscription_counts_as_no_plan() {
        let mut detail = free_402();
        detail["billing"]["plan"] = json!("pro");
        assert!(error_message(402, &body(detail), "/tasks/", APP).contains("no paid plan"));
    }

    #[test]
    fn out_of_minutes_says_how_many_and_when_they_reset() {
        let detail = json!({
            "code": "SUBSCRIPTION_REQUIRED",
            "message": "You've used this month's video minutes.",
            "billing": {"plan": "pro", "minute_limit": 600, "usage_minutes": 600, "remaining_minutes": 0,
                        "period_end": "2026-12-01T00:00:00+00:00"}
        });
        let message = error_message(402, &body(detail), "/tasks/", APP);
        assert!(message.starts_with("You've used this month's video minutes."));
        assert!(message.contains("Used 600 of 600 minutes"));
        assert!(message.contains("2026-12-01"));
        assert!(message.contains(&format!("{APP}/settings#plan")));
    }

    #[test]
    fn video_longer_than_remaining_minutes_keeps_the_backend_reason() {
        let detail = json!({
            "code": "SUBSCRIPTION_REQUIRED",
            "message": "This video is 42 minutes long and you have 10 minutes left this month.",
            "billing": {"plan": "pro", "minute_limit": 600, "usage_minutes": 590, "remaining_minutes": 10}
        });
        let message = error_message(402, &body(detail), "/tasks/", APP);
        assert!(message.contains("42 minutes long"));
        assert!(!message.contains("no paid plan"));
    }

    #[test]
    fn structured_errors_show_their_message() {
        let detail = json!({"code": "WORKFLOW_NOT_AVAILABLE", "message": "Workflows aren't available on your account yet."});
        assert_eq!(
            error_message(403, &body(detail), "/tasks/", APP),
            "Permission denied (403): Workflows aren't available on your account yet. (WORKFLOW_NOT_AVAILABLE)"
        );
        let too_long = json!({"code": "VIDEO_TOO_LONG", "message": "This video is too long."});
        assert!(error_message(422, &body(too_long), "/tasks/", APP)
            .contains("This video is too long. (VIDEO_TOO_LONG)"));
    }

    #[test]
    fn paid_only_403_links_to_plans() {
        let message = error_message(
            403,
            &body(json!(
                "Custom font uploads are available for paid plans only"
            )),
            "/fonts/upload",
            APP,
        );
        assert!(message.contains(&format!("{APP}/settings#plan")));
    }
}
