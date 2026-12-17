use std::collections::HashSet;

use thiserror::Error;

pub const MAX_REPOSITORY_LABELS: usize = 32;
pub const MAX_LABEL_LENGTH: usize = 100;

/// Validation failures when parsing a repository's configured runner labels.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum LabelError {
    #[error("labels must not be blank")]
    Blank,
    #[error("labels must be at most {MAX_LABEL_LENGTH} characters")]
    TooLong,
    #[error("at most {MAX_REPOSITORY_LABELS} labels are allowed")]
    TooMany,
}

/// Canonical, case-insensitive form of a runner label (`X64` = `x86_64` = `amd64`, `ARM64` = `aarch64`).
#[must_use]
pub fn canonical_label(label: &str) -> String {
    let lower = label.trim().to_lowercase();
    match lower.as_str() {
        "x86_64" | "amd64" => "x64".to_owned(),
        "aarch64" => "arm64".to_owned(),
        _ => lower,
    }
}

/// Whether every requested job label is offered by the node or the repository (`job ⊆ node ∪ repo`).
#[must_use]
pub fn labels_satisfied(job_labels: &[String], node_labels: &[String], repo_labels: &[String]) -> bool {
    let offered: HashSet<String> = node_labels
        .iter()
        .chain(repo_labels)
        .map(|label| canonical_label(label))
        .collect();

    job_labels.iter().all(|label| offered.contains(&canonical_label(label)))
}

/// Validated, trimmed, case-insensitively deduplicated set of repository runner labels.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunnerLabels(Vec<String>);

impl RunnerLabels {
    /// Parse and validate a list of repository labels: trims whitespace, rejects blank or
    /// oversized labels, deduplicates case-insensitively while preserving first-seen casing,
    /// and enforces the maximum label count.
    pub fn parse(raw: Vec<String>) -> Result<Self, LabelError> {
        let mut seen = HashSet::new();
        let mut labels = Vec::new();
        for label in raw {
            let trimmed = label.trim();
            if trimmed.is_empty() {
                return Err(LabelError::Blank);
            }
            if trimmed.chars().count() > MAX_LABEL_LENGTH {
                return Err(LabelError::TooLong);
            }
            if seen.insert(trimmed.to_lowercase()) {
                labels.push(trimmed.to_owned());
            }
        }
        if labels.len() > MAX_REPOSITORY_LABELS {
            return Err(LabelError::TooMany);
        }
        Ok(Self(labels))
    }

    #[must_use]
    pub fn into_vec(self) -> Vec<String> {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::{LabelError, MAX_LABEL_LENGTH, MAX_REPOSITORY_LABELS, RunnerLabels, canonical_label, labels_satisfied};

    fn labels(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn canonicalizes_architecture_aliases_case_insensitively() {
        assert_eq!(canonical_label("X64"), "x64");
        assert_eq!(canonical_label("x86_64"), "x64");
        assert_eq!(canonical_label("amd64"), "x64");
        assert_eq!(canonical_label("ARM64"), "arm64");
        assert_eq!(canonical_label("aarch64"), "arm64");
        assert_eq!(canonical_label(" Self-Hosted "), "self-hosted");
    }

    #[test]
    fn job_labels_must_be_subset_of_node_and_repo_labels() {
        let node = labels(&["self-hosted", "tachyon", "linux", "x86_64"]);
        let repo = labels(&["gpu"]);

        assert!(labels_satisfied(
            &labels(&["self-hosted", "Linux", "X64"]),
            &node,
            &repo
        ));
        assert!(labels_satisfied(&labels(&["self-hosted", "GPU"]), &node, &repo));
        assert!(labels_satisfied(&[], &node, &repo));
        assert!(!labels_satisfied(&labels(&["self-hosted", "ARM64"]), &node, &repo));
        assert!(!labels_satisfied(&labels(&["ubuntu-latest"]), &node, &repo));
    }

    #[test]
    fn runner_labels_trims_deduplicates_and_enforces_limits() {
        let parsed = RunnerLabels::parse(labels(&[" GPU ", "gpu", "large"])).expect("valid labels");
        assert_eq!(parsed.into_vec(), labels(&["GPU", "large"]));

        assert_eq!(RunnerLabels::parse(labels(&["  "])), Err(LabelError::Blank));
        assert_eq!(
            RunnerLabels::parse(vec!["a".repeat(MAX_LABEL_LENGTH + 1)]),
            Err(LabelError::TooLong)
        );
        let too_many: Vec<String> = (0..=MAX_REPOSITORY_LABELS).map(|i| format!("label-{i}")).collect();
        assert_eq!(RunnerLabels::parse(too_many), Err(LabelError::TooMany));
    }
}
