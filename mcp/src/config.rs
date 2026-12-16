//! Configuration for the RabClip MCP server.
//!
//! All settings come from environment variables so the same server binary works
//! against the official hosted instance (the default) or any self-hosted backend.

use std::collections::HashMap;
use std::path::PathBuf;

/// The official hosted RabClip API. Override with `RABCLIP_API_URL` to point at
/// a self-hosted backend (e.g. `http://localhost:8000`).
pub const DEFAULT_API_URL: &str = "https://api.rabclip.com";
/// The web app: where users create API keys and pick a plan.
pub const DEFAULT_APP_URL: &str = "https://www.rabclip.com";

const HTTP_TRANSPORT_ALIASES: &[&str] =
    &["http", "sse", "streamable-http", "streamable_http", "both"];

fn clean(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

#[derive(Clone, Debug)]
pub struct Settings {
    pub api_url: String,
    pub api_key: Option<String>,
    pub user_id: Option<String>,
    pub auth_secret: Option<String>,
    pub download_dir: String,
    pub timeout: f64,
    pub mcp_transport: String,
    pub mcp_host: String,
    pub mcp_port: u16,
    pub mcp_mount_path: String,
    pub mcp_public_url: Option<String>,
    pub mcp_require_bearer_auth: bool,
    pub app_url: String,
    /// Shared with the backend. Set (with bearer auth on) to let connectors sign in with OAuth.
    pub mcp_oauth_secret: Option<String>,
}

impl Settings {
    pub fn oauth_enabled(&self) -> bool {
        self.mcp_oauth_secret.is_some() && self.mcp_require_bearer_auth
    }

    /// Describe how requests will be authenticated.
    pub fn auth_mode(&self) -> &'static str {
        if self.api_key.is_some() {
            "api_key"
        } else if self.user_id.is_some() && self.auth_secret.is_some() {
            "signed_headers"
        } else if self.user_id.is_some() {
            "unsigned_user_id"
        } else {
            "none"
        }
    }

    pub fn is_authenticated(&self) -> bool {
        self.auth_mode() != "none"
    }

    pub fn public_url(&self) -> String {
        self.mcp_public_url
            .clone()
            .unwrap_or_else(|| format!("http://{}:{}", self.mcp_host, self.mcp_port))
    }

    /// Build settings from a variable lookup, used by `load_settings` and tests.
    pub fn from_vars(get: impl Fn(&str) -> Option<String>) -> Self {
        let api_url = clean(get("RABCLIP_API_URL"))
            .unwrap_or_else(|| DEFAULT_API_URL.to_owned())
            .trim_end_matches('/')
            .to_owned();

        let download_dir = clean(get("RABCLIP_DOWNLOAD_DIR")).unwrap_or_else(|| {
            std::env::current_dir()
                .unwrap_or_else(|_| PathBuf::from("."))
                .join("rabclip-downloads")
                .to_string_lossy()
                .into_owned()
        });

        let timeout = clean(get("RABCLIP_TIMEOUT"))
            .and_then(|value| value.parse::<f64>().ok())
            .unwrap_or(60.0);

        let mcp_port = clean(get("RABCLIP_MCP_PORT"))
            .and_then(|value| value.parse::<u16>().ok())
            .unwrap_or(9100);

        let raw_transport = clean(get("RABCLIP_MCP_TRANSPORT"))
            .unwrap_or_else(|| "stdio".to_owned())
            .to_lowercase();
        let mcp_transport = if HTTP_TRANSPORT_ALIASES.contains(&raw_transport.as_str()) {
            "http".to_owned()
        } else {
            "stdio".to_owned()
        };

        let require_bearer = clean(get("RABCLIP_MCP_REQUIRE_BEARER_AUTH"))
            .map(|value| matches!(value.to_lowercase().as_str(), "1" | "true" | "yes" | "on"))
            .unwrap_or(false);

        Self {
            api_url,
            api_key: clean(get("RABCLIP_API_KEY")),
            user_id: clean(get("RABCLIP_USER_ID")),
            auth_secret: clean(get("RABCLIP_AUTH_SECRET")),
            download_dir,
            timeout,
            mcp_transport,
            mcp_host: clean(get("RABCLIP_MCP_HOST")).unwrap_or_else(|| "127.0.0.1".to_owned()),
            mcp_port,
            mcp_mount_path: clean(get("RABCLIP_MCP_MOUNT_PATH")).unwrap_or_else(|| "/".to_owned()),
            mcp_public_url: clean(get("RABCLIP_MCP_PUBLIC_URL")),
            mcp_require_bearer_auth: require_bearer,
            app_url: clean(get("RABCLIP_APP_URL"))
                .unwrap_or_else(|| DEFAULT_APP_URL.to_owned())
                .trim_end_matches('/')
                .to_owned(),
            mcp_oauth_secret: clean(get("MCP_OAUTH_SECRET")),
        }
    }

    pub fn from_env() -> Self {
        Self::from_vars(|name| std::env::var(name).ok())
    }

    pub fn from_map(map: &HashMap<String, String>) -> Self {
        Self::from_vars(|name| map.get(name).cloned())
    }
}

/// Build [`Settings`] from the current environment.
pub fn load_settings() -> Settings {
    Settings::from_env()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transport_aliases_become_http() {
        for value in [
            "http",
            "sse",
            "streamable-http",
            "streamable_http",
            "both",
            "HTTP",
        ] {
            let settings = Settings::from_map(&HashMap::from([(
                "RABCLIP_MCP_TRANSPORT".to_owned(),
                value.to_owned(),
            )]));
            assert_eq!(settings.mcp_transport, "http", "value {value}");
        }
        for value in ["stdio", "", "bogus"] {
            let settings = Settings::from_map(&HashMap::from([(
                "RABCLIP_MCP_TRANSPORT".to_owned(),
                value.to_owned(),
            )]));
            assert_eq!(settings.mcp_transport, "stdio", "value {value}");
        }
    }

    #[test]
    fn auth_modes_follow_priority() {
        let api_key = Settings::from_map(&HashMap::from([
            ("RABCLIP_API_KEY".to_owned(), "sk_x".to_owned()),
            ("RABCLIP_USER_ID".to_owned(), "u".to_owned()),
            ("RABCLIP_AUTH_SECRET".to_owned(), "s".to_owned()),
        ]));
        assert_eq!(api_key.auth_mode(), "api_key");

        let signed = Settings::from_map(&HashMap::from([
            ("RABCLIP_USER_ID".to_owned(), "u".to_owned()),
            ("RABCLIP_AUTH_SECRET".to_owned(), "s".to_owned()),
        ]));
        assert_eq!(signed.auth_mode(), "signed_headers");

        let unsigned = Settings::from_map(&HashMap::from([(
            "RABCLIP_USER_ID".to_owned(),
            "u".to_owned(),
        )]));
        assert_eq!(unsigned.auth_mode(), "unsigned_user_id");

        let none = Settings::from_map(&HashMap::new());
        assert_eq!(none.auth_mode(), "none");
        assert!(!none.is_authenticated());
    }

    #[test]
    fn oauth_requires_secret_and_bearer_auth() {
        let mut settings = Settings::from_map(&HashMap::new());
        settings.mcp_oauth_secret = Some("secret".to_owned());
        assert!(!settings.oauth_enabled());
        settings.mcp_require_bearer_auth = true;
        assert!(settings.oauth_enabled());
    }
}
