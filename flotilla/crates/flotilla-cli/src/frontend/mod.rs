//! CLI clients shared by the operator executable and the pushed vessel CLI.
pub mod allocations;
pub mod archive;
pub mod artifact;
pub mod attach;
pub mod complete;
pub mod connection;
pub mod daemon_http;
pub mod hooks;
pub mod logs;
pub mod manifest;
pub mod mcp;
pub mod resource;
pub mod session_log;
pub mod table;
pub mod targets;
pub mod verbs;
pub use resource::dispatch;
