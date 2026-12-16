//! Trace ids and the authenticated user attached to a request.
//!
//! The Python backend keeps these in `contextvars`; Rust keeps them in a
//! task-local scoped around each request, so logs written anywhere in the
//! request future can read them without threading arguments through.

use std::sync::Mutex;

use uuid::Uuid;

pub const TRACE_HEADER: &str = "x-trace-id";
pub const DEFAULT_TRACE_ID: &str = "-";

tokio::task_local! {
    static REQUEST_CONTEXT: RequestContext;
}

#[derive(Debug)]
struct RequestContext {
    trace_id: String,
    user_id: Mutex<Option<String>>,
}

/// Run `future` with a fresh request context carrying `trace_id`.
pub async fn with_request_context<F, T>(trace_id: String, future: F) -> T
where
    F: std::future::Future<Output = T>,
{
    let context = RequestContext {
        trace_id,
        user_id: Mutex::new(None),
    };
    REQUEST_CONTEXT.scope(context, future).await
}

pub fn get_trace_id() -> String {
    REQUEST_CONTEXT
        .try_with(|context| context.trace_id.clone())
        .unwrap_or_else(|_| DEFAULT_TRACE_ID.to_string())
}

pub fn get_user_id() -> Option<String> {
    REQUEST_CONTEXT
        .try_with(|context| context.user_id.lock().ok().and_then(|value| value.clone()))
        .ok()
        .flatten()
}

/// Attach the authenticated user to the current request's logs.
pub fn set_user_id(user_id: Option<String>) {
    let _ = REQUEST_CONTEXT.try_with(|context| {
        if let Ok(mut slot) = context.user_id.lock() {
            *slot = user_id;
        }
    });
}

pub fn bind_request_user(user_id: &str) {
    set_user_id(Some(user_id.to_string()));
}

pub fn generate_trace_id() -> String {
    Uuid::new_v4().simple().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trace_id_is_hex_and_32_chars() {
        let trace_id = generate_trace_id();
        assert_eq!(trace_id.len(), 32);
        assert!(trace_id.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[tokio::test]
    async fn context_carries_trace_and_user() {
        with_request_context("trace-1".to_string(), async {
            assert_eq!(get_trace_id(), "trace-1");
            assert_eq!(get_user_id(), None);
            bind_request_user("user-1");
            assert_eq!(get_user_id().as_deref(), Some("user-1"));
            set_user_id(None);
            assert_eq!(get_user_id(), None);
        })
        .await;

        // Outside the scope the Python defaults apply.
        assert_eq!(get_trace_id(), DEFAULT_TRACE_ID);
        assert_eq!(get_user_id(), None);
    }
}
