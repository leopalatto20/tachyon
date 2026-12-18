use std::collections::HashSet;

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
    if job_labels.is_empty() {
        return true;
    }

    let offered: HashSet<String> = node_labels
        .iter()
        .chain(repo_labels)
        .map(|label| canonical_label(label))
        .collect();

    job_labels.iter().all(|label| offered.contains(&canonical_label(label)))
}

#[cfg(test)]
mod tests {
    use super::{canonical_label, labels_satisfied};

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
}
