//! Application configuration types.
//!
//! The command-line interface loads `[database].url` and optional `[server]`
//! settings from `costtorch.toml`. Explicit command options and environment
//! variables take precedence over file values. `PostgreSQL` validates the
//! database URL during connection. Deserialization ignores unknown sections.

use serde::Deserialize;

/// Top-level application configuration (parsed from `costtorch.toml`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct AppConfig {
    /// Database connection settings.
    pub database: DatabaseConfig,
    /// Optional HTTP server and admission defaults.
    #[serde(default)]
    pub server: ServerConfig,
    /// Optional built-in assistant defaults.
    #[serde(default)]
    pub assistant: AssistantFileConfig,
}

/// The `[database]` table.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct DatabaseConfig {
    /// PostgreSQL® connection URL.
    pub url: String,
}

/// Optional `[server]` settings in `costtorch.toml`.
///
/// Environment variables (`COSTTORCH_*`) always override these defaults.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ServerConfig {
    /// Bind address such as `0.0.0.0:8080`.
    pub bind: Option<String>,
    /// Access mode (`demo`, `public_read`, or `private`).
    pub access_mode: Option<String>,
    /// Overall query timeout in seconds (`1..=120`).
    pub query_timeout_seconds: Option<u64>,
    /// Maximum concurrent read queries (`1..=8`).
    pub read_concurrency: Option<u64>,
    /// Maximum concurrent background proposal validations (`1..=8`).
    pub validation_concurrency: Option<u64>,
    /// Maximum concurrent assistant requests (`1..=8`).
    pub assistant_concurrency: Option<u64>,
    /// Overall assistant execution timeout in seconds (`5..=300`).
    pub assistant_timeout_seconds: Option<u64>,
    /// Allowed cross-origin callers.
    #[serde(default)]
    pub cors_origins: Vec<String>,
}

/// Optional `[assistant]` settings in `costtorch.toml`.
///
/// Store credentials in `COSTTORCH_ASSISTANT_KEY` rather than in configuration files.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct AssistantFileConfig {
    /// HTTPS or loopback HTTP completions endpoint.
    pub url: Option<String>,
    /// Model identifier sent to the completions endpoint.
    pub model: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_minimal_database_only_toml() {
        let cfg: AppConfig =
            toml::from_str("[database]\nurl = \"postgres://u:p@localhost:5432/db\"\n").unwrap();
        assert_eq!(cfg.database.url, "postgres://u:p@localhost:5432/db");
        assert!(cfg.server.access_mode.is_none());
        assert!(cfg.assistant.url.is_none());
    }

    #[test]
    fn parses_full_server_and_assistant_sections() {
        let cfg: AppConfig = toml::from_str(
            r#"
[database]
url = "postgres://u:p@localhost:5432/db"

[server]
bind = "127.0.0.1:9090"
access_mode = "private"
query_timeout_seconds = 45
read_concurrency = 6
validation_concurrency = 2
assistant_concurrency = 2
assistant_timeout_seconds = 120
cors_origins = ["https://finops.example.com"]

[assistant]
url = "https://api.example.com/v1/chat/completions"
model = "gpt-5"
"#,
        )
        .unwrap();
        assert_eq!(cfg.server.bind.as_deref(), Some("127.0.0.1:9090"));
        assert_eq!(cfg.server.query_timeout_seconds, Some(45));
        assert_eq!(cfg.server.assistant_timeout_seconds, Some(120));
        assert_eq!(cfg.server.cors_origins, vec!["https://finops.example.com"]);
        assert_eq!(cfg.assistant.model.as_deref(), Some("gpt-5"));
    }
}
