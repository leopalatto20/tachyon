//! Consolidated integration test binary for `tachyon-server`.
//!
//! Compiling all integration test suites into a single binary avoids recompiling
//! `tests/common` and relinking `app` + `laravel-rust` once per test file, and
//! allows every suite to execute in parallel inside a single process.

#[path = "../common/mod.rs"]
mod common;

mod api;
mod architecture;
mod black_box_http;
mod cache_server;
mod control_plane_api;
mod database_schema_and_models;
mod github_credential_broker;
mod github_webhooks;
mod https_proxy;
mod local_node_bootstrap;
mod log_pipeline;
mod repositories_api;
mod shell_routes;
mod supervised_daemon;
mod welcome;
