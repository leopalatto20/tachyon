use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use tokio_util::sync::CancellationToken;

/// In-process registry of cooperative cancellation tokens keyed by local `workflow_jobs.id`.
///
/// Job executors (`RunJobWorkflow`) obtain a token with [`token`](Self::token) and watch it;
/// Webhook Ingress fires it when GitHub reports the job `completed` with conclusion `cancelled`.
#[derive(Clone, Default)]
pub struct JobCancellationRegistry {
    tokens: Arc<Mutex<HashMap<i64, CancellationToken>>>,
}

impl JobCancellationRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Return the job's token, registering a fresh one if none exists yet.
    ///
    /// A cancellation that arrives before registration is not remembered, so executors must
    /// re-read the job's status after calling this and stop if it is already terminal.
    #[must_use]
    pub fn token(&self, workflow_job_id: i64) -> CancellationToken {
        self.tokens
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(workflow_job_id)
            .or_default()
            .clone()
    }

    /// Fire and forget the job's token. Returns `true` when a registered executor was signalled.
    pub fn cancel(&self, workflow_job_id: i64) -> bool {
        let token = self
            .tokens
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&workflow_job_id);

        match token {
            Some(token) => {
                token.cancel();
                true
            }
            None => false,
        }
    }

    /// Drop the job's token once its executor finishes, without cancelling it.
    pub fn release(&self, workflow_job_id: i64) {
        self.tokens
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&workflow_job_id);
    }

    #[must_use]
    pub fn is_registered(&self, workflow_job_id: i64) -> bool {
        self.tokens
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains_key(&workflow_job_id)
    }
}

#[cfg(test)]
mod tests {
    use super::JobCancellationRegistry;

    #[test]
    fn cancel_fires_registered_token_and_forgets_it() {
        let registry = JobCancellationRegistry::new();
        let token = registry.token(7);
        assert!(!token.is_cancelled());

        assert!(registry.cancel(7));
        assert!(token.is_cancelled());
        assert!(!registry.is_registered(7));
        assert!(!registry.cancel(7));
    }

    #[test]
    fn release_forgets_token_without_cancelling() {
        let registry = JobCancellationRegistry::new();
        let token = registry.token(9);
        assert!(registry.token(9).is_cancelled() == token.is_cancelled());

        registry.release(9);
        assert!(!token.is_cancelled());
        assert!(!registry.is_registered(9));
    }
}
