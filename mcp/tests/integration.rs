//! Integration tests for the Rust MCP server against a mock RabClip backend.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::body::{Body, Bytes};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, Method, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use tower::ServiceExt;

use rabclip_mcp::client::RabClipClient;
use rabclip_mcp::config::Settings;
use rabclip_mcp::http_app::build_app;
use rabclip_mcp::tools::{call_tool, tool_names, wait_for_task};

const VALID_KEY: &str = "sk_transport_test_key";
const PUBLIC: &str = "http://127.0.0.1:9100";
const APP: &str = "https://www.rabclip.test";
const REDIRECT: &str = "https://claude.ai/api/mcp/auth_callback";
const OAUTH_SECRET: &str = "test-oauth-secret";

#[derive(Default)]
struct MockState {
    valid_keys: Vec<String>,
    last_task_body: Option<Value>,
    calls: Vec<(String, String)>,
    clients: HashMap<String, Value>,
    codes: HashMap<String, Value>,
    rate: HashMap<String, u32>,
    rate_limit: u32,
    free_plan: bool,
    task_status: String,
    backend_down: bool,
}

type Shared = Arc<Mutex<MockState>>;

fn bearer_token(headers: &HeaderMap) -> String {
    headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .trim()
        .strip_prefix("Bearer ")
        .unwrap_or("")
        .to_owned()
}

fn key_is_valid(state: &Shared, token: &str) -> bool {
    state
        .lock()
        .unwrap()
        .valid_keys
        .iter()
        .any(|key| key == token)
}

async fn billing(State(state): State<Shared>, headers: HeaderMap) -> Response {
    let token = bearer_token(&headers);
    if state.lock().unwrap().backend_down || token == "sk_backend_down" {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"detail": "backend down"})),
        )
            .into_response();
    }
    if key_is_valid(&state, &token) {
        Json(json!({"plan": "pro", "minute_limit": 600, "usage_minutes": 12})).into_response()
    } else {
        (
            StatusCode::UNAUTHORIZED,
            Json(json!({"detail": "invalid key"})),
        )
            .into_response()
    }
}

async fn create_task(State(state): State<Shared>, body: Bytes) -> Response {
    let value: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let free = {
        let mut state = state.lock().unwrap();
        state.last_task_body = Some(value);
        state.free_plan
    };
    if free {
        return (
            StatusCode::PAYMENT_REQUIRED,
            Json(json!({"detail": {
                "code": "SUBSCRIPTION_REQUIRED",
                "message": "Choose a paid plan to process videos.",
                "billing": {"plan": "free", "minute_limit": 0, "remaining_minutes": 0, "reason": "Choose a paid plan to process videos."},
            }})),
        )
            .into_response();
    }
    Json(json!({"task_id": "task-1", "job_id": "job-1", "message": "queued"})).into_response()
}

async fn list_tasks(
    State(state): State<Shared>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    state.lock().unwrap().calls.push((
        "GET".to_owned(),
        format!(
            "/tasks/?limit={}&offset={}",
            query.get("limit").cloned().unwrap_or_default(),
            query.get("offset").cloned().unwrap_or_default()
        ),
    ));
    Json(json!({"tasks": [], "total": 0})).into_response()
}

async fn get_task(State(state): State<Shared>, Path(task_id): Path<String>) -> Response {
    state
        .lock()
        .unwrap()
        .calls
        .push(("GET".to_owned(), format!("/tasks/{task_id}")));
    let status = state.lock().unwrap().task_status.clone();
    let progress = if status == "completed" { 100 } else { 42 };
    Json(json!({"id": task_id, "status": status, "progress": progress, "clips": []}))
        .into_response()
}

async fn list_clips(Path(task_id): Path<String>) -> Response {
    Json(json!({"clips": [{"id": "clip-1", "task_id": task_id}]})).into_response()
}

async fn clip_file(
    State(state): State<Shared>,
    Path((task_id, clip_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    state.lock().unwrap().calls.push((
        "DOWNLOAD".to_owned(),
        format!(
            "/tasks/{task_id}/clips/{clip_id}/file auth={}",
            !bearer_token(&headers).is_empty()
        ),
    ));
    (
        StatusCode::TEMPORARY_REDIRECT,
        [("location", format!("/storage/{clip_id}.mp4"))],
    )
        .into_response()
}

async fn storage(Path(file): Path<String>) -> Response {
    (
        StatusCode::OK,
        [("content-type", "video/mp4")],
        Bytes::from(format!("bytes for {file}")),
    )
        .into_response()
}

async fn oauth_clients(State(state): State<Shared>, body: Bytes) -> Response {
    let value: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let client_id = value
        .get("client_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let mut state = state.lock().unwrap();
    state.clients.insert(client_id.clone(), value);
    (StatusCode::CREATED, Json(json!({"client_id": client_id}))).into_response()
}

async fn oauth_client(State(state): State<Shared>, Path(client_id): Path<String>) -> Response {
    let found = state.lock().unwrap().clients.get(&client_id).cloned();
    match found {
        Some(client) => Json(client).into_response(),
        None => (
            StatusCode::NOT_FOUND,
            Json(json!({"detail": "unknown client"})),
        )
            .into_response(),
    }
}

async fn oauth_request(State(state): State<Shared>, body: Bytes) -> Response {
    let value: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    state
        .lock()
        .unwrap()
        .calls
        .push(("OAUTH".to_owned(), "/requests".to_owned()));
    // Store the pending authorize request so the test can approve it.
    state
        .lock()
        .unwrap()
        .clients
        .insert("pending-request".to_owned(), value);
    Json(json!({"request_id": "req-1"})).into_response()
}

async fn oauth_peek(State(state): State<Shared>, body: Bytes) -> Response {
    let value: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let code = value
        .get("code")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let found = state.lock().unwrap().codes.get(&code).cloned();
    match found {
        Some(code) => Json(code).into_response(),
        None => (
            StatusCode::NOT_FOUND,
            Json(json!({"detail": "unknown code"})),
        )
            .into_response(),
    }
}

async fn oauth_exchange(State(state): State<Shared>, body: Bytes) -> Response {
    let value: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let code = value
        .get("code")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let client_id = value
        .get("client_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let stored = state.lock().unwrap().codes.remove(&code);
    let Some(stored) = stored else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"detail": {"code": "invalid_grant", "message": "invalid or used"}})),
        )
            .into_response();
    };
    if stored.get("client_id").and_then(Value::as_str) != Some(client_id.as_str()) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"detail": {"code": "invalid_grant", "message": "invalid or used"}})),
        )
            .into_response();
    }
    state
        .lock()
        .unwrap()
        .valid_keys
        .push("sk_oauth_issued".to_owned());
    Json(json!({"access_token": "sk_oauth_issued", "scope": "rabclip"})).into_response()
}

async fn oauth_rate(State(state): State<Shared>, body: Bytes) -> Response {
    let value: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let bucket = value
        .get("bucket")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let mut state = state.lock().unwrap();
    let count = state.rate.entry(bucket).or_insert(0);
    *count += 1;
    let allowed = *count <= state.rate_limit;
    Json(json!({"allowed": allowed, "retry_after": 30})).into_response()
}

async fn start_mock() -> (String, Shared) {
    let state: Shared = Arc::new(Mutex::new(MockState {
        task_status: "completed".to_owned(),
        rate_limit: 1000,
        ..Default::default()
    }));
    let app = Router::new()
        .route("/tasks/billing/summary", get(billing))
        .route("/tasks", post(create_task).get(list_tasks))
        .route("/tasks/", post(create_task).get(list_tasks))
        .route("/tasks/{task_id}", get(get_task))
        .route("/tasks/{task_id}/clips", get(list_clips))
        .route("/tasks/{task_id}/clips/{clip_id}/file", get(clip_file))
        .route("/storage/{file}", get(storage))
        .route("/internal/mcp-oauth/clients", post(oauth_clients))
        .route("/internal/mcp-oauth/clients/{id}", get(oauth_client))
        .route("/internal/mcp-oauth/requests", post(oauth_request))
        .route("/internal/mcp-oauth/codes/peek", post(oauth_peek))
        .route("/internal/mcp-oauth/codes/exchange", post(oauth_exchange))
        .route("/internal/mcp-oauth/rate-limit", post(oauth_rate))
        .with_state(state.clone());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{address}"), state)
}

fn settings_for(api_url: &str) -> Settings {
    let mut settings = Settings::from_map(&HashMap::from([
        ("RABCLIP_API_URL".to_owned(), api_url.to_owned()),
        ("RABCLIP_API_KEY".to_owned(), VALID_KEY.to_owned()),
        ("RABCLIP_MCP_PUBLIC_URL".to_owned(), PUBLIC.to_owned()),
        ("RABCLIP_APP_URL".to_owned(), APP.to_owned()),
        ("RABCLIP_TIMEOUT".to_owned(), "5".to_owned()),
    ]));
    settings.mcp_require_bearer_auth = false;
    settings
}

fn args(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap()
}

async fn body_json(response: Response) -> Value {
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
}

fn post_json(uri: &str, body: &Value) -> Request<Body> {
    Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .body(Body::from(body.to_string()))
        .unwrap()
}

fn post_json_with(uri: &str, body: &Value, headers: &[(&str, &str)]) -> Request<Body> {
    let mut builder = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream");
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    builder.body(Body::from(body.to_string())).unwrap()
}

fn get_with(uri: &str, headers: &[(&str, &str)]) -> Request<Body> {
    let mut builder = Request::builder().method(Method::GET).uri(uri);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    builder.body(Body::empty()).unwrap()
}

fn pkce() -> (String, String) {
    let verifier = "test-verifier-0123456789abcdef".to_owned();
    let digest = Sha256::digest(verifier.as_bytes());
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest);
    (verifier, challenge)
}

// --------------------------------------------------------------------------- //
// Client and tool behavior
// --------------------------------------------------------------------------- //

#[tokio::test]
async fn create_task_sends_the_legacy_body_in_order() {
    let (api, state) = start_mock().await;
    state.lock().unwrap().valid_keys.push(VALID_KEY.to_owned());
    let client = RabClipClient::new(settings_for(&api));

    let result = call_tool(
        "rabclip_create_clip_task",
        &args(json!({"url": "https://youtu.be/abcdefghijk"})),
        &client,
    )
    .await;
    assert!(!result.starts_with("Error"), "{result}");

    let body = state.lock().unwrap().last_task_body.clone().unwrap();
    let keys: Vec<&str> = body
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        [
            "source",
            "processing_mode",
            "clip_length",
            "output_format",
            "add_subtitles",
            "caption_template",
            "include_broll",
            "cut_long_pauses",
            "remove_filler_words"
        ]
    );
    assert_eq!(
        body["source"],
        json!({"url": "https://youtu.be/abcdefghijk"})
    );
    assert_eq!(
        body["source"],
        json!({"url": "https://youtu.be/abcdefghijk"})
    );
    assert_eq!(body["clip_length"], "auto");
}

#[tokio::test]
async fn free_plan_402_becomes_plain_guidance() {
    let (api, state) = start_mock().await;
    state.lock().unwrap().valid_keys.push(VALID_KEY.to_owned());
    state.lock().unwrap().free_plan = true;
    let client = RabClipClient::new(settings_for(&api));

    let result = call_tool(
        "rabclip_create_clip_task",
        &args(json!({"url": "https://youtu.be/abcdefghijk"})),
        &client,
    )
    .await;
    assert!(
        result.starts_with("Error: This RabClip account has no paid plan"),
        "{result}"
    );
    assert!(result.contains(&format!("{APP}/settings#plan")));
    assert!(!result.contains("\"billing\""));
}

#[tokio::test]
async fn list_tasks_forwards_limit_and_offset() {
    let (api, state) = start_mock().await;
    state.lock().unwrap().valid_keys.push(VALID_KEY.to_owned());
    let client = RabClipClient::new(settings_for(&api));

    call_tool(
        "rabclip_list_tasks",
        &args(json!({"limit": 20, "offset": 40})),
        &client,
    )
    .await;
    call_tool("rabclip_list_tasks", &Map::new(), &client).await;

    let calls = state.lock().unwrap().calls.clone();
    assert_eq!(calls[0].1, "/tasks/?limit=20&offset=40");
    assert_eq!(calls[1].1, "/tasks/?limit=50&offset=");
}

#[tokio::test]
async fn wait_for_task_returns_a_terminal_task() {
    let (api, state) = start_mock().await;
    state.lock().unwrap().valid_keys.push(VALID_KEY.to_owned());
    let client = RabClipClient::new(settings_for(&api));

    let text = wait_for_task(
        &client,
        "task-1",
        Duration::from_secs(2),
        Duration::from_millis(5),
        None,
    )
    .await
    .unwrap();
    let value: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(value["status"], "completed");
    assert_eq!(value["timed_out"], false);
    assert_eq!(value["task"]["id"], "task-1");
}

#[tokio::test]
async fn wait_for_task_honors_the_timeout() {
    let (api, state) = start_mock().await;
    state.lock().unwrap().valid_keys.push(VALID_KEY.to_owned());
    state.lock().unwrap().task_status = "processing".to_owned();
    let client = RabClipClient::new(settings_for(&api));

    let text = wait_for_task(
        &client,
        "task-1",
        Duration::from_millis(60),
        Duration::from_millis(10),
        None,
    )
    .await
    .unwrap();
    let value: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(value["status"], "processing");
    assert_eq!(value["timed_out"], true);
    assert_eq!(value["progress"], 42);
    assert!(value["message"]
        .as_str()
        .unwrap()
        .contains("Still 'processing'"));
}

#[tokio::test]
async fn wait_for_task_rejects_a_malformed_clip_job_id() {
    let (api, state) = start_mock().await;
    state.lock().unwrap().valid_keys.push(VALID_KEY.to_owned());
    let client = RabClipClient::new(settings_for(&api));
    let error = wait_for_task(
        &client,
        "task-1",
        Duration::from_secs(1),
        Duration::from_millis(5),
        Some("../../tasks"),
    )
    .await
    .unwrap_err();
    assert!(error.to_string().contains("32-character job_id"));
}

#[tokio::test]
async fn download_follows_a_redirect_and_writes_the_file() {
    let (api, state) = start_mock().await;
    state.lock().unwrap().valid_keys.push(VALID_KEY.to_owned());
    let directory = tempfile::tempdir().unwrap();
    let mut settings = settings_for(&api);
    settings.download_dir = directory.path().to_string_lossy().into_owned();
    let client = RabClipClient::new(settings);

    let text = call_tool(
        "rabclip_download_clip",
        &args(json!({"task_id": "task-1", "clip_id": "clip-1"})),
        &client,
    )
    .await;
    assert!(!text.starts_with("Error"), "{text}");
    let value: Value = serde_json::from_str(&text).unwrap();
    let size = std::fs::metadata(directory.path().join("clip_clip-1.mp4"))
        .unwrap()
        .len();
    assert_eq!(value["bytes"], size);
    assert_eq!(
        std::fs::read_to_string(directory.path().join("clip_clip-1.mp4")).unwrap(),
        "bytes for clip-1.mp4"
    );
}

// --------------------------------------------------------------------------- //
// HTTP transport and authentication
// --------------------------------------------------------------------------- //

fn http_settings(api: &str) -> Settings {
    let mut settings = settings_for(api);
    settings.mcp_require_bearer_auth = true;
    settings.mcp_public_url = Some(PUBLIC.to_owned());
    settings
}

#[tokio::test]
async fn every_transport_refuses_a_missing_key_the_same_way() {
    let (api, _state) = start_mock().await;
    let app = build_app(http_settings(&api));

    let requests = [
        post_json(
            "/mcp",
            &json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"}),
        ),
        post_json(
            "/sse",
            &json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"}),
        ),
        post_json(
            "/",
            &json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"}),
        ),
        get_with("/sse", &[("accept", "text/event-stream")]),
        get_with("/", &[("accept", "text/event-stream")]),
        Request::builder()
            .method(Method::POST)
            .uri("/messages/?session_id=00000000000000000000000000000000")
            .header("content-type", "application/json")
            .body(Body::from("{}"))
            .unwrap(),
    ];

    for request in requests {
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert!(response
            .headers()
            .get("www-authenticate")
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("Bearer "));
        let body = body_json(response).await;
        assert_eq!(body["error"], "invalid_token");
        assert!(body["error_description"]
            .as_str()
            .unwrap()
            .contains(&format!("{APP}/settings/api-keys")));
        assert_eq!(body["setup"]["url"], format!("{PUBLIC}/mcp"));
        assert!(body["setup"]["claude_code"]
            .as_str()
            .unwrap()
            .contains("claude mcp add --transport http rabclip"));
    }
}

#[tokio::test]
async fn placeholder_keys_are_explained_without_a_backend_call() {
    let (api, state) = start_mock().await;
    let app = build_app(http_settings(&api));
    let response = app
        .oneshot(post_json_with(
            "/mcp",
            &json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"}),
            &[("authorization", "Bearer sk_your_rabclip_api_key")],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let body = body_json(response).await;
    assert!(body["error_description"]
        .as_str()
        .unwrap()
        .contains("placeholder"));
    assert!(state.lock().unwrap().calls.is_empty());
}

#[tokio::test]
async fn backend_outage_is_not_reported_as_a_bad_key() {
    let (api, _state) = start_mock().await;
    let app = build_app(http_settings(&api));
    let response = app
        .oneshot(post_json_with(
            "/mcp",
            &json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"}),
            &[("authorization", "Bearer sk_backend_down")],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        body_json(response).await["error"],
        "temporarily_unavailable"
    );
}

#[tokio::test]
async fn initialize_and_tool_calls_over_streamable_http() {
    let (api, state) = start_mock().await;
    state.lock().unwrap().valid_keys.push(VALID_KEY.to_owned());
    let app = build_app(http_settings(&api));
    let auth = format!("Bearer {VALID_KEY}");

    let response = app
        .clone()
        .oneshot(post_json_with(
            "/mcp",
            &json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}},
            }),
            &[("authorization", &auth)],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let session = response
        .headers()
        .get("mcp-session-id")
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    let body = body_json(response).await;
    assert_eq!(body["result"]["serverInfo"]["name"], "rabclip_mcp");

    let response = app
        .clone()
        .oneshot(post_json_with(
            "/mcp",
            &json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
            &[("authorization", &auth), ("mcp-session-id", &session)],
        ))
        .await
        .unwrap();
    let body = body_json(response).await;
    let names: Vec<&str> = body["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(names.len(), 19);
    assert_eq!(names, tool_names());

    let response = app
        .clone()
        .oneshot(post_json_with(
            "/mcp",
            &json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {"name": "rabclip_billing_summary", "arguments": {}},
            }),
            &[("authorization", &auth), ("mcp-session-id", &session)],
        ))
        .await
        .unwrap();
    let body = body_json(response).await;
    let text = body["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("\"plan\": \"pro\""), "{text}");
}

#[tokio::test]
async fn unknown_paths_and_pasted_doc_text_get_helpful_errors() {
    let (api, _state) = start_mock().await;
    let app = build_app(http_settings(&api));

    let response = app.clone().oneshot(get_with("/nope", &[])).await.unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let body = body_json(response).await;
    assert!(body["error_description"]
        .as_str()
        .unwrap()
        .contains(&format!("{PUBLIC}/mcp")));

    let response = app
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/sse%20Transport%3ASSE")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert!(body_json(response).await["error_description"]
        .as_str()
        .unwrap()
        .contains("extra text"));
}

// --------------------------------------------------------------------------- //
// OAuth
// --------------------------------------------------------------------------- //

fn oauth_settings(api: &str) -> Settings {
    let mut settings = http_settings(api);
    settings.mcp_oauth_secret = Some(OAUTH_SECRET.to_owned());
    settings
}

fn form(body: &[(&str, &str)]) -> Request<Body> {
    Request::builder()
        .method(Method::POST)
        .uri("/token")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from(serde_urlencoded::to_string(body).unwrap()))
        .unwrap()
}

#[tokio::test]
async fn oauth_register_authorize_and_exchange_a_key() {
    let (api, state) = start_mock().await;
    let app = build_app(oauth_settings(&api));

    let metadata = body_json(
        app.clone()
            .oneshot(get_with("/.well-known/oauth-authorization-server", &[]))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(metadata["issuer"], PUBLIC);
    assert_eq!(
        metadata["authorization_endpoint"],
        format!("{PUBLIC}/authorize")
    );
    assert_eq!(metadata["token_endpoint"], format!("{PUBLIC}/token"));
    assert_eq!(
        metadata["registration_endpoint"],
        format!("{PUBLIC}/register")
    );
    assert_eq!(
        metadata["code_challenge_methods_supported"],
        json!(["S256"])
    );

    let resource = body_json(
        app.clone()
            .oneshot(get_with("/.well-known/oauth-protected-resource/mcp", &[]))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(resource["resource"], format!("{PUBLIC}/mcp"));
    assert_eq!(resource["authorization_servers"], json!([PUBLIC]));

    let response = app
        .clone()
        .oneshot(post_json(
            "/register",
            &json!({"client_name": "Claude", "redirect_uris": [REDIRECT], "token_endpoint_auth_method": "none"}),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    let registered = body_json(response).await;
    let client_id = registered["client_id"].as_str().unwrap().to_owned();
    assert_eq!(registered["scope"], "rabclip");
    assert!(registered["client_secret"].as_str().unwrap().len() >= 16);
    let stored = state
        .lock()
        .unwrap()
        .clients
        .get(&client_id)
        .cloned()
        .unwrap();
    assert_eq!(stored["scope"], "rabclip");

    let (verifier, challenge) = pkce();
    let mut url = url::Url::parse(&format!("{PUBLIC}/authorize")).unwrap();
    url.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", &client_id)
        .append_pair("redirect_uri", REDIRECT)
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("state", "xyz");
    let response = app
        .clone()
        .oneshot(get_with(
            &format!("/authorize?{}", url.query().unwrap()),
            &[],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FOUND);
    let location = response
        .headers()
        .get("location")
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    assert!(
        location.starts_with(&format!("{APP}/oauth/consent?request=req-1")),
        "{location}"
    );
    let pending = state
        .lock()
        .unwrap()
        .clients
        .get("pending-request")
        .cloned()
        .unwrap();
    assert_eq!(pending["client_id"], client_id);
    assert_eq!(pending["code_challenge"], challenge);

    // Stand in for the web app approving the request.
    let expires_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
        + 600.0;
    state.lock().unwrap().codes.insert(
        "code-1".to_owned(),
        json!({
            "client_id": client_id,
            "redirect_uri": REDIRECT,
            "redirect_uri_provided_explicitly": true,
            "code_challenge": challenge,
            "expires_at": expires_at,
        }),
    );

    let wrong = app
        .clone()
        .oneshot(form(&[
            ("grant_type", "authorization_code"),
            ("client_id", &client_id),
            ("code", "code-1"),
            ("code_verifier", "wrong-verifier"),
            ("redirect_uri", REDIRECT),
        ]))
        .await
        .unwrap();
    assert_eq!(wrong.status(), StatusCode::BAD_REQUEST);
    assert_eq!(body_json(wrong).await["error"], "invalid_grant");

    let response = app
        .clone()
        .oneshot(form(&[
            ("grant_type", "authorization_code"),
            ("client_id", &client_id),
            ("code", "code-1"),
            ("code_verifier", &verifier),
            ("redirect_uri", REDIRECT),
        ]))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers().get("cache-control").unwrap(), "no-store");
    let issued = body_json(response).await;
    assert_eq!(issued["access_token"], "sk_oauth_issued");
    assert_eq!(issued["token_type"], "Bearer");
    assert_eq!(issued["scope"], "rabclip");
    assert!(issued.get("refresh_token").is_none());
    assert!(issued.get("expires_in").is_none());

    // The issued key works as a Bearer token on the MCP endpoint.
    let response = app
        .oneshot(post_json_with(
            "/mcp",
            &json!({
                "jsonrpc": "2.0",
                "id": 9,
                "method": "tools/call",
                "params": {"name": "rabclip_billing_summary", "arguments": {}},
            }),
            &[("authorization", "Bearer sk_oauth_issued")],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    assert!(body["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("\"plan\": \"pro\""));
}

#[tokio::test]
async fn oauth_registration_and_token_are_rate_limited() {
    let (api, state) = start_mock().await;
    state.lock().unwrap().rate_limit = 2;
    let app = build_app(oauth_settings(&api));
    let body = json!({"redirect_uris": [REDIRECT]});

    for _ in 0..2 {
        let response = app
            .clone()
            .oneshot(post_json("/register", &body))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
    }
    let limited = app
        .clone()
        .oneshot(post_json("/register", &body))
        .await
        .unwrap();
    assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(limited.headers().get("retry-after").unwrap(), "30");

    let unauthenticated = app
        .clone()
        .oneshot(form(&[("grant_type", "refresh_token")]))
        .await
        .unwrap();
    assert_eq!(unauthenticated.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn oauth_is_off_without_the_secret() {
    let (api, _state) = start_mock().await;
    let app = build_app(http_settings(&api));
    let response = app
        .clone()
        .oneshot(get_with("/.well-known/oauth-authorization-server", &[]))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(body_json(response).await["error"], "oauth_not_supported");

    let response = app
        .oneshot(post_json("/register", &json!({})))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn oauth_401_challenge_points_at_resource_metadata() {
    let (api, _state) = start_mock().await;
    let app = build_app(oauth_settings(&api));

    for (request, suffix) in [
        (
            post_json(
                "/mcp",
                &json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"}),
            ),
            "/mcp",
        ),
        (
            post_json(
                "/sse",
                &json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"}),
            ),
            "/sse",
        ),
        (get_with("/sse", &[("accept", "text/event-stream")]), "/sse"),
        (
            post_json(
                "/",
                &json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"}),
            ),
            "",
        ),
    ] {
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        let challenge = response
            .headers()
            .get("www-authenticate")
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        assert!(
            challenge.contains(&format!(
                "resource_metadata=\"{PUBLIC}/.well-known/oauth-protected-resource{suffix}\""
            )),
            "{challenge}"
        );
        let body = body_json(response).await;
        assert!(body["setup"].get("connectors").is_some());
    }
}
