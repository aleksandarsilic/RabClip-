//! OAuth 2.1 authorization-server helpers for connectors.
//!
//! The provider keeps no state locally: clients, pending authorize requests and
//! codes live in the backend's `/internal/mcp-oauth` API, reached with
//! `MCP_OAUTH_SECRET`.

use std::net::SocketAddr;
use std::time::Duration;

use axum::http::HeaderMap;
use base64::Engine;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::auth::REQUIRED_SCOPE;

pub const INTERNAL_SECRET_HEADER: &str = "x-rabclip-mcp-secret";
pub const REGISTRATION_BODY_LIMIT: usize = 64 * 1024;
pub const RESOURCE_PATHS: &[&str] = &["", "/mcp", "/sse"];
const LOOPBACK_HOSTS: &[&str] = &["localhost", "127.0.0.1", "::1"];

#[derive(Debug, Clone)]
pub struct BackendUnreachable(pub String);

#[derive(Clone)]
pub struct OAuthBackend {
    pub base: String,
    pub secret: String,
    http: reqwest::Client,
}

impl OAuthBackend {
    pub fn new(api_url: &str, secret: &str, timeout: f64) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs_f64(timeout.max(0.001)))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            base: format!("{}/internal/mcp-oauth", api_url.trim_end_matches('/')),
            secret: secret.to_owned(),
            http,
        }
    }

    pub async fn call(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<reqwest::Response, BackendUnreachable> {
        let method = reqwest::Method::from_bytes(method.as_bytes()).unwrap_or(reqwest::Method::GET);
        let mut request = self
            .http
            .request(method, format!("{}{}", self.base, path))
            .header(INTERNAL_SECRET_HEADER, &self.secret);
        if let Some(body) = body {
            request = request.json(body);
        }
        let response = request
            .send()
            .await
            .map_err(|error| BackendUnreachable(error.to_string()))?;
        let status = response.status().as_u16();
        if status >= 500 || status == 401 || status == 403 {
            return Err(BackendUnreachable(format!("backend answered {status}")));
        }
        Ok(response)
    }

    pub async fn error(response: reqwest::Response) -> (String, String) {
        let status = response.status().as_u16();
        let text = response.text().await.unwrap_or_default();
        let parsed: Option<Value> = serde_json::from_str(&text).ok();
        let detail = parsed
            .as_ref()
            .and_then(|value| value.get("detail").cloned().or_else(|| Some(value.clone())));
        if let Some(Value::Object(detail)) = detail {
            let code = detail
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("invalid_request")
                .to_owned();
            let message = detail
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            return (code, message);
        }
        if let Some(Value::String(detail)) = detail {
            return ("invalid_request".to_owned(), detail);
        }
        (
            "invalid_request".to_owned(),
            if text.is_empty() {
                format!("backend answered {status}")
            } else {
                text
            },
        )
    }

    /// Ask the backend's Redis rate limiter. `None` means the backend could not
    /// be reached, so the request is allowed through to fail naturally later.
    pub async fn rate_limit(&self, bucket: &str, caller: &str) -> Option<(bool, u64)> {
        let response = self
            .call(
                "POST",
                "/rate-limit",
                Some(&json!({"bucket": bucket, "caller": caller})),
            )
            .await
            .ok()?;
        if response.status().as_u16() != 200 {
            return None;
        }
        let body: Value = response.json().await.ok()?;
        let allowed = body.get("allowed").and_then(Value::as_bool).unwrap_or(true);
        let retry_after = body.get("retry_after").and_then(Value::as_u64).unwrap_or(0);
        Some((allowed, retry_after))
    }
}

/// https anywhere, plain http only on a loopback host, never a fragment.
pub fn redirect_uri_allowed(uri: &str) -> bool {
    let Ok(parts) = url::Url::parse(uri) else {
        return false;
    };
    if parts.fragment().is_some() || parts.host_str().is_none() {
        return false;
    }
    match parts.scheme() {
        "https" => true,
        "http" => match parts.host() {
            Some(url::Host::Domain(host)) => {
                LOOPBACK_HOSTS.contains(&host.to_ascii_lowercase().as_str())
            }
            Some(url::Host::Ipv4(address)) => address.is_loopback(),
            Some(url::Host::Ipv6(address)) => address.is_loopback(),
            None => false,
        },
        _ => false,
    }
}

pub fn verify_pkce(verifier: &str, challenge: &str) -> bool {
    let digest = Sha256::digest(verifier.as_bytes());
    let encoded = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest);
    encoded == challenge
}

/// The caller's address behind nginx: `X-Real-IP`, else the proxy-added
/// `X-Forwarded-For` entry, else the socket address.
pub fn client_ip(headers: &HeaderMap, socket: Option<SocketAddr>) -> String {
    if let Some(real) = headers
        .get("x-real-ip")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        return real.to_owned();
    }
    if let Some(forwarded) = headers
        .get("x-forwarded-for")
        .and_then(|value| value.to_str().ok())
    {
        if let Some(last) = forwarded
            .split(',')
            .map(str::trim)
            .rfind(|value| !value.is_empty())
        {
            return last.to_owned();
        }
    }
    socket
        .map(|address| address.ip().to_string())
        .unwrap_or_else(|| "unknown".to_owned())
}

pub fn resource_metadata_url(public_url: &str, resource_path: &str) -> String {
    format!(
        "{}/.well-known/oauth-protected-resource{resource_path}",
        public_url.trim_end_matches('/')
    )
}

pub fn authorization_server_metadata(base: &str, docs_url: Option<&str>) -> Value {
    let base = base.trim_end_matches('/');
    let mut metadata = json!({
        "issuer": base,
        "authorization_endpoint": format!("{base}/authorize"),
        "token_endpoint": format!("{base}/token"),
        "registration_endpoint": format!("{base}/register"),
        "scopes_supported": [REQUIRED_SCOPE],
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "token_endpoint_auth_methods_supported": ["none", "client_secret_post", "client_secret_basic"],
        "code_challenge_methods_supported": ["S256"],
    });
    if let Some(docs_url) = docs_url {
        metadata["service_documentation"] = json!(docs_url);
    }
    metadata
}

pub fn protected_resource_metadata(
    base: &str,
    resource_path: &str,
    docs_url: Option<&str>,
) -> Value {
    let base = base.trim_end_matches('/');
    let resource = if resource_path.is_empty() {
        format!("{base}/")
    } else {
        format!("{base}{resource_path}")
    };
    let mut metadata = json!({
        "resource": resource,
        "authorization_servers": [base],
        "scopes_supported": [REQUIRED_SCOPE],
        "resource_name": "RabClip",
    });
    if let Some(docs_url) = docs_url {
        metadata["resource_documentation"] = json!(docs_url);
    }
    metadata
}

#[derive(Clone)]
pub struct OAuthState {
    pub backend: OAuthBackend,
    pub consent_url: String,
}

impl OAuthState {
    pub fn new(api_url: &str, secret: &str, app_url: &str) -> Self {
        Self {
            backend: OAuthBackend::new(api_url, secret, 15.0),
            consent_url: format!("{}/oauth/consent", app_url.trim_end_matches('/')),
        }
    }
}

pub fn registration_redirects(body: &Map<String, Value>) -> Result<Vec<String>, (String, String)> {
    let Some(uris) = body.get("redirect_uris").and_then(Value::as_array) else {
        return Err((
            "invalid_redirect_uri".to_owned(),
            "At least one redirect_uri is required.".to_owned(),
        ));
    };
    if uris.is_empty() {
        return Err((
            "invalid_redirect_uri".to_owned(),
            "At least one redirect_uri is required.".to_owned(),
        ));
    }
    let mut result = Vec::new();
    for uri in uris {
        let Some(uri) = uri.as_str() else {
            return Err((
                "invalid_redirect_uri".to_owned(),
                "At least one redirect_uri is required.".to_owned(),
            ));
        };
        if !redirect_uri_allowed(uri) {
            return Err((
                "invalid_redirect_uri".to_owned(),
                format!("{uri} is not allowed: use https, or http on localhost."),
            ));
        }
        result.push(uri.to_owned());
    }
    Ok(result)
}

/// Add the refresh grant clients often omit, then attach the generated identity
/// and the server's scope.
pub fn prepare_registration(
    mut body: Map<String, Value>,
) -> Result<Map<String, Value>, (String, String)> {
    registration_redirects(&body)?;

    let has_authorization_code = body
        .get("grant_types")
        .and_then(Value::as_array)
        .map(|grants| {
            grants
                .iter()
                .any(|grant| grant.as_str() == Some("authorization_code"))
        })
        .unwrap_or(false);
    let has_refresh = body
        .get("grant_types")
        .and_then(Value::as_array)
        .map(|grants| {
            grants
                .iter()
                .any(|grant| grant.as_str() == Some("refresh_token"))
        })
        .unwrap_or(false);
    if has_authorization_code && !has_refresh {
        if let Some(Value::Array(grants)) = body.get_mut("grant_types") {
            grants.push(json!("refresh_token"));
        }
    }

    body.insert("scope".to_owned(), json!(REQUIRED_SCOPE));
    body.entry("client_id".to_owned())
        .or_insert_with(|| json!(uuid::Uuid::new_v4().simple().to_string()));
    body.entry("client_secret".to_owned())
        .or_insert_with(|| json!(uuid::Uuid::new_v4().simple().to_string()));
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn redirect_uris() {
        for uri in [
            "https://claude.ai/api/mcp/auth_callback",
            "http://localhost:33418/callback",
            "http://127.0.0.1:5000/cb",
            "http://[::1]:8080/cb",
        ] {
            assert!(redirect_uri_allowed(uri), "{uri}");
        }
        for uri in [
            "http://evil.example/cb",
            "ftp://claude.ai/cb",
            "https://claude.ai/cb#frag",
            "javascript:alert(1)",
        ] {
            assert!(!redirect_uri_allowed(uri), "{uri}");
        }
    }

    #[test]
    fn pkce_s256() {
        let verifier = "test-verifier";
        let digest = Sha256::digest(verifier.as_bytes());
        let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest);
        assert!(verify_pkce(verifier, &challenge));
        assert!(!verify_pkce("wrong", &challenge));
    }

    #[test]
    fn caller_address_behind_a_proxy() {
        let mut headers = HeaderMap::new();
        headers.insert("x-real-ip", HeaderValue::from_static("203.0.113.9"));
        assert_eq!(
            client_ip(&headers, Some("172.18.0.1:1".parse().unwrap())),
            "203.0.113.9"
        );

        let mut headers = HeaderMap::new();
        headers.insert(
            "x-forwarded-for",
            HeaderValue::from_static("1.1.1.1, 203.0.113.9"),
        );
        assert_eq!(client_ip(&headers, None), "203.0.113.9");

        assert_eq!(
            client_ip(&HeaderMap::new(), Some("172.18.0.1:1".parse().unwrap())),
            "172.18.0.1"
        );
        assert_eq!(client_ip(&HeaderMap::new(), None), "unknown");
    }

    #[test]
    fn registration_adds_the_refresh_grant_and_scope() {
        let body = json!({
            "client_id": "generated",
            "redirect_uris": ["https://claude.ai/api/mcp/auth_callback"],
            "grant_types": ["authorization_code"],
        });
        let prepared = prepare_registration(body.as_object().unwrap().clone()).unwrap();
        assert_eq!(prepared["scope"], "rabclip");
        assert_eq!(
            prepared["grant_types"],
            json!(["authorization_code", "refresh_token"])
        );
    }

    #[test]
    fn registration_rejects_bad_redirects() {
        for uri in [
            "http://evil.example/cb",
            "ftp://claude.ai/cb",
            "https://claude.ai/cb#frag",
            "javascript:alert(1)",
        ] {
            let body = json!({"redirect_uris": [uri]});
            let error = prepare_registration(body.as_object().unwrap().clone()).unwrap_err();
            assert!(matches!(
                error.0.as_str(),
                "invalid_redirect_uri" | "invalid_client_metadata"
            ));
        }
        let body = json!({"redirect_uris": []});
        assert!(prepare_registration(body.as_object().unwrap().clone()).is_err());
    }

    #[test]
    fn discovery_documents() {
        let metadata =
            authorization_server_metadata("https://mcp.example", Some("https://docs.example"));
        assert_eq!(metadata["issuer"], "https://mcp.example");
        assert_eq!(
            metadata["authorization_endpoint"],
            "https://mcp.example/authorize"
        );
        assert_eq!(metadata["token_endpoint"], "https://mcp.example/token");
        assert_eq!(
            metadata["registration_endpoint"],
            "https://mcp.example/register"
        );
        assert_eq!(
            metadata["code_challenge_methods_supported"],
            json!(["S256"])
        );
        assert_eq!(metadata["scopes_supported"], json!(["rabclip"]));
        assert!(metadata.get("revocation_endpoint").is_none());

        for (path, resource) in [
            ("", "https://mcp.example/"),
            ("/mcp", "https://mcp.example/mcp"),
            ("/sse", "https://mcp.example/sse"),
        ] {
            let document = protected_resource_metadata("https://mcp.example", path, None);
            assert_eq!(document["resource"], resource);
            assert_eq!(
                document["authorization_servers"],
                json!(["https://mcp.example"])
            );
            assert_eq!(document["scopes_supported"], json!(["rabclip"]));
        }
    }
}
