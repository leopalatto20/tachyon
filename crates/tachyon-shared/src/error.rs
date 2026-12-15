use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Machine-readable error categories shared between `tachyon-server` and `tachyon-cli`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApiErrorCode {
    InvalidRequest,
    Unauthenticated,
    Forbidden,
    NotFound,
    Conflict,
    Internal,
}

/// Wire-format error payload returned by HTTP API endpoints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Error)]
#[error("{message}")]
pub struct ApiErrorResponse {
    pub code: ApiErrorCode,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<String>,
}

impl ApiErrorResponse {
    #[must_use]
    pub fn new(code: ApiErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            details: None,
        }
    }

    #[must_use]
    pub fn with_details(mut self, details: impl Into<String>) -> Self {
        self.details = Some(details.into());
        self
    }
}

#[cfg(test)]
mod tests {
    use super::{ApiErrorCode, ApiErrorResponse};

    #[test]
    fn error_response_omits_empty_details_on_wire() {
        let error = ApiErrorResponse::new(ApiErrorCode::NotFound, "resource missing");

        let json = serde_json::to_value(&error).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "code": "not_found",
                "message": "resource missing",
            })
        );

        let decoded: ApiErrorResponse = serde_json::from_value(json).unwrap();
        assert_eq!(decoded, error);
        assert_eq!(decoded.to_string(), "resource missing");
    }

    #[test]
    fn error_response_preserves_details_on_round_trip() {
        let error =
            ApiErrorResponse::new(ApiErrorCode::InvalidRequest, "validation failed").with_details("name is required");

        let raw = serde_json::to_string(&error).unwrap();
        let decoded: ApiErrorResponse = serde_json::from_str(&raw).unwrap();

        assert_eq!(decoded, error);
        assert_eq!(decoded.details.as_deref(), Some("name is required"));
    }
}
