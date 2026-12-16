//! RabClip backend library.
//!
//! The crate is a faithful port of the Python backend, module by module. The
//! Axum server currently exposes the health surface; routes, repositories and
//! workers are added as their Python counterparts are ported.

pub mod admin_auth;
pub mod analytics;
pub mod api;
pub mod auth;
pub mod billing;
pub mod broll;
pub mod caption_templates;
pub mod clip_archive;
pub mod clip_cleanup;
pub mod clip_duration;
pub mod clip_editor;
pub mod clip_openings;
pub mod clip_source_map;
pub mod config;
pub mod download_progress;
pub mod edit_style;
pub mod emoji_captions;
pub mod feature_flags;
pub mod font_registry;
pub mod hermes_webhook;
pub mod local_volume;
pub mod media;
pub mod migrations;
pub mod observability;
pub mod progress;
pub mod repositories;
pub mod runtime_settings;
pub mod source_identity;
pub mod source_range;
pub mod source_status;
pub mod source_submission;
pub mod sql_statements;
pub mod worker;
pub mod workflows;
