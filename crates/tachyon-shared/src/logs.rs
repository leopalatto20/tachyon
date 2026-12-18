use serde::{Deserialize, Serialize};

/// Origin of a persisted or streamed job log line.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogSource {
    Wiretap,
    ContainerStdout,
    ContainerStderr,
    System,
}

/// Lifecycle status of a step tracked in a job's sparse log index.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepLogStatus {
    InProgress,
    Completed,
    Failed,
}

/// One masked, sequence-numbered log line persisted on NVMe and streamed over SSE.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct JobLogLine {
    pub seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step_number: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step_name: Option<String>,
    pub source: LogSource,
    pub timestamp: String,
    pub line: String,
}

/// Summary of a single step's indexed log range within a job's NVMe log file.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct JobLogStepSummary {
    pub step_number: i64,
    pub step_name: String,
    pub status: StepLogStatus,
    pub line_count: u64,
    pub first_seq: u64,
    pub last_seq: u64,
}

/// Response payload for `GET /api/v1/jobs/:id/logs`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct JobLogsResponse {
    pub job_id: i64,
    pub total_lines: u64,
    pub truncated: bool,
    pub steps: Vec<JobLogStepSummary>,
    pub lines: Vec<JobLogLine>,
}

/// Terminal SSE `complete` event payload emitted once a job settles.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct JobLogStreamComplete {
    pub job_id: i64,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conclusion: Option<String>,
    pub last_seq: u64,
}

/// Summary returned by scheduled or manual NVMe log retention pruning.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct LogPruneResponse {
    pub removed_files: u64,
    pub reclaimed_bytes: u64,
    pub retained_files: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn job_logs_response_round_trips_json() {
        let payload = JobLogsResponse {
            job_id: 42,
            total_lines: 2,
            truncated: false,
            steps: vec![JobLogStepSummary {
                step_number: 1,
                step_name: "Test".to_owned(),
                status: StepLogStatus::Failed,
                line_count: 2,
                first_seq: 1,
                last_seq: 2,
            }],
            lines: vec![
                JobLogLine {
                    seq: 1,
                    step_number: Some(1),
                    step_name: Some("Test".to_owned()),
                    source: LogSource::Wiretap,
                    timestamp: "2026-12-17T08:00:00Z".to_owned(),
                    line: "running tests".to_owned(),
                },
                JobLogLine {
                    seq: 2,
                    step_number: Some(1),
                    step_name: Some("Test".to_owned()),
                    source: LogSource::ContainerStderr,
                    timestamp: "2026-12-17T08:00:01Z".to_owned(),
                    line: "assertion failed".to_owned(),
                },
            ],
        };

        let json = serde_json::to_string(&payload).expect("serialize");
        let decoded: JobLogsResponse = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(decoded, payload);
    }
}
