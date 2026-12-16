//! Workflow failures: rejected at the API, or raised in the worker.

use serde_json::{Map, Value};
use std::fmt;

/// Rejected at the API before anything is charged.
///
/// `status` is 422, or 403 for WORKFLOW_NOT_AVAILABLE. `details` carries extra
/// fields for the client (for example `max_parts`) and is merged into the
/// response body next to `code` and `message`.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkflowRequestError {
    pub code: String,
    pub message: String,
    pub status: u16,
    pub details: Map<String, Value>,
}

impl WorkflowRequestError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            status: 422,
            details: Map::new(),
        }
    }

    pub fn with_status(mut self, status: u16) -> Self {
        self.status = status;
        self
    }

    pub fn with_details(mut self, details: Map<String, Value>) -> Self {
        self.details = details;
        self
    }

    /// The HTTPException `detail` body.
    pub fn to_detail(&self) -> Value {
        let mut detail = self.details.clone();
        // The real code and message always win over an accidental same-named detail.
        detail.insert("code".to_string(), Value::String(self.code.clone()));
        detail.insert("message".to_string(), Value::String(self.message.clone()));
        Value::Object(detail)
    }
}

impl fmt::Display for WorkflowRequestError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for WorkflowRequestError {}

/// A worker failure the creator can be told about, without exposing internals.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WorkflowErrorCode {
    SourceTooShort,
    NoStory,
    TopicNotFound,
    RecapUnsupported,
    TrailerUnbuildable,
    AnalysisIncomplete,
    PlanFailed,
    RenderIncomplete,
    TranscriptUntimed,
}

impl WorkflowErrorCode {
    pub const ALL: [Self; 9] = [
        Self::SourceTooShort,
        Self::NoStory,
        Self::TopicNotFound,
        Self::RecapUnsupported,
        Self::TrailerUnbuildable,
        Self::AnalysisIncomplete,
        Self::PlanFailed,
        Self::RenderIncomplete,
        Self::TranscriptUntimed,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::SourceTooShort => "source_too_short",
            Self::NoStory => "no_story",
            Self::TopicNotFound => "topic_not_found",
            Self::RecapUnsupported => "recap_unsupported",
            Self::TrailerUnbuildable => "trailer_unbuildable",
            Self::AnalysisIncomplete => "analysis_incomplete",
            Self::PlanFailed => "plan_failed",
            Self::RenderIncomplete => "render_incomplete",
            Self::TranscriptUntimed => "transcript_untimed",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|known| known.as_str() == code)
    }
}

impl fmt::Display for WorkflowErrorCode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Raised in the worker for a user-facing failure.
///
/// `message` is English, shown as the task's progress message. `code` is stored
/// as the task's `error_code` and in `workflow_plan.error`, so the UI can
/// localize it and offer a next step from `details` (for example suggested
/// topics).
#[derive(Debug, Clone, PartialEq)]
pub struct WorkflowError {
    pub code: WorkflowErrorCode,
    pub message: String,
    pub details: Option<Map<String, Value>>,
}

impl WorkflowError {
    pub fn new(code: WorkflowErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            details: None,
        }
    }

    pub fn with_details(mut self, details: Map<String, Value>) -> Self {
        self.details = Some(details);
        self
    }

    pub fn code_str(&self) -> &'static str {
        self.code.as_str()
    }
}

impl fmt::Display for WorkflowError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for WorkflowError {}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn request_errors_default_to_422_and_merge_details() {
        let mut details = Map::new();
        details.insert("min_source_seconds".to_string(), json!(180));
        let error = WorkflowRequestError::new("SOURCE_TOO_SHORT_FOR_RECAP", "Too short.")
            .with_details(details);

        assert_eq!(error.status, 422);
        assert_eq!(error.to_string(), "Too short.");
        assert_eq!(
            error.to_detail(),
            json!({
                "min_source_seconds": 180,
                "code": "SOURCE_TOO_SHORT_FOR_RECAP",
                "message": "Too short.",
            })
        );
    }

    #[test]
    fn detail_code_and_message_override_stored_ones() {
        let mut details = Map::new();
        details.insert("code".to_string(), json!("FAKE"));
        details.insert("message".to_string(), json!("fake"));
        details.insert("max_parts".to_string(), json!(3));
        let error = WorkflowRequestError::new("TOO_MANY_PARTS", "Choose fewer.")
            .with_status(403)
            .with_details(details);

        let detail = error.to_detail();
        assert_eq!(detail["code"], json!("TOO_MANY_PARTS"));
        assert_eq!(detail["message"], json!("Choose fewer."));
        assert_eq!(detail["max_parts"], json!(3));
    }

    #[test]
    fn workflow_error_codes_round_trip() {
        assert_eq!(WorkflowErrorCode::ALL.len(), 9);
        for code in WorkflowErrorCode::ALL {
            assert_eq!(WorkflowErrorCode::from_code(code.as_str()), Some(code));
        }
        assert_eq!(WorkflowErrorCode::from_code("unknown"), None);
        assert_eq!(
            WorkflowErrorCode::from_code("transcript_untimed"),
            Some(WorkflowErrorCode::TranscriptUntimed)
        );
    }

    #[test]
    fn workflow_errors_keep_their_message_and_details() {
        let mut details = Map::new();
        details.insert("topics".to_string(), json!(["one", "two"]));
        let error = WorkflowError::new(WorkflowErrorCode::TopicNotFound, "Nothing matched.")
            .with_details(details);

        assert_eq!(error.code_str(), "topic_not_found");
        assert_eq!(error.to_string(), "Nothing matched.");
        assert_eq!(
            error
                .details
                .as_ref()
                .and_then(|details| details.get("topics")),
            Some(&json!(["one", "two"]))
        );
    }
}
