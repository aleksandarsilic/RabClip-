//! Minimal, protocol-compatible MCP JSON-RPC handling.
//!
//! The server supports the requests MCP clients use in practice: `initialize`,
//! `tools/list`, `tools/call`, ping, and the usual empty discovery methods.

use serde_json::{json, Map, Value};

use crate::client::RabClipClient;
use crate::config::Settings;
use crate::tools;

pub const SERVER_NAME: &str = "rabclip_mcp";
pub const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const DEFAULT_PROTOCOL_VERSION: &str = "2025-06-18";

fn request_id(request: &Value) -> Option<Value> {
    match request.get("id") {
        Some(Value::Null) | None => None,
        Some(id) => Some(id.clone()),
    }
}

fn success(id: Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn failure(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn tool_list() -> Value {
    let tools: Vec<Value> = tools::tools()
        .into_iter()
        .map(|tool| {
            json!({
                "name": tool.name,
                "description": tool.description,
                "inputSchema": tool.input_schema,
                "annotations": tool.annotations,
            })
        })
        .collect();
    json!({"tools": tools})
}

pub async fn handle_request(
    settings: &Settings,
    access_token: Option<&str>,
    request: &Value,
) -> Option<Value> {
    let id = request_id(request)?;
    let method = request
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let params = request
        .get("params")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();

    let result = match method {
        "initialize" => {
            let protocol = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or(DEFAULT_PROTOCOL_VERSION);
            Ok(json!({
                "protocolVersion": protocol,
                "capabilities": {
                    "tools": {"listChanged": false},
                },
                "serverInfo": {
                    "name": SERVER_NAME,
                    "version": SERVER_VERSION,
                },
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => Ok(tool_list()),
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return Some(failure(id, -32602, "Missing tool name"));
            };
            if !tools::tool_names().contains(&name) {
                return Some(failure(id, -32602, &format!("Unknown tool: {name}")));
            }
            let arguments = params
                .get("arguments")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            let client = match access_token {
                Some(token) => RabClipClient::with_token(settings.clone(), token),
                None => RabClipClient::new(settings.clone()),
            };
            let text = tools::call_tool(name, &arguments, &client).await;
            Ok(json!({
                "content": [{"type": "text", "text": text}],
                "isError": false,
            }))
        }
        "resources/list" => Ok(json!({"resources": []})),
        "resources/templates/list" => Ok(json!({"resourceTemplates": []})),
        "prompts/list" => Ok(json!({"prompts": []})),
        "logging/setLevel" => Ok(json!({})),
        "completion/complete" => {
            Ok(json!({"completion": {"values": [], "total": 0, "hasMore": false}}))
        }
        _ => Err((-32601, format!("Method not found: {method}"))),
    };

    match result {
        Ok(result) => Some(success(id, result)),
        Err((code, message)) => Some(failure(id, code, &message)),
    }
}

pub async fn handle_body(
    settings: &Settings,
    access_token: Option<&str>,
    body: &Value,
) -> Option<Value> {
    if let Value::Array(requests) = body {
        let mut responses = Vec::new();
        for request in requests {
            if let Some(response) = handle_request(settings, access_token, request).await {
                responses.push(response);
            }
        }
        if responses.is_empty() {
            None
        } else {
            Some(Value::Array(responses))
        }
    } else {
        handle_request(settings, access_token, body).await
    }
}

pub fn is_initialize(body: &Value) -> bool {
    let check =
        |request: &Value| request.get("method").and_then(Value::as_str) == Some("initialize");
    match body {
        Value::Array(requests) => requests.iter().any(check),
        request => check(request),
    }
}

pub fn notification(method: &str) -> Value {
    json!({"jsonrpc": "2.0", "method": method})
}

pub fn text_result(text: impl Into<String>) -> Value {
    json!({
        "content": [{"type": "text", "text": text.into()}],
        "isError": false,
    })
}

#[allow(dead_code)]
pub fn empty_params() -> Map<String, Value> {
    Map::new()
}
