//! Shared application state, explicit access, and execution budgets.
use crate::security::{AccessPolicy, SecurityConfigError};
use axum::http::{HeaderValue, Uri};
use costtorch_core::config::AppConfig;
use sqlx::PgPool;
use std::{
    sync::{Arc, atomic::AtomicBool},
    time::Duration,
};
use tokio::sync::Semaphore;

/// Default overall request/calculation deadline.
pub const DEFAULT_QUERY_TIMEOUT: Duration = Duration::from_secs(30);

/// Default overall execution deadline for multi-turn assistant requests.
pub const DEFAULT_ASSISTANT_TIMEOUT: Duration = Duration::from_mins(2);

/// Startup-validated assistant endpoint settings. Secrets are never formatted.
#[derive(Clone)]
pub struct AssistantEndpointConfig {
    /// Validated HTTPS or loopback HTTP completions endpoint.
    pub url: reqwest::Url,
    /// Model identifier sent to the completions endpoint.
    pub model: String,
    /// Bearer credential for the completions endpoint.
    pub key: String,
}

impl std::fmt::Debug for AssistantEndpointConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut sanitized = self.url.clone();
        let has_query = sanitized.query().is_some();
        sanitized.set_query(None);
        let display_url = if has_query {
            format!("{sanitized}?[redacted]")
        } else {
            sanitized.into()
        };
        formatter
            .debug_struct("AssistantEndpointConfig")
            .field("url", &display_url)
            .field("model", &self.model)
            .field("key", &"[redacted]")
            .finish()
    }
}

impl AssistantEndpointConfig {
    /// Validate and build an assistant endpoint configuration.
    ///
    /// # Errors
    /// Rejects non-HTTPS remote URLs, normalized loopback aliases, embedded credentials,
    /// fragments, or empty model/key values.
    pub fn parse(endpoint: &str, model: String, key: String) -> Result<Self, SecurityConfigError> {
        if model.trim().is_empty() || key.trim().is_empty() {
            return Err(SecurityConfigError::Assistant);
        }
        let url = crate::auth_primitives::parse_trusted_url(
            endpoint,
            crate::auth_primitives::UrlPolicy::EndpointWithQuery,
        )
        .ok_or(SecurityConfigError::Assistant)?;
        Ok(Self { url, model, key })
    }
}

/// Pure, synchronously resolved server settings decoupled from process environment and I/O.
#[derive(Debug, Clone)]
pub(crate) struct ResolvedServerSettings {
    pub(crate) mode: String,
    pub(crate) access_policy: AccessPolicy,
    pub(crate) query_timeout: Duration,
    pub(crate) assistant_timeout: Duration,
    pub(crate) read_concurrency: usize,
    pub(crate) validation_concurrency: usize,
    pub(crate) assistant_concurrency: usize,
    pub(crate) cors_origins: Vec<HeaderValue>,
    pub(crate) assistant_config: Option<AssistantEndpointConfig>,
}

/// Resolve and validate server access policy, budgets, CORS origins, and assistant settings
/// from file defaults and an injected environment lookup without touching global state or I/O.
pub(crate) fn resolve_server_settings(
    config: &AppConfig,
    env: impl Fn(&str) -> Result<String, std::env::VarError>,
) -> Result<ResolvedServerSettings, SecurityConfigError> {
    let mode = match env("COSTTORCH_ACCESS_MODE") {
        Ok(mode) => mode,
        Err(std::env::VarError::NotPresent) => config
            .server
            .access_mode
            .clone()
            .unwrap_or_else(|| "private".to_string()),
        Err(_) => return Err(SecurityConfigError::Mode),
    };
    let mut policy = match mode.as_str() {
        "demo" => AccessPolicy::Demo,
        "private" => AccessPolicy::authenticated(
            &env("COSTTORCH_READER_KEY").map_err(|_| SecurityConfigError::Keys)?,
            &env("COSTTORCH_WRITER_KEY").map_err(|_| SecurityConfigError::Keys)?,
        )?,
        "public_read" => AccessPolicy::public_read(
            &env("COSTTORCH_READER_KEY").map_err(|_| SecurityConfigError::Keys)?,
            &env("COSTTORCH_WRITER_KEY").map_err(|_| SecurityConfigError::Keys)?,
        )?,
        _ => return Err(SecurityConfigError::Mode),
    };
    if let Some(sources) = optional_environment_with(
        &env,
        "COSTTORCH_WRITER_SOURCES",
        SecurityConfigError::Sources,
    )? {
        policy = policy.restrict_writer_sources(
            sources
                .split(',')
                .map(|source| source.trim().to_string())
                .collect(),
        )?;
    }
    let timeout = environment_number_with(
        &env,
        "COSTTORCH_QUERY_TIMEOUT_SECONDS",
        config.server.query_timeout_seconds.unwrap_or(30),
    )?;
    let concurrency = environment_number_with(
        &env,
        "COSTTORCH_READ_CONCURRENCY",
        config.server.read_concurrency.unwrap_or(4),
    )?;
    let validation_concurrency = environment_number_with(
        &env,
        "COSTTORCH_VALIDATION_CONCURRENCY",
        config.server.validation_concurrency.unwrap_or(2),
    )?;
    let assistant_concurrency = environment_number_with(
        &env,
        "COSTTORCH_ASSISTANT_CONCURRENCY",
        config.server.assistant_concurrency.unwrap_or(2),
    )?;
    let assistant_timeout = environment_number_with(
        &env,
        "COSTTORCH_ASSISTANT_TIMEOUT_SECONDS",
        config.server.assistant_timeout_seconds.unwrap_or(120),
    )?;
    if !(1..=120).contains(&timeout)
        || !(1..=8).contains(&concurrency)
        || !(1..=8).contains(&validation_concurrency)
        || !(1..=8).contains(&assistant_concurrency)
        || !(5..=300).contains(&assistant_timeout)
    {
        return Err(SecurityConfigError::Limits);
    }
    let origin_list: Vec<String> =
        optional_environment_with(&env, "COSTTORCH_CORS_ORIGINS", SecurityConfigError::Origins)?
            .map_or_else(
                || config.server.cors_origins.clone(),
                |origins| {
                    origins
                        .split(',')
                        .map(str::trim)
                        .filter(|origin| !origin.is_empty())
                        .map(str::to_owned)
                        .collect()
                },
            );
    let mut cors_origins = Vec::with_capacity(origin_list.len());
    for origin in origin_list {
        let uri: Uri = origin.parse().map_err(|_| SecurityConfigError::Origins)?;
        if !matches!(uri.scheme_str(), Some("http" | "https"))
            || uri
                .authority()
                .is_none_or(|authority| authority.as_str().contains('@'))
            || !matches!(
                uri.path_and_query()
                    .map(axum::http::uri::PathAndQuery::as_str),
                None | Some("/")
            )
        {
            return Err(SecurityConfigError::Origins);
        }
        cors_origins.push(
            HeaderValue::from_str(origin.trim_end_matches('/'))
                .map_err(SecurityConfigError::Header)?,
        );
    }
    let assistant_url = optional_environment_with(
        &env,
        "COSTTORCH_ASSISTANT_URL",
        SecurityConfigError::Assistant,
    )?
    .or_else(|| config.assistant.url.clone());
    let assistant_model = optional_environment_with(
        &env,
        "COSTTORCH_ASSISTANT_MODEL",
        SecurityConfigError::Assistant,
    )?
    .or_else(|| config.assistant.model.clone());
    let assistant_key = optional_environment_with(
        &env,
        "COSTTORCH_ASSISTANT_KEY",
        SecurityConfigError::Assistant,
    )?;
    let assistant_config = match (assistant_url, assistant_model, assistant_key) {
        (Some(url), Some(model), Some(key)) => {
            Some(AssistantEndpointConfig::parse(&url, model, key)?)
        }
        (None, None, None) => None,
        _ => return Err(SecurityConfigError::Assistant),
    };
    Ok(ResolvedServerSettings {
        mode,
        access_policy: policy,
        query_timeout: Duration::from_secs(timeout),
        assistant_timeout: Duration::from_secs(assistant_timeout),
        read_concurrency: usize::try_from(concurrency).map_err(|_| SecurityConfigError::Limits)?,
        validation_concurrency: usize::try_from(validation_concurrency)
            .map_err(|_| SecurityConfigError::Limits)?,
        assistant_concurrency: usize::try_from(assistant_concurrency)
            .map_err(|_| SecurityConfigError::Limits)?,
        cors_origins,
        assistant_config,
    })
}

/// Shared organization database, access policy, and admission resources.
#[derive(Debug, Clone)]
pub struct AppState {
    /// Organization database connection pool.
    pub pool: PgPool,
    /// Overall request and calculation deadline.
    pub query_timeout: Duration,
    /// Overall execution deadline for multi-turn assistant calls.
    pub assistant_timeout: Duration,
    /// Explicit access mode; default demo is read-only.
    pub access_policy: AccessPolicy,
    /// Optional provider-independent SAML login configuration.
    pub sso: Option<Arc<crate::sso::Sso>>,
    /// Optional customer-managed `OpenID Connect` relying-party configuration.
    pub oidc: Option<Arc<crate::oidc::Oidc>>,
    /// Independently authenticated provisioning authorities.
    pub scim: Option<Arc<crate::scim::Scim>>,
    /// Independent bounded session database lookups.
    pub session_admission: Arc<Semaphore>,
    /// Bounded public session logout requests.
    pub logout_admission: Arc<Semaphore>,
    /// Concrete cross-origin callers; empty means same-origin only.
    pub cors_origins: Vec<HeaderValue>,
    /// Bounded concurrent read operations.
    pub read_admission: Arc<Semaphore>,
    /// Serialized HTTP mutations.
    pub write_admission: Arc<Semaphore>,
    /// Bounded concurrent background proposal validations.
    pub validation_admission: Arc<Semaphore>,
    /// Bounded concurrent built-in assistant requests.
    pub assistant_admission: Arc<Semaphore>,
    /// Independent bounded database probe budget.
    pub health_admission: Arc<Semaphore>,
    /// Shared pooled HTTP client for the built-in assistant.
    pub assistant_client: reqwest::Client,
    /// Optional startup-validated assistant endpoint settings.
    pub assistant_config: Option<AssistantEndpointConfig>,
    /// Marks a process draining after termination.
    pub draining: Arc<AtomicBool>,
    /// Cancellation handles for bounded background proposal validations.
    pub validation_tasks:
        Arc<tokio::sync::Mutex<std::collections::HashMap<i64, tokio::task::AbortHandle>>>,
    /// Operator-provisioned storage endpoints and server-only credential references.
    pub s3_profiles: costtorch_ingest::connectors::config::S3ConnectionProfiles,
}

fn build_assistant_client() -> reqwest::Client {
    crate::http_client_builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("assistant HTTP client configuration is static and valid")
}

impl AppState {
    /// Construct a public read-only demo, never unauthenticated write access.
    pub fn new(pool: PgPool) -> Arc<Self> {
        Self::with_query_timeout(pool, DEFAULT_QUERY_TIMEOUT)
    }

    /// Construct public read-only state with an overall deadline.
    pub fn with_query_timeout(pool: PgPool, query_timeout: Duration) -> Arc<Self> {
        Arc::new(Self {
            pool,
            query_timeout,
            assistant_timeout: DEFAULT_ASSISTANT_TIMEOUT,
            access_policy: AccessPolicy::Demo,
            sso: None,
            oidc: None,
            scim: None,
            session_admission: Arc::new(Semaphore::new(4)),
            logout_admission: Arc::new(Semaphore::new(4)),
            cors_origins: Vec::new(),
            read_admission: Arc::new(Semaphore::new(4)),
            write_admission: Arc::new(Semaphore::new(1)),
            validation_admission: Arc::new(Semaphore::new(2)),
            assistant_admission: Arc::new(Semaphore::new(2)),
            health_admission: Arc::new(Semaphore::new(1)),
            assistant_client: build_assistant_client(),
            assistant_config: None,
            draining: Arc::new(AtomicBool::new(false)),
            validation_tasks: Arc::default(),
            s3_profiles: costtorch_ingest::connectors::config::S3ConnectionProfiles::default(),
        })
    }

    /// Explicit trust for in-process tests/embedding, never selectable by environment.
    pub fn for_trusted_embedding(pool: PgPool) -> Arc<Self> {
        Self::with_access_policy(pool, AccessPolicy::TrustedEmbedding)
    }

    /// Construct a chosen policy without reading global environment state.
    pub fn with_access_policy(pool: PgPool, policy: AccessPolicy) -> Arc<Self> {
        let mut state = (*Self::new(pool)).clone();
        state.access_policy = policy;
        Arc::new(state)
    }

    /// Load secure deployment policy and bounded admission settings from environment variables.
    ///
    /// # Errors
    /// Rejects invalid modes, credentials, source restrictions, origins, or budgets.
    pub async fn from_environment(pool: PgPool) -> Result<Arc<Self>, SecurityConfigError> {
        Self::from_config_and_env(pool, &AppConfig::default()).await
    }

    /// Load secure deployment policy using optional file defaults overridden by environment variables.
    ///
    /// # Errors
    /// Rejects invalid modes, credentials, source restrictions, origins, assistant settings, or budgets.
    pub async fn from_config_and_env(
        pool: PgPool,
        config: &AppConfig,
    ) -> Result<Arc<Self>, SecurityConfigError> {
        let settings = resolve_server_settings(config, |name| std::env::var(name))?;
        let mut state = (*Self::with_access_policy(pool, settings.access_policy)).clone();
        state.s3_profiles =
            costtorch_ingest::connectors::config::S3ConnectionProfiles::from_environment()
                .map_err(SecurityConfigError::IngestionConnections)?;
        state.sso = crate::sso::Sso::from_environment().map_err(SecurityConfigError::Sso)?;
        state.oidc = crate::oidc::Oidc::from_environment()
            .await
            .map_err(SecurityConfigError::Oidc)?;
        state.scim = crate::scim::Scim::from_environment().map_err(SecurityConfigError::Scim)?;
        if (state.sso.is_some() || state.oidc.is_some() || state.scim.is_some())
            && settings.mode == "demo"
        {
            return Err(SecurityConfigError::SsoMode);
        }
        state.validate_identity_configuration()?;
        if let Some(scim) = &state.scim {
            scim.reconcile(&state.pool)
                .await
                .map_err(SecurityConfigError::ScimStorage)?;
        } else {
            crate::scim::Scim::reconcile_disabled(&state.pool)
                .await
                .map_err(SecurityConfigError::ScimStorage)?;
        }
        state.query_timeout = settings.query_timeout;
        state.assistant_timeout = settings.assistant_timeout;
        state.read_admission = Arc::new(Semaphore::new(settings.read_concurrency));
        state.validation_admission = Arc::new(Semaphore::new(settings.validation_concurrency));
        state.assistant_admission = Arc::new(Semaphore::new(settings.assistant_concurrency));
        state.cors_origins = settings.cors_origins;
        state.assistant_config = settings.assistant_config;
        Ok(Arc::new(state))
    }

    fn validate_identity_configuration(&self) -> Result<(), SecurityConfigError> {
        let mut origin = None;
        let mut ids = std::collections::BTreeSet::new();
        if let Some(oidc) = &self.oidc {
            origin = Some(oidc.origin());
            for provider in oidc.provider_info() {
                if !ids.insert(provider.id) {
                    return Err(SecurityConfigError::IdentityScope);
                }
            }
        }
        if let Some(saml) = &self.sso {
            if origin.is_some_and(|origin| origin != saml.origin()) {
                return Err(SecurityConfigError::IdentityScope);
            }
            origin = Some(saml.origin());
            for provider in saml.provider_info() {
                if !ids.insert(provider.id) {
                    return Err(SecurityConfigError::IdentityScope);
                }
            }
        }
        if let Some(scim) = &self.scim {
            if origin.is_some_and(|origin| origin != scim.origin())
                || scim
                    .token_hashes()
                    .iter()
                    .any(|hash| self.access_policy.is_bootstrap_hash(hash))
            {
                return Err(SecurityConfigError::IdentityScope);
            }
            for (protocol, provider, issuer) in scim.typed_bindings() {
                if ids.contains(&provider) {
                    let actual = match protocol {
                        crate::identities::IdentityProtocol::Oidc => {
                            self.oidc.as_ref().and_then(|oidc| oidc.issuer(&provider))
                        }
                        crate::identities::IdentityProtocol::Saml => {
                            self.sso.as_ref().and_then(|saml| saml.issuer(&provider))
                        }
                    };
                    if actual != Some(issuer.as_str()) {
                        return Err(SecurityConfigError::IdentityScope);
                    }
                }
            }
        }
        Ok(())
    }
}

fn optional_environment_with(
    env: &impl Fn(&str) -> Result<String, std::env::VarError>,
    name: &str,
    error: SecurityConfigError,
) -> Result<Option<String>, SecurityConfigError> {
    match env(name) {
        Ok(value) => Ok(Some(value)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(_) => Err(error),
    }
}

fn environment_number_with(
    env: &impl Fn(&str) -> Result<String, std::env::VarError>,
    name: &str,
    default: u64,
) -> Result<u64, SecurityConfigError> {
    match env(name) {
        Ok(value) => value.parse().map_err(SecurityConfigError::Number),
        Err(std::env::VarError::NotPresent) => Ok(default),
        Err(_) => Err(SecurityConfigError::Limits),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn map_env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Result<String, std::env::VarError> {
        let map: BTreeMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        move |name| map.get(name).cloned().ok_or(std::env::VarError::NotPresent)
    }

    #[test]
    fn resolves_demo_mode_defaults_and_file_overrides() {
        let mut config = AppConfig::default();
        config.server.access_mode = Some("demo".to_owned());
        config.server.query_timeout_seconds = Some(45);
        config.server.read_concurrency = Some(6);
        config.server.cors_origins = vec!["https://console.example.com/".to_owned()];

        let settings = resolve_server_settings(&config, map_env(&[])).unwrap();
        assert_eq!(settings.mode, "demo");
        assert!(matches!(settings.access_policy, AccessPolicy::Demo));
        assert_eq!(settings.query_timeout, Duration::from_secs(45));
        assert_eq!(settings.read_concurrency, 6);
        assert_eq!(
            settings.cors_origins,
            vec![HeaderValue::from_static("https://console.example.com")]
        );
        assert!(settings.assistant_config.is_none());
    }

    #[test]
    fn env_overrides_file_config_for_private_mode_sources_and_limits() {
        let reader_key = "r".repeat(40);
        let writer_key = "w".repeat(40);
        let mut config = AppConfig::default();
        config.server.access_mode = Some("demo".to_owned());
        config.server.query_timeout_seconds = Some(20);

        let settings = resolve_server_settings(
            &config,
            map_env(&[
                ("COSTTORCH_ACCESS_MODE", "private"),
                ("COSTTORCH_READER_KEY", &reader_key),
                ("COSTTORCH_WRITER_KEY", &writer_key),
                ("COSTTORCH_WRITER_SOURCES", " aws-prod , gcp-prod "),
                ("COSTTORCH_QUERY_TIMEOUT_SECONDS", "90"),
                ("COSTTORCH_READ_CONCURRENCY", "8"),
                ("COSTTORCH_VALIDATION_CONCURRENCY", "3"),
                ("COSTTORCH_ASSISTANT_CONCURRENCY", "4"),
                ("COSTTORCH_ASSISTANT_TIMEOUT_SECONDS", "180"),
            ]),
        )
        .unwrap();
        assert_eq!(settings.mode, "private");
        assert!(settings.access_policy.can_write_source("aws-prod"));
        assert!(settings.access_policy.can_write_source("gcp-prod"));
        assert!(!settings.access_policy.can_write_source("azure-prod"));
        assert_eq!(settings.query_timeout, Duration::from_secs(90));
        assert_eq!(settings.assistant_timeout, Duration::from_mins(3));
        assert_eq!(settings.read_concurrency, 8);
        assert_eq!(settings.validation_concurrency, 3);
        assert_eq!(settings.assistant_concurrency, 4);
    }

    #[test]
    fn rejects_invalid_modes_keys_limits_and_cors_origins() {
        let config = AppConfig::default();
        assert!(matches!(
            resolve_server_settings(&config, map_env(&[("COSTTORCH_ACCESS_MODE", "open")])),
            Err(SecurityConfigError::Mode)
        ));
        assert!(matches!(
            resolve_server_settings(&config, map_env(&[("COSTTORCH_ACCESS_MODE", "private")])),
            Err(SecurityConfigError::Keys)
        ));
        assert!(matches!(
            resolve_server_settings(
                &config,
                map_env(&[
                    ("COSTTORCH_ACCESS_MODE", "demo"),
                    ("COSTTORCH_QUERY_TIMEOUT_SECONDS", "121"),
                ])
            ),
            Err(SecurityConfigError::Limits)
        ));
        assert!(matches!(
            resolve_server_settings(
                &config,
                map_env(&[
                    ("COSTTORCH_ACCESS_MODE", "demo"),
                    ("COSTTORCH_ASSISTANT_TIMEOUT_SECONDS", "4"),
                ])
            ),
            Err(SecurityConfigError::Limits)
        ));
        for bad_origin in [
            "*",
            "null",
            "https://user:pass@example.com",
            "https://example.com/subpath",
        ] {
            assert!(matches!(
                resolve_server_settings(
                    &config,
                    map_env(&[
                        ("COSTTORCH_ACCESS_MODE", "demo"),
                        ("COSTTORCH_CORS_ORIGINS", bad_origin),
                    ])
                ),
                Err(SecurityConfigError::Origins)
            ));
        }
    }

    #[test]
    fn assistant_config_requires_complete_triple_and_rejects_ambiguous_loopback() {
        let config = AppConfig::default();
        assert!(matches!(
            resolve_server_settings(
                &config,
                map_env(&[
                    ("COSTTORCH_ACCESS_MODE", "demo"),
                    ("COSTTORCH_ASSISTANT_URL", "https://api.example.com/v1/chat"),
                    ("COSTTORCH_ASSISTANT_MODEL", "gpt-5"),
                ])
            ),
            Err(SecurityConfigError::Assistant)
        ));
        assert!(matches!(
            AssistantEndpointConfig::parse(
                "http://127.1/v1/chat",
                "gpt-5".to_owned(),
                "secret".to_owned(),
            ),
            Err(SecurityConfigError::Assistant)
        ));
        let valid = resolve_server_settings(
            &config,
            map_env(&[
                ("COSTTORCH_ACCESS_MODE", "demo"),
                ("COSTTORCH_ASSISTANT_URL", "http://127.0.0.1:8080/v1/chat"),
                ("COSTTORCH_ASSISTANT_MODEL", "gpt-5"),
                ("COSTTORCH_ASSISTANT_KEY", "sk-test-key"),
            ]),
        )
        .unwrap();
        let assistant = valid.assistant_config.unwrap();
        assert_eq!(assistant.model, "gpt-5");
        assert!(!format!("{assistant:?}").contains("sk-test-key"));

        // Azure-style HTTPS endpoint with query string succeeds, redacts query in Debug,
        // and still rejects malformed scheme-delimiter bypasses.
        let azure = AssistantEndpointConfig::parse(
            "https://my-org.openai.azure.com/openai/deployments/gpt/chat/completions?api-version=2024-06-01&api-key=query-secret",
            "gpt".to_owned(),
            "header-secret".to_owned(),
        )
        .unwrap();
        let debug = format!("{azure:?}");
        assert!(!debug.contains("query-secret"));
        assert!(!debug.contains("header-secret"));
        assert!(debug.contains("?[redacted]"));
        assert!(matches!(
            AssistantEndpointConfig::parse(
                "http:evil.com/x://localhost/v1/chat",
                "gpt".to_owned(),
                "secret".to_owned(),
            ),
            Err(SecurityConfigError::Assistant)
        ));

        // File URL + file model combined with env key works.
        let mut mixed_config = AppConfig::default();
        mixed_config.server.access_mode = Some("demo".to_owned());
        mixed_config.assistant.url = Some("https://api.example.com/v1/chat".to_owned());
        mixed_config.assistant.model = Some("gpt-file".to_owned());
        let mixed = resolve_server_settings(
            &mixed_config,
            map_env(&[("COSTTORCH_ASSISTANT_KEY", "sk-env-key")]),
        )
        .unwrap();
        assert_eq!(mixed.assistant_config.unwrap().model, "gpt-file");
    }
}
