//! Strict, provider-independent SAML configuration loaded before serving requests.

use crate::auth_primitives::{
    ParseContext, SafeParseError, UrlPolicy, is_valid_provider_id, parse_trusted_url,
};
use crate::security::Role;
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Read as _,
    path::{Path, PathBuf},
};
use url::Url;

#[derive(Debug, Clone)]
pub(super) struct Config {
    pub(super) public_url: Url,
    pub(super) session_ttl_seconds: u64,
    pub(super) providers: Vec<ProviderConfig>,
}

#[derive(Debug, Clone)]
pub(super) struct ProviderConfig {
    pub(super) id: String,
    pub(super) label: String,
    pub(super) metadata_path: PathBuf,
    pub(super) default_role: Role,
    pub(super) role_attribute: Option<String>,
    pub(super) role_mappings: BTreeMap<String, Role>,
}

#[derive(thiserror::Error)]
pub(super) enum ConfigError {
    #[error("Cannot read SAML configuration file")]
    Read(#[source] std::io::Error),
    #[error("Cannot parse SAML configuration JSON")]
    Parse(#[source] SafeParseError),
    #[error("Invalid SAML configuration: {0}")]
    Invalid(&'static str),
}

impl std::fmt::Debug for ConfigError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Serde error sources can contain raw field names or rejected values.
        std::fmt::Display::fmt(self, formatter)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    public_url: String,
    #[serde(default = "default_session_ttl")]
    session_ttl_seconds: u64,
    providers: Vec<RawProvider>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawProvider {
    id: String,
    label: String,
    metadata_path: String,
    #[serde(default = "default_role")]
    default_role: Role,
    #[serde(default)]
    role_attribute: Option<String>,
    #[serde(default)]
    role_mappings: BTreeMap<String, Role>,
}

const fn default_session_ttl() -> u64 {
    28_800
}

const fn default_role() -> Role {
    Role::Reader
}

pub(super) fn from_environment() -> Result<Option<Config>, ConfigError> {
    from_optional_path(std::env::var_os("COSTTORCH_SAML_CONFIG").map(PathBuf::from))
}

fn from_optional_path(path: Option<PathBuf>) -> Result<Option<Config>, ConfigError> {
    path.map(load).transpose()
}

pub(super) fn load(path: impl AsRef<Path>) -> Result<Config, ConfigError> {
    let path = path.as_ref();
    let mut bytes = Vec::new();
    let _ = std::fs::File::open(path)
        .map_err(ConfigError::Read)?
        .take(64 * 1024 + 1)
        .read_to_end(&mut bytes)
        .map_err(ConfigError::Read)?;
    if bytes.len() > 64 * 1024 {
        return Err(ConfigError::Invalid("configuration exceeds 64 KiB"));
    }
    let raw: RawConfig = serde_json::from_slice(&bytes)
        .map_err(|error| ConfigError::Parse(SafeParseError::new(ParseContext::Saml, &error)))?;
    let public_url = parse_public_url(&raw.public_url)?;
    if !(300..=43_200).contains(&raw.session_ttl_seconds) {
        return Err(ConfigError::Invalid(
            "session_ttl_seconds must be between 300 and 43200",
        ));
    }
    if !(1..=16).contains(&raw.providers.len()) {
        return Err(ConfigError::Invalid("provide between 1 and 16 providers"));
    }
    let base = path.parent().unwrap_or_else(|| Path::new("."));
    let mut identifiers = BTreeSet::new();
    let mut providers = Vec::with_capacity(raw.providers.len());
    for provider in raw.providers {
        if !identifiers.insert(provider.id.clone()) {
            return Err(ConfigError::Invalid("provider ids must be unique"));
        }
        providers.push(validate_provider(provider, base)?);
    }
    Ok(Config {
        public_url,
        session_ttl_seconds: raw.session_ttl_seconds,
        providers,
    })
}

fn parse_public_url(value: &str) -> Result<Url, ConfigError> {
    parse_trusted_url(value, UrlPolicy::Origin).ok_or(ConfigError::Invalid(
        "public_url must be an HTTPS origin or literal loopback HTTP origin without credentials",
    ))
}

fn validate_provider(raw: RawProvider, base: &Path) -> Result<ProviderConfig, ConfigError> {
    if !is_valid_provider_id(&raw.id) {
        return Err(ConfigError::Invalid(
            "provider ids must use 1 to 64 lowercase ASCII letters, digits, or hyphens",
        ));
    }
    if !valid_text(&raw.label, 80) {
        return Err(ConfigError::Invalid(
            "provider labels must contain 1 to 80 characters without controls",
        ));
    }
    if raw.metadata_path.trim().is_empty() {
        return Err(ConfigError::Invalid("metadata_path must not be empty"));
    }
    if raw.default_role == Role::Writer
        || raw.role_mappings.values().any(|role| *role == Role::Writer)
    {
        return Err(ConfigError::Invalid(
            "SSO roles must be reader, editor, publisher, or administrator",
        ));
    }
    if raw
        .role_attribute
        .as_ref()
        .is_some_and(|attribute| !valid_text(attribute, 256))
        || (!raw.role_mappings.is_empty() && raw.role_attribute.is_none())
    {
        return Err(ConfigError::Invalid(
            "role mappings require a role_attribute containing 1 to 256 characters without controls",
        ));
    }
    if raw.role_mappings.keys().any(|key| !valid_text(key, 256)) {
        return Err(ConfigError::Invalid(
            "role mapping keys must contain 1 to 256 characters without controls",
        ));
    }
    let metadata_path = base.join(raw.metadata_path);
    Ok(ProviderConfig {
        id: raw.id,
        label: raw.label,
        metadata_path,
        default_role: raw.default_role,
        role_attribute: raw.role_attribute,
        role_mappings: raw.role_mappings,
    })
}

fn valid_text(value: &str, maximum: usize) -> bool {
    !value.trim().is_empty()
        && value.chars().count() <= maximum
        && !value.chars().any(char::is_control)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use tempfile::TempDir;

    fn valid_json() -> Value {
        json!({
            "public_url": "https://cost.example.com",
            "providers": [{
                "id": "authentik", "label": "Company SSO", "metadata_path": "authentik.xml"
            }]
        })
    }

    fn fixture(value: &Value) -> (TempDir, PathBuf) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("saml.json");
        std::fs::write(&path, serde_json::to_vec(value).unwrap()).unwrap();
        (directory, path)
    }

    fn assert_rejected(value: &Value) {
        let (_directory, path) = fixture(value);
        assert!(load(path).is_err());
    }

    #[test]
    fn missing_environment_path_disables_saml() {
        assert!(from_optional_path(None).unwrap().is_none());
    }

    #[test]
    fn configured_missing_or_empty_file_fails_closed() {
        let directory = tempfile::tempdir().unwrap();
        assert!(from_optional_path(Some(directory.path().join("missing.json"))).is_err());
        assert!(from_optional_path(Some(PathBuf::new())).is_err());
    }

    #[test]
    fn startup_error_chains_never_print_rejected_configuration_values() {
        use std::error::Error as _;
        use std::fmt::Write as _;
        let rejected = "sensitive-value-that-must-not-enter-logs";
        let mut value = valid_json();
        value["providers"][0]["default_role"] = json!(rejected);
        let (_directory, path) = fixture(&value);
        let error = load(path).unwrap_err();
        let mut diagnostic = format!("{error:?}: {error}");
        let mut source = error.source();
        while let Some(error) = source {
            write!(diagnostic, ": {error:?}: {error}").unwrap();
            source = error.source();
        }
        assert!(!diagnostic.contains(rejected));
        assert!(diagnostic.contains("line"));
    }

    #[test]
    fn oversized_configuration_is_rejected_before_parsing() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("oversized.json");
        std::fs::write(&path, vec![b' '; 65_537]).unwrap();
        assert!(matches!(load(path), Err(ConfigError::Invalid(_))));
    }

    #[test]
    fn defaults_are_reader_and_eight_hour_session_with_relative_metadata() {
        let (directory, path) = fixture(&valid_json());
        let config = load(path).unwrap();
        assert_eq!(config.public_url.as_str(), "https://cost.example.com/");
        assert_eq!(config.session_ttl_seconds, 28_800);
        assert_eq!(config.providers.len(), 1);
        let provider = &config.providers[0];
        assert_eq!(provider.id, "authentik");
        assert_eq!(provider.label, "Company SSO");
        assert_eq!(
            provider.metadata_path,
            directory.path().join("authentik.xml")
        );
        assert_eq!(provider.default_role, Role::Reader);
        assert!(provider.role_attribute.is_none());
        assert!(provider.role_mappings.is_empty());
    }

    #[test]
    fn absolute_metadata_path_and_explicit_role_mapping_are_preserved() {
        let mut value = valid_json();
        value["providers"][0]["metadata_path"] = json!("/etc/costtorch/okta.xml");
        value["providers"][0]["default_role"] = json!("editor");
        value["providers"][0]["role_attribute"] = json!("groups");
        value["providers"][0]["role_mappings"] =
            json!({"costtorch-admins":"administrator", "publishers":"publisher"});
        let (_directory, path) = fixture(&value);
        let config = load(path).unwrap();
        let provider = &config.providers[0];
        assert_eq!(
            provider.metadata_path,
            PathBuf::from("/etc/costtorch/okta.xml")
        );
        assert_eq!(provider.default_role, Role::Editor);
        assert_eq!(provider.role_attribute.as_deref(), Some("groups"));
        assert_eq!(
            provider.role_mappings["costtorch-admins"],
            Role::Administrator
        );
        assert_eq!(provider.role_mappings["publishers"], Role::Publisher);
    }

    #[test]
    fn https_and_literal_loopback_http_origins_are_accepted() {
        for origin in [
            "https://cost.example.com:8443/",
            "http://localhost:8080",
            "http://127.0.0.1:8080/",
            "http://[::1]:8080",
        ] {
            let mut value = valid_json();
            value["public_url"] = json!(origin);
            let (_directory, path) = fixture(&value);
            assert!(load(path).is_ok(), "origin {origin}");
        }
    }

    #[test]
    fn insecure_credentialed_or_non_origin_urls_are_rejected() {
        for origin in [
            "http://cost.example.com",
            "http://127.1",
            "http://2130706433",
            "http://127.0.0.2",
            "http://localhost.example.com",
            "https://alice:secret@cost.example.com",
            "https://@cost.example.com",
            "https://cost.example.com/path",
            "https://cost.example.com/path/..",
            "https://cost.example.com/%2e/",
            "https://cost.example.com\\",
            "https://cost.example.com?value=1",
            "https://cost.example.com#fragment",
            "file:///tmp",
            "https://",
            " https://cost.example.com",
            "https://cost.exam\nple.com",
        ] {
            let mut value = valid_json();
            value["public_url"] = json!(origin);
            assert_rejected(&value);
        }
    }

    #[test]
    fn sixteen_providers_and_exact_field_length_limits_are_supported() {
        let mut value = valid_json();
        let mut providers = Vec::new();
        for number in 0..16 {
            let mut provider = value["providers"][0].clone();
            provider["id"] = json!(format!("id-{number:061}"));
            provider["label"] = json!("é".repeat(80));
            provider["role_attribute"] = json!("a".repeat(256));
            provider["role_mappings"] = json!({"b".repeat(256): "reader"});
            providers.push(provider);
        }
        value["providers"] = json!(providers);
        let (_directory, path) = fixture(&value);
        let config = load(path).unwrap();
        assert_eq!(config.providers.len(), 16);
        assert_eq!(config.providers[0].id.len(), 64);
        assert_eq!(config.providers[0].label.chars().count(), 80);
    }

    #[test]
    fn session_lifetime_is_bounded() {
        for seconds in [300, 43_200] {
            let mut value = valid_json();
            value["session_ttl_seconds"] = json!(seconds);
            let (_directory, path) = fixture(&value);
            assert_eq!(load(path).unwrap().session_ttl_seconds, seconds);
        }
        for seconds in [0, 299, 43_201, u64::MAX] {
            let mut value = valid_json();
            value["session_ttl_seconds"] = json!(seconds);
            assert_rejected(&value);
        }
    }

    #[test]
    fn provider_count_and_unique_safe_identifiers_are_required() {
        let mut value = valid_json();
        value["providers"] = json!([]);
        assert_rejected(&value);
        value = valid_json();
        value["providers"] = json!(vec![value["providers"][0].clone(); 17]);
        assert_rejected(&value);
        value = valid_json();
        value["providers"] = json!([value["providers"][0].clone(), value["providers"][0].clone()]);
        assert_rejected(&value);
        for id in [
            "",
            "AuthEntik",
            "../authentik",
            "authentik_okta",
            "authentik%20",
            "äuthentik",
            &"a".repeat(65),
        ] {
            value = valid_json();
            value["providers"][0]["id"] = json!(id);
            assert_rejected(&value);
        }
    }

    #[test]
    fn labels_and_metadata_paths_must_not_be_empty() {
        for label in ["", " \t", &"a".repeat(81)] {
            let mut value = valid_json();
            value["providers"][0]["label"] = json!(label);
            assert_rejected(&value);
        }
        let mut value = valid_json();
        value["providers"][0]["metadata_path"] = json!("");
        assert_rejected(&value);
    }

    #[test]
    fn writer_is_never_an_sso_role() {
        let mut value = valid_json();
        value["providers"][0]["default_role"] = json!("writer");
        assert_rejected(&value);
        value = valid_json();
        value["providers"][0]["role_attribute"] = json!("groups");
        value["providers"][0]["role_mappings"] = json!({"writers": "writer"});
        assert_rejected(&value);
    }

    #[test]
    fn role_mappings_require_a_valid_attribute_and_bounded_keys() {
        let mut value = valid_json();
        value["providers"][0]["role_mappings"] = json!({"admins": "administrator"});
        assert_rejected(&value);
        for attribute in ["", " \t", &"a".repeat(257)] {
            value["providers"][0]["role_attribute"] = json!(attribute);
            assert_rejected(&value);
        }
        value["providers"][0]["role_attribute"] = json!("groups");
        for key in ["", " \t", &"a".repeat(257)] {
            value["providers"][0]["role_mappings"] = json!({key: "administrator"});
            assert_rejected(&value);
        }
    }

    #[test]
    fn unknown_fields_and_malformed_json_fail_closed_without_secret_logging() {
        let mut value = valid_json();
        value["unexpected"] = json!("secret-password");
        assert_rejected(&value);
        value = valid_json();
        value["providers"][0]["unexpected"] = json!(true);
        assert_rejected(&value);
        value = valid_json();
        value["providers"][0]["default_role"] = json!("secret-password");
        let (_directory, path) = fixture(&value);
        let error = load(path).unwrap_err();
        assert!(!format!("{error}").contains("secret-password"));
        assert!(!format!("{error:?}").contains("secret-password"));
        assert!(std::error::Error::source(&error).is_some());
        let (directory, path) = fixture(&valid_json());
        std::fs::write(&path, "{\"secret-password\":").unwrap();
        let error = load(path).unwrap_err();
        assert!(!format!("{error}").contains("secret-password"));
        assert!(!format!("{error:?}").contains("secret-password"));
        assert!(std::error::Error::source(&error).is_some());
        drop(directory);
    }
}
