use std::fmt;

/// Local database primary key for a `github_installations` row (`github_installations.id`
/// and `repositories.github_installation_id` foreign key).
///
/// Distinct from [`GitHubInstallationId`] (GitHub's external installation ID) so the two
/// can never be accidentally swapped at compile time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LocalInstallationId(i64);

impl LocalInstallationId {
    #[must_use]
    pub const fn new(id: i64) -> Self {
        Self(id)
    }

    #[must_use]
    pub const fn get(self) -> i64 {
        self.0
    }
}

impl fmt::Display for LocalInstallationId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// GitHub's external installation identifier (`github_installations.github_installation_id`
/// and `/app/installations/{id}/...` REST endpoints).
///
/// Distinct from [`LocalInstallationId`] (the local SQLite/Postgres row ID).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GitHubInstallationId(i64);

impl GitHubInstallationId {
    #[must_use]
    pub const fn new(id: i64) -> Self {
        Self(id)
    }

    #[must_use]
    pub const fn get(self) -> i64 {
        self.0
    }
}

impl fmt::Display for GitHubInstallationId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Positive GitHub App identifier (`github_apps.app_id` and JWT `iss` claim).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GitHubAppId(i64);

impl GitHubAppId {
    /// Parse a positive GitHub App ID. Returns `None` for zero or negative values.
    #[must_use]
    pub const fn parse(id: i64) -> Option<Self> {
        if id > 0 { Some(Self(id)) } else { None }
    }

    #[must_use]
    pub const fn get(self) -> i64 {
        self.0
    }
}

impl fmt::Display for GitHubAppId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// GitHub's external repository identifier (`repositories.github_repo_id`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GitHubRepoId(i64);

impl GitHubRepoId {
    #[must_use]
    pub const fn new(id: i64) -> Self {
        Self(id)
    }

    #[must_use]
    pub const fn get(self) -> i64 {
        self.0
    }
}

impl fmt::Display for GitHubRepoId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// GitHub's external workflow run identifier (`workflow_jobs.github_run_id`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GitHubRunId(i64);

impl GitHubRunId {
    #[must_use]
    pub const fn new(id: i64) -> Self {
        Self(id)
    }

    #[must_use]
    pub const fn get(self) -> i64 {
        self.0
    }
}

impl fmt::Display for GitHubRunId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Local database primary key for a `runner_slots` row (`runner_slots.id`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RunnerSlotId(i64);

impl RunnerSlotId {
    #[must_use]
    pub const fn new(id: i64) -> Self {
        Self(id)
    }

    #[must_use]
    pub const fn get(self) -> i64 {
        self.0
    }
}

impl fmt::Display for RunnerSlotId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Local database primary key for a `workflow_jobs` row (`workflow_jobs.id`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WorkflowJobId(i64);

impl WorkflowJobId {
    #[must_use]
    pub const fn new(id: i64) -> Self {
        Self(id)
    }

    #[must_use]
    pub const fn get(self) -> i64 {
        self.0
    }
}

impl fmt::Display for WorkflowJobId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        GitHubAppId, GitHubInstallationId, GitHubRepoId, GitHubRunId, LocalInstallationId, RunnerSlotId, WorkflowJobId,
    };

    #[test]
    fn app_id_rejects_non_positive_values() {
        assert_eq!(GitHubAppId::parse(0), None);
        assert_eq!(GitHubAppId::parse(-42), None);
        assert_eq!(GitHubAppId::parse(12345).map(GitHubAppId::get), Some(12345));
    }

    #[test]
    fn id_newtypes_round_trip_and_format() {
        assert_eq!(LocalInstallationId::new(7).to_string(), "7");
        assert_eq!(GitHubInstallationId::new(9001).to_string(), "9001");
        assert_eq!(GitHubRepoId::new(501).to_string(), "501");
        assert_eq!(GitHubRunId::new(9001).to_string(), "9001");
        assert_eq!(RunnerSlotId::new(3).to_string(), "3");
        assert_eq!(WorkflowJobId::new(42).to_string(), "42");
    }
}
