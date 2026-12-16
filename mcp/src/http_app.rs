//! The hosted MCP server's HTTP app: Streamable HTTP and legacy SSE in one process.
//!
//! Routes:
//!
//! * `/mcp`        Streamable HTTP.
//! * `/sse`        Legacy HTTP+SSE stream plus `/messages/` for its posts.
//! * `/`           The same routing as `/sse`; a plain GET returns a help page.
//! * `/health`     Liveness.

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode, Uri};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post};
use axum::{Json, Router};
use serde_json::{json, Value};
use tokio::sync::broadcast;

use crate::auth::{authenticate, AuthHelp, RabClipApiKeyVerifier};
use crate::config::Settings;
use crate::oauth::{
    authorization_server_metadata, client_ip, prepare_registration, protected_resource_metadata,
    redirect_uri_allowed, resource_metadata_url, verify_pkce, OAuthState, REGISTRATION_BODY_LIMIT,
};
use crate::protocol;

#[derive(Clone)]
pub struct AppState {
    pub settings: Arc<Settings>,
    pub verifier: Option<Arc<RabClipApiKeyVerifier>>,
    pub help: AuthHelp,
    pub oauth: Option<Arc<OAuthState>>,
    pub legacy: Arc<LegacySessions>,
}

#[derive(Default)]
pub struct LegacySessions {
    map: Mutex<HashMap<String, broadcast::Sender<String>>>,
}

impl LegacySessions {
    fn create(&self, id: &str, sender: broadcast::Sender<String>) {
        self.map
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .insert(id.to_owned(), sender);
    }

    fn get(&self, id: &str) -> Option<broadcast::Sender<String>> {
        self.map
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .get(id)
            .cloned()
    }

    fn remove(&self, id: &str) {
        self.map
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .remove(id);
    }
}

struct SessionGuard {
    sessions: Arc<LegacySessions>,
    id: String,
}

impl Drop for SessionGuard {
    fn drop(&mut self) {
        self.sessions.remove(&self.id);
    }
}

fn json_response(status: StatusCode, body: Value) -> Response {
    (status, Json(body)).into_response()
}

fn method_not_allowed(state: &AppState) -> Response {
    (
        StatusCode::METHOD_NOT_ALLOWED,
        [("Allow", "GET, POST, DELETE")],
        Json(json!({
            "error": "method_not_allowed",
            "error_description": format!(
                "Use POST {} (Streamable HTTP) or GET {} (SSE).",
                state.help.endpoint(),
                state.help.sse_endpoint()
            ),
        })),
    )
        .into_response()
}

fn resource_suffix(uri: &Uri) -> &'static str {
    let path = uri.path().trim_end_matches('/');
    if path.ends_with("/mcp") {
        "/mcp"
    } else if path.ends_with("/sse") {
        "/sse"
    } else {
        ""
    }
}

fn metadata_for(state: &AppState, suffix: &str) -> Option<String> {
    state
        .oauth
        .as_ref()
        .map(|_| resource_metadata_url(&state.help.public_url, suffix))
}

fn help_payload(state: &AppState) -> Value {
    let auth = format!(
        "Send your RabClip API key as 'Authorization: Bearer sk_...'. Create a key at {}.{}",
        state.help.keys_url(),
        if state.oauth.is_some() {
            " Apps with custom connectors can sign in with OAuth instead."
        } else {
            ""
        }
    );
    json!({
        "name": "RabClip MCP server",
        "description": "Turn long videos into short vertical clips from any MCP client.",
        "endpoints": {
            "streamable_http": state.help.endpoint(),
            "sse": state.help.sse_endpoint(),
        },
        "auth": auth,
        "setup": state.help.setup(),
        "docs": AuthHelp::DOCS_URL,
    })
}

async fn health() -> Response {
    json_response(StatusCode::OK, json!({"status": "ok"}))
}

async fn mcp_post(
    State(state): State<AppState>,
    headers: HeaderMap,
    uri: Uri,
    body: Bytes,
) -> Response {
    let suffix = resource_suffix(&uri);
    let metadata = metadata_for(&state, suffix);
    let access = match authenticate(
        &headers,
        state.verifier.as_deref(),
        &state.help,
        metadata.as_deref(),
    )
    .await
    {
        Ok(access) => access,
        Err(response) => return response,
    };

    let parsed: Value = match serde_json::from_slice(&body) {
        Ok(value) => value,
        Err(_) => {
            return json_response(
                StatusCode::BAD_REQUEST,
                json!({"error": "invalid_request", "error_description": "Request body is not valid JSON."}),
            )
        }
    };

    let token = access.as_ref().map(|access| access.token.as_str());
    let response = protocol::handle_body(&state.settings, token, &parsed).await;

    let mut output_headers = HeaderMap::new();
    if protocol::is_initialize(&parsed) {
        let session_id = uuid::Uuid::new_v4().simple().to_string();
        if let Ok(value) = HeaderValue::from_str(&session_id) {
            output_headers.insert("mcp-session-id", value);
        }
    } else if let Some(session) = headers.get("mcp-session-id") {
        output_headers.insert("mcp-session-id", session.clone());
    }

    match response {
        Some(value) => (StatusCode::OK, output_headers, Json(value)).into_response(),
        None => (StatusCode::ACCEPTED, output_headers).into_response(),
    }
}

async fn mcp_get(State(state): State<AppState>, headers: HeaderMap, uri: Uri) -> Response {
    let suffix = resource_suffix(&uri);
    let metadata = metadata_for(&state, suffix);
    if let Err(response) = authenticate(
        &headers,
        state.verifier.as_deref(),
        &state.help,
        metadata.as_deref(),
    )
    .await
    {
        return response;
    }
    if headers.get("mcp-session-id").is_none() {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({"error": "invalid_request", "error_description": "Missing Mcp-Session-Id."}),
        );
    }

    let stream = async_stream::stream! {
        let mut interval = tokio::time::interval(Duration::from_secs(15));
        loop {
            interval.tick().await;
            yield Ok::<Event, Infallible>(Event::default().comment("keep-alive"));
        }
    };
    Sse::new(stream)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
        .into_response()
}

async fn mcp_delete(State(state): State<AppState>, headers: HeaderMap, uri: Uri) -> Response {
    let suffix = resource_suffix(&uri);
    let metadata = metadata_for(&state, suffix);
    if let Err(response) = authenticate(
        &headers,
        state.verifier.as_deref(),
        &state.help,
        metadata.as_deref(),
    )
    .await
    {
        return response;
    }
    if let Some(session) = headers
        .get("mcp-session-id")
        .and_then(|value| value.to_str().ok())
    {
        state.legacy.remove(session);
    }
    StatusCode::OK.into_response()
}

async fn legacy_sse(State(state): State<AppState>, headers: HeaderMap, _uri: Uri) -> Response {
    let metadata = metadata_for(&state, "/sse");
    if let Err(response) = authenticate(
        &headers,
        state.verifier.as_deref(),
        &state.help,
        metadata.as_deref(),
    )
    .await
    {
        return response;
    }

    let id = uuid::Uuid::new_v4().simple().to_string();
    let (sender, receiver) = broadcast::channel::<String>(64);
    state.legacy.create(&id, sender.clone());

    let prefix = if state.settings.mcp_mount_path.trim_matches('/').is_empty() {
        String::new()
    } else {
        format!("/{}", state.settings.mcp_mount_path.trim_matches('/'))
    };
    let endpoint = format!("{prefix}/messages/?session_id={id}");
    let guard = SessionGuard {
        sessions: state.legacy.clone(),
        id,
    };

    let stream = async_stream::stream! {
        let _guard = guard;
        let mut receiver = receiver;
        yield Ok::<Event, Infallible>(Event::default().event("endpoint").data(endpoint));
        loop {
            match receiver.recv().await {
                Ok(message) => yield Ok(Event::default().event("message").data(message)),
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    };
    Sse::new(stream)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
        .into_response()
}

async fn messages_post(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    body: Bytes,
) -> Response {
    let metadata = metadata_for(&state, "/sse");
    let access = match authenticate(
        &headers,
        state.verifier.as_deref(),
        &state.help,
        metadata.as_deref(),
    )
    .await
    {
        Ok(access) => access,
        Err(response) => return response,
    };

    let Some(session_id) = query.get("session_id") else {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({"error": "invalid_request", "error_description": "Missing session_id."}),
        );
    };
    let Some(sender) = state.legacy.get(session_id) else {
        return json_response(
            StatusCode::NOT_FOUND,
            json!({"error": "not_found", "error_description": "Unknown or expired session."}),
        );
    };

    let parsed: Value = match serde_json::from_slice(&body) {
        Ok(value) => value,
        Err(_) => {
            return json_response(
                StatusCode::BAD_REQUEST,
                json!({"error": "invalid_request", "error_description": "Request body is not valid JSON."}),
            )
        }
    };

    let token = access.as_ref().map(|access| access.token.as_str());
    if let Some(response) = protocol::handle_body(&state.settings, token, &parsed).await {
        if let Ok(text) = serde_json::to_string(&response) {
            let _ = sender.send(text);
        }
    }
    StatusCode::ACCEPTED.into_response()
}

async fn root_any(
    State(state): State<AppState>,
    method: Method,
    headers: HeaderMap,
    uri: Uri,
    body: Bytes,
) -> Response {
    match method {
        Method::POST => mcp_post(State(state), headers, uri, body).await,
        Method::DELETE => mcp_delete(State(state), headers, uri).await,
        Method::GET | Method::HEAD => {
            if headers.get("mcp-session-id").is_some() {
                return mcp_get(State(state), headers, uri).await;
            }
            let wants_event_stream = headers
                .get(header::ACCEPT)
                .and_then(|value| value.to_str().ok())
                .map(|value| value.contains("text/event-stream"))
                .unwrap_or(false);
            if wants_event_stream && method == Method::GET {
                legacy_sse(State(state), headers, uri).await
            } else {
                json_response(StatusCode::OK, help_payload(&state))
            }
        }
        _ => method_not_allowed(&state),
    }
}

async fn sse_any(
    State(state): State<AppState>,
    method: Method,
    headers: HeaderMap,
    uri: Uri,
    body: Bytes,
) -> Response {
    match method {
        Method::POST => mcp_post(State(state), headers, uri, body).await,
        Method::DELETE => mcp_delete(State(state), headers, uri).await,
        Method::GET => {
            if headers.get("mcp-session-id").is_some() {
                mcp_get(State(state), headers, uri).await
            } else {
                legacy_sse(State(state), headers, uri).await
            }
        }
        _ => method_not_allowed(&state),
    }
}

fn oauth_not_supported(state: &AppState) -> Response {
    json_response(
        StatusCode::NOT_FOUND,
        json!({
            "error": "oauth_not_supported",
            "error_description": format!(
                "This server does not support OAuth sign-in yet. Connect with a RabClip API key instead: create one at {} and send it as 'Authorization: Bearer sk_...'.",
                state.help.keys_url()
            ),
            "setup": state.help.setup(),
        }),
    )
}

fn oauth_metadata_not_found() -> Response {
    json_response(
        StatusCode::NOT_FOUND,
        json!({
            "error": "not_found",
            "error_description": "OAuth metadata is at /.well-known/oauth-authorization-server and /.well-known/oauth-protected-resource.",
        }),
    )
}

async fn well_known(State(state): State<AppState>, Path(path): Path<String>) -> Response {
    if state.oauth.is_none() {
        return oauth_not_supported(&state);
    }
    if path == "oauth-authorization-server" || path.starts_with("oauth-authorization-server/") {
        let base = state.help.public_url.clone();
        return json_response(
            StatusCode::OK,
            authorization_server_metadata(&base, Some(AuthHelp::DOCS_URL)),
        );
    }
    if let Some(resource_path) = path.strip_prefix("oauth-protected-resource") {
        let resource_path = resource_path.strip_prefix('/').unwrap_or(resource_path);
        if resource_path.is_empty() || resource_path == "mcp" || resource_path == "sse" {
            let suffix = match resource_path {
                "mcp" => "/mcp",
                "sse" => "/sse",
                _ => "",
            };
            return json_response(
                StatusCode::OK,
                protected_resource_metadata(
                    &state.help.public_url,
                    suffix,
                    Some(AuthHelp::DOCS_URL),
                ),
            );
        }
    }
    oauth_metadata_not_found()
}

fn oauth_rate_limited(retry_after: u64) -> Response {
    (
        StatusCode::TOO_MANY_REQUESTS,
        [("Retry-After", retry_after.max(1).to_string())],
        Json(json!({
            "error": "slow_down",
            "error_description": "Too many requests. Try again later.",
        })),
    )
        .into_response()
}

async fn register(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let Some(oauth) = state.oauth.as_ref() else {
        return oauth_not_supported(&state);
    };
    if body.len() > REGISTRATION_BODY_LIMIT {
        return json_response(
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({"error": "invalid_client_metadata", "error_description": "Registration body is too large."}),
        );
    }
    let caller = client_ip(&headers, None);
    if let Some((false, retry_after)) = oauth.backend.rate_limit("register", &caller).await {
        return oauth_rate_limited(retry_after);
    }

    let parsed: Value = match serde_json::from_slice(&body) {
        Ok(Value::Object(object)) => Value::Object(object),
        _ => {
            return json_response(
                StatusCode::BAD_REQUEST,
                json!({"error": "invalid_client_metadata", "error_description": "Registration body must be a JSON object."}),
            )
        }
    };
    let object = parsed.as_object().cloned().unwrap_or_default();
    let prepared = match prepare_registration(object) {
        Ok(prepared) => prepared,
        Err((code, message)) => {
            return json_response(
                StatusCode::BAD_REQUEST,
                json!({"error": code, "error_description": message}),
            )
        }
    };

    let response = match oauth
        .backend
        .call("POST", "/clients", Some(&Value::Object(prepared.clone())))
        .await
    {
        Ok(response) => response,
        Err(_) => {
            return json_response(
                StatusCode::BAD_REQUEST,
                json!({"error": "invalid_client_metadata", "error_description": "Registration is unavailable right now."}),
            )
        }
    };

    if response.status().as_u16() >= 400 {
        let (mut code, message) = crate::oauth::OAuthBackend::error(response).await;
        if code != "invalid_redirect_uri" && code != "invalid_client_metadata" {
            code = "invalid_client_metadata".to_owned();
        }
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({"error": code, "error_description": message}),
        );
    }

    // The backend stores the client; the registered metadata is returned to the
    // MCP client so it can complete the flow.
    json_response(StatusCode::CREATED, Value::Object(prepared))
}

async fn get_client(oauth: &OAuthState, client_id: &str) -> Option<serde_json::Map<String, Value>> {
    if client_id.is_empty() || client_id.chars().count() > 64 {
        return None;
    }
    let response = oauth
        .backend
        .call("GET", &format!("/clients/{client_id}"), None)
        .await
        .ok()?;
    if response.status().as_u16() != 200 {
        return None;
    }
    response.json::<Value>().await.ok()?.as_object().cloned()
}

async fn authorize(
    State(state): State<AppState>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let Some(oauth) = state.oauth.as_ref() else {
        return oauth_not_supported(&state);
    };

    if query.get("response_type").map(String::as_str) != Some("code") {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({"error": "invalid_request", "error_description": "response_type must be code."}),
        );
    }
    let Some(client_id) = query.get("client_id") else {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({"error": "invalid_client", "error_description": "Missing client_id."}),
        );
    };
    let Some(client) = get_client(oauth, client_id).await else {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({"error": "invalid_client", "error_description": "Unknown client."}),
        );
    };

    let Some(redirect_uri) = query.get("redirect_uri") else {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({"error": "invalid_request", "error_description": "Missing redirect_uri."}),
        );
    };
    let registered = client
        .get("redirect_uris")
        .and_then(Value::as_array)
        .map(|uris| uris.iter().any(|uri| uri.as_str() == Some(redirect_uri)))
        .unwrap_or(false);
    if !registered || !redirect_uri_allowed(redirect_uri) {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({"error": "invalid_request", "error_description": "Unregistered redirect_uri."}),
        );
    }

    let Some(code_challenge) = query.get("code_challenge") else {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({"error": "invalid_request", "error_description": "Missing code_challenge."}),
        );
    };
    if query.get("code_challenge_method").map(String::as_str) != Some("S256") {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({"error": "invalid_request", "error_description": "code_challenge_method must be S256."}),
        );
    }

    let body = json!({
        "client_id": client_id,
        "redirect_uri": redirect_uri,
        "redirect_uri_provided_explicitly": true,
        "code_challenge": code_challenge,
        "state": query.get("state").cloned(),
        "scopes": ["rabclip"],
        "resource": query.get("resource").cloned(),
    });
    let response = match oauth.backend.call("POST", "/requests", Some(&body)).await {
        Ok(response) => response,
        Err(_) => {
            return json_response(
                StatusCode::BAD_REQUEST,
                json!({"error": "temporarily_unavailable", "error_description": "Try again in a minute."}),
            )
        }
    };
    if response.status().as_u16() != 200 {
        let (_, message) = crate::oauth::OAuthBackend::error(response).await;
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({"error": "invalid_request", "error_description": message}),
        );
    }
    let data: Value = response.json().await.unwrap_or_else(|_| json!({}));
    let Some(request_id) = data.get("request_id").and_then(Value::as_str) else {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({"error": "invalid_request", "error_description": "Could not store the authorization request."}),
        );
    };

    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("request", request_id)
        .finish();
    let location = format!("{}?{query}", oauth.consent_url);
    (StatusCode::FOUND, [(header::LOCATION, location)]).into_response()
}

fn oauth_error(error: &str, description: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({"error": error, "error_description": description})),
    )
        .into_response()
}

async fn token(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let Some(oauth) = state.oauth.as_ref() else {
        return oauth_not_supported(&state);
    };
    let caller = client_ip(&headers, None);
    if let Some((false, retry_after)) = oauth.backend.rate_limit("token", &caller).await {
        return oauth_rate_limited(retry_after);
    }

    let form: HashMap<String, String> = serde_urlencoded::from_bytes(&body).unwrap_or_default();
    let grant_type = form.get("grant_type").map(String::as_str).unwrap_or("");
    if grant_type != "authorization_code" {
        if grant_type == "refresh_token" {
            return oauth_error("invalid_grant", "Refresh tokens are not issued.");
        }
        return oauth_error("invalid_grant", "Unsupported grant type.");
    }

    let client_id = form.get("client_id").map(String::as_str).unwrap_or("");
    let code = form.get("code").map(String::as_str).unwrap_or("");
    if code.is_empty() || code.chars().count() > 200 {
        return oauth_error(
            "invalid_grant",
            "The authorization code is invalid or was used.",
        );
    }
    if get_client(oauth, client_id).await.is_none() {
        return oauth_error("invalid_client", "Unknown client.");
    }

    let peek = match oauth
        .backend
        .call("POST", "/codes/peek", Some(&json!({"code": code})))
        .await
    {
        Ok(response) => response,
        Err(_) => return oauth_error("invalid_grant", "Could not load the authorization code."),
    };
    if peek.status().as_u16() != 200 {
        return oauth_error(
            "invalid_grant",
            "The authorization code is invalid or was used.",
        );
    }
    let data: Value = peek.json().await.unwrap_or_else(|_| json!({}));
    let data = data.as_object().cloned().unwrap_or_default();

    if data.get("client_id").and_then(Value::as_str) != Some(client_id) {
        return oauth_error(
            "invalid_grant",
            "The authorization code is invalid or was used.",
        );
    }
    let expires_at = data
        .get("expires_at")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64();
    if expires_at <= now {
        return oauth_error(
            "invalid_grant",
            "The authorization code expired. Connect again.",
        );
    }

    let stored_redirect = data
        .get("redirect_uri")
        .and_then(Value::as_str)
        .unwrap_or("");
    let redirect_provided = data
        .get("redirect_uri_provided_explicitly")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    if redirect_provided && form.get("redirect_uri").map(String::as_str) != Some(stored_redirect) {
        return oauth_error("invalid_grant", "redirect_uri does not match.");
    }

    let challenge = data
        .get("code_challenge")
        .and_then(Value::as_str)
        .unwrap_or("");
    let verifier = form.get("code_verifier").map(String::as_str).unwrap_or("");
    if challenge.is_empty() || verifier.is_empty() || !verify_pkce(verifier, challenge) {
        return oauth_error("invalid_grant", "PKCE verification failed.");
    }

    let exchange = match oauth
        .backend
        .call(
            "POST",
            "/codes/exchange",
            Some(&json!({"code": code, "client_id": client_id})),
        )
        .await
    {
        Ok(response) => response,
        Err(_) => {
            return oauth_error(
                "invalid_grant",
                "Could not issue a token right now. Connect again.",
            )
        }
    };
    if exchange.status().as_u16() != 200 {
        let (_, message) = crate::oauth::OAuthBackend::error(exchange).await;
        return oauth_error("invalid_grant", &message);
    }
    let issued: Value = exchange.json().await.unwrap_or_else(|_| json!({}));
    let Some(access_token) = issued.get("access_token").and_then(Value::as_str) else {
        return oauth_error(
            "invalid_grant",
            "Could not issue a token right now. Connect again.",
        );
    };

    (
        StatusCode::OK,
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({
            "access_token": access_token,
            "token_type": "Bearer",
            "scope": "rabclip",
        })),
    )
        .into_response()
}

async fn fallback(State(state): State<AppState>, uri: Uri) -> Response {
    let path = percent_encoding::percent_decode_str(uri.path())
        .decode_utf8_lossy()
        .into_owned();
    if path.contains("/.well-known/") {
        let tail = path
            .split("/.well-known/")
            .last()
            .unwrap_or("")
            .trim_matches('/')
            .to_owned();
        return well_known(State(state), Path(tail)).await;
    }
    let stripped = path.trim_start_matches('/');
    let hint = if path.contains(' ') || stripped.contains(':') || path.contains("sk_") {
        Some(format!(
            "The server URL contains extra text. Put only the URL in the URL field ({}) and your key in the Authorization header.",
            state.help.endpoint()
        ))
    } else {
        None
    };
    json_response(
        StatusCode::NOT_FOUND,
        json!({
            "error": "not_found",
            "error_description": hint.unwrap_or_else(|| format!(
                "No MCP endpoint here. Use {} (Streamable HTTP) or {} (SSE).",
                state.help.endpoint(),
                state.help.sse_endpoint()
            )),
            "setup": state.help.setup(),
        }),
    )
}

pub fn build_app(settings: Settings) -> Router {
    let verifier = if settings.mcp_require_bearer_auth {
        Some(Arc::new(RabClipApiKeyVerifier::new(
            &settings.api_url,
            settings.timeout,
        )))
    } else {
        None
    };
    let oauth = if verifier.is_some() && settings.oauth_enabled() {
        Some(Arc::new(OAuthState::new(
            &settings.api_url,
            settings.mcp_oauth_secret.as_deref().unwrap_or(""),
            &settings.app_url,
        )))
    } else {
        None
    };
    let public_url = settings.public_url();
    let help = AuthHelp::new(&public_url, &settings.app_url, oauth.is_some());
    let state = AppState {
        settings: Arc::new(settings),
        verifier,
        help,
        oauth,
        legacy: Arc::new(LegacySessions::default()),
    };

    let mount = state.settings.mcp_mount_path.trim_matches('/').to_owned();
    let prefix = if mount.is_empty() {
        String::new()
    } else {
        format!("/{mount}")
    };
    let path = |suffix: &str| format!("{prefix}{suffix}");

    let mut router = Router::new()
        .route(
            &path("/mcp"),
            post(mcp_post).get(mcp_get).delete(mcp_delete),
        )
        .route(
            &path("/mcp/"),
            post(mcp_post).get(mcp_get).delete(mcp_delete),
        )
        .route(&path("/sse"), any(sse_any))
        .route(&path("/sse/"), any(sse_any))
        .route(&path("/messages/"), post(messages_post))
        .route(&path("/messages"), post(messages_post))
        .route(&path("/health"), get(health))
        .route(&path("/register"), post(register))
        .route(&path("/authorize"), get(authorize))
        .route(&path("/token"), post(token))
        .route(&path("/.well-known/{*path}"), get(well_known));

    if prefix.is_empty() {
        router = router.route("/", any(root_any));
    } else {
        router = router
            .route(&prefix, any(root_any))
            .route(&format!("{prefix}/"), any(root_any));
    }

    router.fallback(fallback).with_state(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    fn test_settings() -> Settings {
        Settings::from_map(&HashMap::from([
            (
                "RABCLIP_API_URL".to_owned(),
                "http://127.0.0.1:1".to_owned(),
            ),
            (
                "RABCLIP_MCP_PUBLIC_URL".to_owned(),
                "http://127.0.0.1:9100".to_owned(),
            ),
            (
                "RABCLIP_APP_URL".to_owned(),
                "https://www.rabclip.test".to_owned(),
            ),
            (
                "RABCLIP_MCP_REQUIRE_BEARER_AUTH".to_owned(),
                "false".to_owned(),
            ),
        ]))
    }

    #[tokio::test]
    async fn root_get_is_a_help_page() {
        let app = build_app(test_settings());
        let response = app
            .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            body["endpoints"],
            json!({
                "streamable_http": "http://127.0.0.1:9100/mcp",
                "sse": "http://127.0.0.1:9100/sse",
            })
        );
    }

    #[tokio::test]
    async fn health_is_ok() {
        let app = build_app(test_settings());
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/health")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn mount_path_prefixes_every_route() {
        let mut settings = test_settings();
        settings.mcp_mount_path = "/rabclip/".to_owned();
        let app = build_app(settings);
        for path in ["/rabclip/health", "/"] {
            let response = app
                .clone()
                .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            if path.contains("health") {
                assert_eq!(response.status(), StatusCode::OK, "{path}");
            } else {
                assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
            }
        }
    }

    #[tokio::test]
    async fn unknown_path_mentions_both_endpoints() {
        let app = build_app(test_settings());
        let response = app
            .oneshot(Request::builder().uri("/nope").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert!(body["error_description"]
            .as_str()
            .unwrap()
            .contains("http://127.0.0.1:9100/mcp"));
    }

    #[tokio::test]
    async fn oauth_discovery_explains_api_keys_when_disabled() {
        let app = build_app(test_settings());
        for path in [
            "/.well-known/oauth-authorization-server",
            "/.well-known/openid-configuration/sse",
            "/sse/.well-known/openid-configuration",
        ] {
            let response = app
                .clone()
                .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
            let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            let body: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(body["error"], "oauth_not_supported", "{path}");
        }
    }

    #[tokio::test]
    async fn put_on_sse_is_method_not_allowed() {
        let app = build_app(test_settings());
        let response = app
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri("/sse")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["error"], "method_not_allowed");
    }

    #[tokio::test]
    async fn initialize_over_streamable_http() {
        let app = build_app(test_settings());
        let init = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}},
        });
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header("content-type", "application/json")
                    .header("accept", "application/json, text/event-stream")
                    .body(Body::from(init.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(response.headers().get("mcp-session-id").is_some());
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["result"]["serverInfo"]["name"], "rabclip_mcp");
    }

    #[tokio::test]
    async fn tools_list_contains_the_rabclip_tools() {
        let app = build_app(test_settings());
        let request = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"});
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header("content-type", "application/json")
                    .body(Body::from(request.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&body).unwrap();
        let names: Vec<&str> = body["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect();
        assert!(names.contains(&"rabclip_create_clip_task"));
        assert!(names.contains(&"rabclip_health"));
    }

    #[tokio::test]
    async fn pasted_doc_text_in_the_url_gets_a_hint() {
        let app = build_app(test_settings());
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/sse%20Transport%3ASSE")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert!(body["error_description"]
            .as_str()
            .unwrap()
            .contains("extra text"));
    }
}
