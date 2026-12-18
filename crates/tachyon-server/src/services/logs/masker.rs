use std::collections::BTreeSet;

/// Redaction placeholder replacing masked secret values before NVMe persistence or SSE fan-out.
pub const REDACTION_MASK: &str = "***";

const ADD_MASK_DIRECTIVE: &str = "::add-mask::";
/// Minimum byte length for a registered secret so short env values like `"1"` or `"0"`
/// do not corrupt timestamps, exit codes, and ordinary log lines.
const MIN_SECRET_LEN: usize = 4;

/// Per-job secret masker that redacts injected credentials (JIT config, proxy tokens, extra env)
/// and dynamically registered `::add-mask::<secret>` workflow commands before persistence or streaming.
#[derive(Clone, Debug, Default)]
pub struct SecretMasker {
    secrets: BTreeSet<String>,
    /// Cached secrets sorted by descending byte length so longer secrets redact before shorter prefixes.
    ordered: Vec<String>,
}

impl SecretMasker {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a secret string to be redacted from all subsequent log lines for this job.
    pub fn register_secret(&mut self, secret: &str) {
        let trimmed = secret.trim_matches(['\r', '\n']);
        if trimmed.len() < MIN_SECRET_LEN {
            return;
        }
        if self.secrets.insert(trimmed.to_owned()) {
            self.rebuild_order();
        }
    }

    /// Register multiple secrets at once.
    pub fn register_secrets<I, S>(&mut self, secrets: I)
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut changed = false;
        for secret in secrets {
            let trimmed = secret.as_ref().trim_matches(['\r', '\n']);
            if trimmed.len() >= MIN_SECRET_LEN && self.secrets.insert(trimmed.to_owned()) {
                changed = true;
            }
        }
        if changed {
            self.rebuild_order();
        }
    }

    /// Inspect a raw log line for `::add-mask::<value>` directives, register any discovered secret,
    /// and return the fully redacted line.
    #[must_use]
    pub fn mask_line(&mut self, line: &str) -> String {
        let mut working = line.to_owned();

        if let Some(directive_pos) = working.find(ADD_MASK_DIRECTIVE) {
            let value_start = directive_pos + ADD_MASK_DIRECTIVE.len();
            let raw_secret = working[value_start..].trim_matches(['\r', '\n']);
            if !raw_secret.is_empty() {
                self.register_secret(raw_secret);
            }
            // Replace the directive's argument immediately so the raw value never leaks even if
            // it contained whitespace or control characters.
            working.replace_range(value_start.., REDACTION_MASK);
        }

        for secret in &self.ordered {
            if working.contains(secret.as_str()) {
                working = working.replace(secret.as_str(), REDACTION_MASK);
            }
        }

        working
    }

    fn rebuild_order(&mut self) {
        self.ordered = self.secrets.iter().cloned().collect();
        self.ordered
            .sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_injected_secrets_longest_first_and_add_mask_directives() {
        let mut masker = SecretMasker::new();
        masker.register_secret("tok_123");
        masker.register_secret("tok_123_super_secret");

        assert_eq!(
            masker.mask_line("using token tok_123_super_secret and tok_123"),
            "using token *** and ***"
        );

        assert_eq!(
            masker.mask_line("2026-12-17T08:00:00Z ::add-mask::my-dynamic-api-key"),
            "2026-12-17T08:00:00Z ::add-mask::***"
        );
        assert_eq!(
            masker.mask_line("Authorization: Bearer my-dynamic-api-key"),
            "Authorization: Bearer ***"
        );
    }
}
