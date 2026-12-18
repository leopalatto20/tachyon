use serde::{Deserialize, Serialize};

/// Overall service health status returned by `/api/v1/health`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HealthStatus {
    Ok,
    Degraded,
}

/// Wire-format health check payload shared between `tachyon-server` and `tachyon-cli`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthResponse {
    pub status: HealthStatus,
    pub service: String,
    pub version: String,
}

impl HealthResponse {
    #[must_use]
    pub fn ok(service: impl Into<String>, version: impl Into<String>) -> Self {
        Self {
            status: HealthStatus::Ok,
            service: service.into(),
            version: version.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{HealthResponse, HealthStatus};

    #[test]
    fn health_response_round_trips_as_json() {
        let payload = HealthResponse::ok("tachyon-server", "0.1.0");

        let json = serde_json::to_value(&payload).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "status": "ok",
                "service": "tachyon-server",
                "version": "0.1.0",
            })
        );

        let decoded: HealthResponse = serde_json::from_value(json).unwrap();
        assert_eq!(decoded, payload);
        assert_eq!(decoded.status, HealthStatus::Ok);
    }
}
