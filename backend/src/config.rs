//! Runtime configuration for the RabClip backend.
//!
//! Mirrors the parts of `config.py` the API needs first: the database URL,
//! backend auth secret, CORS origins and the self-host / monetization switch.
//! Environment variables are read once at startup and can be overridden in
//! tests by constructing [`Config`] directly.

use std::env;
use std::sync::OnceLock;

pub const DEFAULT_DATABASE_URL: &str = "postgresql://localhost:5432/rabclip";
pub const DEFAULT_PORT: u16 = 8000;

#[derive(Debug, Clone)]
pub struct Config {
    pub database_url: String,
    pub database_pool_size: u32,
    pub database_max_overflow: u32,
    pub database_pool_timeout_seconds: u64,
    pub database_pool_recycle_seconds: u64,
    pub host: String,
    pub port: u16,
    pub self_host: bool,
    pub monetization_enabled: bool,
    pub backend_auth_secret: Option<String>,
    pub allow_unsigned_backend_auth: bool,
    pub auth_signature_ttl_seconds: i64,
    pub cors_origins: Vec<String>,
    pub redis_host: String,
    pub redis_port: u16,
    pub redis_password: Option<String>,
    pub temp_dir: String,
    pub rabclip_service: String,
    /// `WORKFLOWS_ACCESS`: `admins`, `all` or `off`.
    pub workflows_access: String,
    /// Lowercased addresses that admit their verified owner when access is `admins`.
    pub workflows_allowed_emails: Vec<String>,
    /// Workflows every user may make while access is `admins`.
    pub workflows_public: Vec<String>,
    pub default_processing_mode: String,
    pub max_video_duration: i64,
    pub pro_youtube_max_video_duration: i64,
    pub scale_youtube_max_video_duration: i64,
    pub team_youtube_max_video_duration: i64,
    pub max_video_upload_bytes: i64,
    pub pro_max_video_upload_bytes: i64,
    pub scale_max_video_upload_bytes: i64,
    pub team_max_video_upload_bytes: i64,
    pub pro_plan_minute_limit: i64,
    pub scale_plan_minute_limit: i64,
    pub team_plan_minute_limit: i64,
    pub team_extra_seat_minute_limit: i64,
    pub team_included_seats: i64,
    /// `REACTIONS_PROVIDER`: `off` unless reactions are configured.
    pub reactions_provider: String,
    pub giphy_api_key: Option<String>,
    /// Where the worker writes rendered clips. Falls back to `TEMP_DIR/clips`.
    pub clips_dir: Option<String>,
    /// Run the DB-polling render worker inside the API process.
    pub run_worker: bool,
    pub worker_poll_seconds: u64,
    pub render_jobs: usize,
    pub max_clips: usize,
    /// Local Whisper model for captions; `None` uses any supplied transcript.
    pub whisper_model: Option<String>,
    pub whisper_bin: Option<String>,
    /// `auto`, `cpp` or `python`.
    pub whisper_engine: String,
    /// `yt-dlp` executable used for remote links.
    pub yt_dlp: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            database_url: DEFAULT_DATABASE_URL.to_string(),
            database_pool_size: 5,
            database_max_overflow: 0,
            database_pool_timeout_seconds: 10,
            database_pool_recycle_seconds: 1800,
            host: "0.0.0.0".to_string(),
            port: DEFAULT_PORT,
            self_host: true,
            monetization_enabled: false,
            backend_auth_secret: None,
            allow_unsigned_backend_auth: false,
            auth_signature_ttl_seconds: 300,
            cors_origins: default_cors_origins(),
            redis_host: "localhost".to_string(),
            redis_port: 6379,
            redis_password: None,
            temp_dir: "temp".to_string(),
            rabclip_service: "backend".to_string(),
            workflows_access: "admins".to_string(),
            workflows_allowed_emails: Vec::new(),
            workflows_public: Vec::new(),
            default_processing_mode: "fast".to_string(),
            max_video_duration: 5400,
            pro_youtube_max_video_duration: 7200,
            scale_youtube_max_video_duration: 10800,
            team_youtube_max_video_duration: 10800,
            max_video_upload_bytes: 4_000_000_000,
            pro_max_video_upload_bytes: 60_000_000_000,
            scale_max_video_upload_bytes: 90_000_000_000,
            team_max_video_upload_bytes: 90_000_000_000,
            pro_plan_minute_limit: 600,
            scale_plan_minute_limit: 1500,
            team_plan_minute_limit: 3600,
            team_extra_seat_minute_limit: 900,
            team_included_seats: 3,
            reactions_provider: "off".to_string(),
            giphy_api_key: None,
            clips_dir: None,
            run_worker: true,
            worker_poll_seconds: 2,
            render_jobs: 4,
            max_clips: 5,
            whisper_model: None,
            whisper_bin: None,
            whisper_engine: "auto".to_string(),
            yt_dlp: "yt-dlp".to_string(),
        }
    }
}

impl Config {
    /// Read configuration from the process environment, loading `.env` first.
    pub fn from_env() -> Self {
        let _ = dotenvy::dotenv();

        let mut config = Config::default();
        config.database_url = database_url_from_env();
        config.database_pool_size =
            int_env("DATABASE_POOL_SIZE", config.database_pool_size as i64).max(1) as u32;
        config.database_max_overflow =
            int_env("DATABASE_MAX_OVERFLOW", config.database_max_overflow as i64).max(0) as u32;
        config.database_pool_timeout_seconds = int_env(
            "DATABASE_POOL_TIMEOUT_SECONDS",
            config.database_pool_timeout_seconds as i64,
        )
        .max(0) as u64;
        config.database_pool_recycle_seconds = int_env(
            "DATABASE_POOL_RECYCLE_SECONDS",
            config.database_pool_recycle_seconds as i64,
        )
        .max(0) as u64;
        config.host = optional_env("HOST").unwrap_or_else(|| config.host.clone());
        config.port = int_env("PORT", config.port as i64).clamp(1, u16::MAX as i64) as u16;
        config.self_host = bool_env("SELF_HOST", config.self_host);
        config.monetization_enabled = !config.self_host;
        config.backend_auth_secret = optional_env("BACKEND_AUTH_SECRET");
        config.allow_unsigned_backend_auth = bool_env(
            "ALLOW_UNSIGNED_BACKEND_AUTH",
            config.allow_unsigned_backend_auth,
        );
        config.auth_signature_ttl_seconds = int_env(
            "AUTH_SIGNATURE_TTL_SECONDS",
            config.auth_signature_ttl_seconds,
        );
        config.cors_origins = csv_env("CORS_ORIGINS", default_cors_origins());
        config.redis_host = optional_env("REDIS_HOST").unwrap_or_else(|| config.redis_host.clone());
        config.redis_port =
            int_env("REDIS_PORT", config.redis_port as i64).clamp(1, u16::MAX as i64) as u16;
        config.redis_password = optional_env("REDIS_PASSWORD");
        config.temp_dir = optional_env("TEMP_DIR").unwrap_or_else(|| config.temp_dir.clone());
        config.rabclip_service =
            optional_env("RABCLIP_SERVICE").unwrap_or_else(|| config.rabclip_service.clone());
        config.workflows_access = match optional_env("WORKFLOWS_ACCESS")
            .unwrap_or_else(|| config.workflows_access.clone())
            .to_ascii_lowercase()
            .as_str()
        {
            "all" => "all".to_string(),
            "off" => "off".to_string(),
            _ => "admins".to_string(),
        };
        config.workflows_allowed_emails = csv_env("WORKFLOWS_ALLOWED_EMAILS", Vec::new())
            .into_iter()
            .map(|email| email.to_ascii_lowercase())
            .collect();
        config.workflows_public = csv_env("WORKFLOWS_PUBLIC", Vec::new())
            .into_iter()
            .map(|name| name.to_ascii_lowercase())
            .collect();
        config.default_processing_mode = match optional_env("DEFAULT_PROCESSING_MODE")
            .unwrap_or_default()
            .as_str()
        {
            "balanced" => "balanced".to_string(),
            "quality" => "quality".to_string(),
            _ => "fast".to_string(),
        };
        config.max_video_duration = int_env("MAX_VIDEO_DURATION", config.max_video_duration);
        config.pro_youtube_max_video_duration = int_env(
            "PRO_YOUTUBE_MAX_VIDEO_DURATION",
            config.pro_youtube_max_video_duration,
        );
        config.scale_youtube_max_video_duration = int_env(
            "SCALE_YOUTUBE_MAX_VIDEO_DURATION",
            config.scale_youtube_max_video_duration,
        );
        config.team_youtube_max_video_duration = int_env(
            "TEAM_YOUTUBE_MAX_VIDEO_DURATION",
            config.team_youtube_max_video_duration,
        );
        config.max_video_upload_bytes =
            int_env("MAX_VIDEO_UPLOAD_BYTES", config.max_video_upload_bytes);
        config.pro_max_video_upload_bytes = int_env(
            "PRO_MAX_VIDEO_UPLOAD_BYTES",
            config.pro_max_video_upload_bytes,
        );
        config.scale_max_video_upload_bytes = int_env(
            "SCALE_MAX_VIDEO_UPLOAD_BYTES",
            config.scale_max_video_upload_bytes,
        );
        config.team_max_video_upload_bytes = int_env(
            "TEAM_MAX_VIDEO_UPLOAD_BYTES",
            config.team_max_video_upload_bytes,
        );
        config.pro_plan_minute_limit =
            int_env("PRO_PLAN_MINUTE_LIMIT", config.pro_plan_minute_limit);
        config.scale_plan_minute_limit =
            int_env("SCALE_PLAN_MINUTE_LIMIT", config.scale_plan_minute_limit);
        config.team_plan_minute_limit =
            int_env("TEAM_PLAN_MINUTE_LIMIT", config.team_plan_minute_limit);
        config.team_extra_seat_minute_limit = int_env(
            "TEAM_EXTRA_SEAT_MINUTE_LIMIT",
            config.team_extra_seat_minute_limit,
        )
        .max(0);
        config.team_included_seats =
            int_env("TEAM_PLAN_INCLUDED_SEATS", config.team_included_seats).max(1);
        config.reactions_provider =
            optional_env("REACTIONS_PROVIDER").unwrap_or_else(|| config.reactions_provider.clone());
        config.giphy_api_key = optional_env("GIPHY_API_KEY");
        config.clips_dir = optional_env("CLIPS_DIR");
        config.run_worker = bool_env("RUN_WORKER", config.run_worker);
        config.worker_poll_seconds =
            int_env("WORKER_POLL_SECONDS", config.worker_poll_seconds as i64).clamp(1, 60) as u64;
        config.render_jobs =
            int_env("RENDER_JOBS", config.render_jobs as i64).clamp(1, 32) as usize;
        config.max_clips = int_env("MAX_CLIPS", config.max_clips as i64).clamp(1, 50) as usize;
        config.whisper_model = optional_env("WHISPER_MODEL");
        config.whisper_bin = optional_env("WHISPER_BIN");
        config.whisper_engine = match optional_env("WHISPER_ENGINE")
            .unwrap_or_else(|| config.whisper_engine.clone())
            .to_ascii_lowercase()
            .as_str()
        {
            "cpp" => "cpp".to_string(),
            "python" => "python".to_string(),
            _ => "auto".to_string(),
        };
        config.yt_dlp = optional_env("YT_DLP").unwrap_or_else(|| config.yt_dlp.clone());
        config
    }

    /// Directory the worker writes clips into.
    pub fn clips_dir_path(&self) -> std::path::PathBuf {
        match &self.clips_dir {
            Some(dir) => std::path::PathBuf::from(dir),
            None => std::path::PathBuf::from(&self.temp_dir).join("clips"),
        }
    }

    /// Database URL in the form `sqlx` expects.
    pub fn sqlx_database_url(&self) -> String {
        normalize_database_url(&self.database_url)
    }
}

/// Process-wide configuration, initialised once on first use.
pub fn config() -> &'static Config {
    static CONFIG: OnceLock<Config> = OnceLock::new();
    CONFIG.get_or_init(Config::from_env)
}

/// Replace the global config. Only the first call wins; used by tests.
pub fn set_config_override(config: Config) -> bool {
    static CONFIG: OnceLock<Config> = OnceLock::new();
    CONFIG.set(config).is_ok()
}

fn default_cors_origins() -> Vec<String> {
    vec![
        "http://localhost:3107".to_string(),
        "http://sp.localhost:3107".to_string(),
    ]
}

fn database_url_from_env() -> String {
    let raw = optional_env("DATABASE_URL").unwrap_or_else(|| DEFAULT_DATABASE_URL.to_string());
    normalize_database_url(&raw)
}

/// Python uses `postgresql+asyncpg://`; `sqlx` wants a plain `postgres://` URL.
pub fn normalize_database_url(raw: &str) -> String {
    raw.replace("postgresql+asyncpg://", "postgresql://")
        .replace("postgresql+psycopg://", "postgresql://")
        .replace("postgresql://", "postgres://")
        .replace("postgres+asyncpg://", "postgres://")
}

fn optional_env(key: &str) -> Option<String> {
    env::var(key)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn bool_env(key: &str, default: bool) -> bool {
    match env::var(key) {
        Ok(value) => parse_bool(&value).unwrap_or(default),
        Err(_) => default,
    }
}

pub fn parse_bool(value: &str) -> Option<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

fn int_env(key: &str, default: i64) -> i64 {
    env::var(key)
        .ok()
        .and_then(|value| value.trim().parse::<i64>().ok())
        .unwrap_or(default)
}

fn csv_env(key: &str, default: Vec<String>) -> Vec<String> {
    match env::var(key) {
        Ok(value) => {
            let items: Vec<String> = value
                .split(',')
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .map(ToOwned::to_owned)
                .collect();
            if items.is_empty() {
                default
            } else {
                items
            }
        }
        Err(_) => default,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_asyncpg_urls_for_sqlx() {
        assert_eq!(
            normalize_database_url("postgresql+asyncpg://localhost:5432/rabclip"),
            "postgres://localhost:5432/rabclip"
        );
        assert_eq!(
            normalize_database_url("postgresql://db:5432/rabclip"),
            "postgres://db:5432/rabclip"
        );
        assert_eq!(
            normalize_database_url("postgres://db/rabclip"),
            "postgres://db/rabclip"
        );
    }

    #[test]
    fn parses_boolean_spellings() {
        for value in ["1", "true", "TRUE", "yes", "on"] {
            assert_eq!(parse_bool(value), Some(true));
        }
        for value in ["0", "false", "no", "off"] {
            assert_eq!(parse_bool(value), Some(false));
        }
        assert_eq!(parse_bool("maybe"), None);
    }

    #[test]
    fn defaults_are_self_hosted_without_monetization() {
        let config = Config::default();
        assert!(config.self_host);
        assert!(!config.monetization_enabled);
        assert_eq!(config.auth_signature_ttl_seconds, 300);
        assert_eq!(config.cors_origins.len(), 2);
    }
}
