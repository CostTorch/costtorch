//! Strict operator-provisioned SCIM connection configuration.
use crate::{
    auth_primitives::{
        ParseContext, SafeParseError, UrlPolicy, decode_hex_32, is_valid_provider_id,
        parse_trusted_url,
    },
    identities::IdentityProtocol,
    security::Role,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    path::Path,
};
use url::Url;

/// A redacted startup configuration failure.
#[derive(thiserror::Error)]
pub enum ConfigError {
    /// The file could not be read.
    #[error("Cannot read SCIM configuration file")]
    Io(#[source] std::io::Error),
    /// The file is malformed or contains unsupported fields.
    #[error("Invalid SCIM configuration JSON")]
    Json(#[source] SafeParseError),
    /// A configuration value violates provisioning policy.
    #[error("Invalid SCIM connection configuration")]
    Invalid,
    /// The environment variable is not a valid file path.
    #[error("Invalid SCIM configuration environment variable")]
    Environment,
}
impl fmt::Debug for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Binding {
    pub(super) protocol: IdentityProtocol,
    pub(super) provider_id: String,
    pub(super) issuer: String,
}
#[derive(Clone)]
pub(super) struct Connection {
    pub(super) id: String,
    pub(super) bindings: Vec<Binding>,
    pub(super) token_hash: [u8; 32],
    pub(super) default_role: Role,
    pub(super) group_role_mappings: BTreeMap<String, Role>,
    pub(super) group_id_role_mappings: BTreeMap<uuid::Uuid, Role>,
}
impl fmt::Debug for Connection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Connection")
            .field("id", &self.id)
            .field("bindings", &self.bindings)
            .field("default_role", &self.default_role)
            .field("group_role_mappings", &self.group_role_mappings)
            .field("group_id_role_mappings", &self.group_id_role_mappings)
            .finish_non_exhaustive()
    }
}
#[derive(Debug)]
pub(super) struct Config {
    pub(super) public_url: Url,
    pub(super) connections: Vec<Connection>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    public_url: String,
    connections: Vec<RawConnection>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConnection {
    id: String,
    bindings: Vec<Binding>,
    token_hash: String,
    #[serde(default = "reader")]
    default_role: Role,
    #[serde(default)]
    group_role_mappings: BTreeMap<String, Role>,
    #[serde(default)]
    group_id_role_mappings: BTreeMap<uuid::Uuid, Role>,
}
const fn reader() -> Role {
    Role::Reader
}
impl Config {
    pub(super) fn load(path: &Path) -> Result<Self, ConfigError> {
        use std::io::Read;
        let file = std::fs::File::open(path).map_err(ConfigError::Io)?;
        let mut bytes = Vec::new();
        let _ = file
            .take(128 * 1024 + 1)
            .read_to_end(&mut bytes)
            .map_err(ConfigError::Io)?;
        if bytes.len() > 128 * 1024 {
            return Err(ConfigError::Invalid);
        }
        let raw: RawConfig = serde_json::from_slice(&bytes).map_err(|source| {
            ConfigError::Json(SafeParseError::new(ParseContext::Scim, &source))
        })?;
        let public_url =
            parse_trusted_url(&raw.public_url, UrlPolicy::Origin).ok_or(ConfigError::Invalid)?;
        if raw.public_url.len() > 2048 || raw.connections.is_empty() || raw.connections.len() > 16 {
            return Err(ConfigError::Invalid);
        }
        let mut ids = BTreeSet::new();
        let mut bindings = BTreeSet::new();
        let mut protocols = BTreeMap::new();
        let mut hashes = BTreeSet::new();
        let mut connections = Vec::new();
        for connection in raw.connections {
            if !is_valid_provider_id(&connection.id)
                || !ids.insert(connection.id.clone())
                || connection.bindings.is_empty()
                || connection.bindings.len() > 16
                || connection.default_role == Role::Writer
                || connection.group_role_mappings.len() + connection.group_id_role_mappings.len()
                    > 1000
                || connection
                    .group_id_role_mappings
                    .values()
                    .any(|role| *role == Role::Writer)
                || connection.group_role_mappings.iter().any(|(key, role)| {
                    key.trim().is_empty()
                        || key.len() > 1024
                        || key.chars().any(char::is_control)
                        || *role == Role::Writer
                })
            {
                return Err(ConfigError::Invalid);
            }
            for binding in &connection.bindings {
                if protocols
                    .get(&binding.provider_id)
                    .is_some_and(|protocol| *protocol != binding.protocol)
                {
                    return Err(ConfigError::Invalid);
                }
                let _ = protocols.insert(binding.provider_id.clone(), binding.protocol);
                if !is_valid_provider_id(&binding.provider_id)
                    || binding.issuer.trim().is_empty()
                    || binding.issuer.len() > 1024
                    || binding.issuer.chars().any(char::is_control)
                    || !bindings.insert((
                        binding.protocol,
                        binding.provider_id.clone(),
                        binding.issuer.clone(),
                    ))
                {
                    return Err(ConfigError::Invalid);
                }
            }
            let token_hash = decode_hex_32(&connection.token_hash).ok_or(ConfigError::Invalid)?;
            if !hashes.insert(token_hash) {
                return Err(ConfigError::Invalid);
            }
            connections.push(Connection {
                id: connection.id,
                bindings: connection.bindings,
                token_hash,
                default_role: connection.default_role,
                group_role_mappings: connection.group_role_mappings,
                group_id_role_mappings: connection.group_id_role_mappings,
            });
        }
        Ok(Self {
            public_url,
            connections,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::fs;
    fn fixture() -> Value {
        json!({"public_url":"https://costtorch.example.test","connections":[{"id":"authentik","bindings":[{"protocol":"oidc","provider_id":"authentik-oidc","issuer":"https://id.example.test/application/o/costtorch/"},{"protocol":"saml","provider_id":"authentik-saml","issuer":"https://id.example.test/application/saml/costtorch/metadata/"}],"token_hash":"a".repeat(64),"default_role":"reader","group_role_mappings":{"stable-editors":"editor"}}]})
    }
    fn load_value(value: &Value) -> Result<Config, ConfigError> {
        let directory = tempfile::tempdir().map_err(ConfigError::Io)?;
        let path = directory.path().join("scim.json");
        fs::write(&path, value.to_string()).map_err(ConfigError::Io)?;
        Config::load(&path)
    }
    #[test]
    fn explicit_protocol_bindings_and_only_hashes_are_accepted() {
        let config = load_value(&fixture()).unwrap();
        assert_eq!(config.connections.len(), 1);
        assert_eq!(
            config.public_url.origin().ascii_serialization(),
            "https://costtorch.example.test"
        );
        assert_eq!(config.connections[0].token_hash, [170; 32]);
        assert_eq!(config.connections[0].bindings[0].protocol.as_str(), "oidc");
        assert_eq!(config.connections[0].bindings.len(), 2);
        assert_eq!(
            config.connections[0].bindings[0].protocol,
            IdentityProtocol::Oidc
        );
        assert!(!format!("{config:?}").contains(&"a".repeat(64)));
        assert_eq!(
            format!("{:?}", ConfigError::Environment),
            "Invalid SCIM configuration environment variable"
        );
    }
    #[test]
    fn cross_protocol_provider_ids_are_rejected_even_before_login_configuration() {
        let mut value = fixture();
        value["connections"][0]["bindings"][1]["provider_id"] =
            value["connections"][0]["bindings"][0]["provider_id"].clone();
        assert!(load_value(&value).is_err());
    }
    #[test]
    fn malformed_values_are_redacted_from_the_entire_error_chain() {
        use std::error::Error;
        let mut value = fixture();
        let secret = "pasted-private-bearer-never-log";
        value["connections"][0]["default_role"] = json!(secret);
        let error = load_value(&value).unwrap_err();
        let mut current: &dyn Error = &error;
        loop {
            assert!(!format!("{current} {current:?}").contains(secret));
            if let Some(source) = current.source() {
                current = source;
            } else {
                break;
            }
        }
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("oversized.json");
        fs::write(&path, vec![b' '; 128 * 1024 + 1]).unwrap();
        assert!(matches!(Config::load(&path), Err(ConfigError::Invalid)));
    }
    #[test]
    fn duplicate_scopes_and_connection_credentials_are_rejected() {
        let mut value = fixture();
        let mut second = value["connections"][0].clone();
        second["id"] = json!("another");
        value["connections"]
            .as_array_mut()
            .unwrap()
            .push(second.clone());
        assert!(load_value(&value).is_err());
        second["bindings"][0]["provider_id"] = json!("other");
        second["bindings"][1]["provider_id"] = json!("other");
        value["connections"][1] = second;
        assert!(load_value(&value).is_err());
    }
    #[test]
    fn normalized_or_ambiguous_origin_spellings_are_rejected() {
        for origin in [
            "http://127.1",
            "http://2130706433",
            "http://0x7f000001",
            "http://localhost:",
            " https://costtorch.example.test",
            "https://costtorch.example.test/./",
            "https://costtorch.example.test\\",
            "https://costtorch.example.test\n",
        ] {
            let mut value = fixture();
            value["public_url"] = json!(origin);
            assert!(load_value(&value).is_err(), "{origin:?}");
        }
    }
    #[test]
    fn malformed_and_unsafe_origin_role_secret_config_is_rejected() {
        for (key, input) in [
            ("public_url", json!("http://costtorch.example.test")),
            ("public_url", json!("https://person:password@example.test")),
            ("public_url", json!("https://example.test/path")),
            ("unexpected", json!("secret")),
        ] {
            let mut value = fixture();
            value[key] = input;
            assert!(load_value(&value).is_err());
        }
        for (key, input) in [
            ("default_role", json!("writer")),
            ("token_hash", json!("raw-token")),
            ("token", json!("raw-token")),
        ] {
            let mut value = fixture();
            value["connections"][0][key] = input;
            assert!(load_value(&value).is_err());
        }
        for origin in [
            "http://localhost:8080",
            "http://127.0.0.1:8080",
            "http://[::1]:8080",
        ] {
            let mut value = fixture();
            value["public_url"] = json!(origin);
            assert!(load_value(&value).is_ok());
        }
    }
}
