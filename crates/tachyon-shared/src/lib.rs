//! Minimal shared kernel for Tachyon API and error DTOs.
//!
//! Boundary rule: `tachyon-shared` MUST remain a pure data/contract crate with
//! no web framework, database, or async runtime dependencies.

mod error;
mod health;

pub use error::{ApiErrorCode, ApiErrorResponse};
pub use health::{HealthResponse, HealthStatus};
