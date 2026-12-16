//! Rust implementation of the RabClip MCP server.
//!
//! The binary (`rabclip-mcp`) speaks the Model Context Protocol over stdio or
//! Streamable HTTP/legacy SSE, and talks to the RabClip REST API.

pub mod auth;
pub mod client;
pub mod config;
pub mod http_app;
pub mod oauth;
pub mod protocol;
pub mod tools;

pub use config::Settings;
