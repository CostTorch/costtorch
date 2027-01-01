//! Strict opt-in `OpenID` Connect configuration.

use crate::auth_primitives::{
    ParseContext, SafeParseError, UrlPolicy, is_valid_provider_id, parse_trusted_url,
};
use crate::security::Role;
use openidconnect::{ClientSecret, IssuerUrl};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Read as _,
    path::{Path, PathBuf},
};
use url::Url;

#[derive(Debug)]
pub(super) struct Config {
    pub(super) public_url: Url,
    pub(super) session_ttl_seconds: u64,
    pub(super) providers: Vec<ProviderConfig>,
}

#[derive(Debug)]
pub(super) struct ProviderConfig {
    pub(super) id: String,
    pub(super) label: String,
    pub(super) issuer: IssuerUrl,
    pub(super) client_id: String,
    pub(super) client_secret: Option<ClientSecret>,
    pub(super) auth_method: AuthMethod,
    pub(super) endpoint_origins: BTreeSet<String>,
    pub(super) scopes: Vec<String>,
    pub(super) trusted_audiences: BTreeSet<String>,
    pub(super) default_role: Role,
    pub(super) role_claim: Option<String>,
    pub(super) role_mappings: BTreeMap<String, Role>,
}

#[derive(Debug, Clone, Copy, Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum AuthMethod {
    ClientSecretBasic,
    ClientSecretPost,
    None,
}

#[derive(thiserror::Error)]
pub(super) enum ConfigError {
    #[error("Cannot read OIDC configuration")]
    Read(#[source] std::io::Error),
    // The original parser error is retained, but its rejected values must never
    // become an error source formatted by startup logging.
    #[error("Cannot parse OIDC configuration")]
    Parse(#[source] SafeParseError),
    #[error("Invalid OIDC configuration: {0}")]
    Invalid(&'static str),
}
impl std::fmt::Debug for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(self, f)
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
    issuer: String,
    client_id: String,
    #[serde(default)]
    client_secret_env: Option<String>,
    #[serde(default)]
    client_secret_file: Option<PathBuf>,
    #[serde(default)]
    token_endpoint_auth_method: Option<AuthMethod>,
    #[serde(default)]
    allowed_endpoint_origins: Vec<String>,
    #[serde(default)]
    scopes: Vec<String>,
    #[serde(default)]
    trusted_audiences: Vec<String>,
    #[serde(default = "default_role")]
    default_role: Role,
    #[serde(default)]
    role_claim: Option<String>,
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
    from_optional_path(std::env::var_os("COSTTORCH_OIDC_CONFIG").map(PathBuf::from))
}
fn from_optional_path(path: Option<PathBuf>) -> Result<Option<Config>, ConfigError> {
    path.map(load).transpose()
}
pub(super) fn load(path: impl AsRef<Path>) -> Result<Config, ConfigError> {
    load_with_env(path, |name| std::env::var(name))
}

pub(super) fn load_with_env(
    path: impl AsRef<Path>,
    env: impl Fn(&str) -> Result<String, std::env::VarError>,
) -> Result<Config, ConfigError> {
    let path = path.as_ref();
    let bytes = read_bounded(path, 64 * 1024, "configuration exceeds 64 KiB")?;
    let raw: RawConfig = serde_json::from_slice(&bytes)
        .map_err(|error| ConfigError::Parse(SafeParseError::new(ParseContext::Oidc, &error)))?;
    let public_url = parse_url(&raw.public_url, false)?;
    if !(300..=43_200).contains(&raw.session_ttl_seconds)
        || !(1..=16).contains(&raw.providers.len())
    {
        return Err(ConfigError::Invalid(
            "provide 1 to 16 providers and session_ttl_seconds between 300 and 43200",
        ));
    }
    let mut ids = BTreeSet::new();
    let base = path.parent().unwrap_or_else(|| Path::new("."));
    let providers = raw
        .providers
        .into_iter()
        .map(|raw| {
            if !ids.insert(raw.id.clone()) {
                return Err(ConfigError::Invalid("provider ids must be unique"));
            }
            provider(raw, base, &env)
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Config {
        public_url,
        session_ttl_seconds: raw.session_ttl_seconds,
        providers,
    })
}

fn read_bounded(path: &Path, limit: usize, message: &'static str) -> Result<Vec<u8>, ConfigError> {
    let count = u64::try_from(limit).map_err(|_| ConfigError::Invalid(message))?;
    let mut bytes = Vec::new();
    let _ = std::fs::File::open(path)
        .map_err(ConfigError::Read)?
        .take(count + 1)
        .read_to_end(&mut bytes)
        .map_err(ConfigError::Read)?;
    if bytes.len() > limit {
        return Err(ConfigError::Invalid(message));
    }
    Ok(bytes)
}

pub(super) fn parse_url(value: &str, allow_path: bool) -> Result<Url, ConfigError> {
    let policy = if allow_path {
        UrlPolicy::Endpoint
    } else {
        UrlPolicy::Origin
    };
    parse_trusted_url(value, policy).ok_or(ConfigError::Invalid(
        "URLs require HTTPS or literal loopback HTTP, without credentials, queries, fragments or ambiguous syntax",
    ))
}
fn text(value: &str, limit: usize) -> bool {
    !value.trim().is_empty() && value.len() <= limit && !value.chars().any(char::is_control)
}
fn provider(
    raw: RawProvider,
    base: &Path,
    env: &impl Fn(&str) -> Result<String, std::env::VarError>,
) -> Result<ProviderConfig, ConfigError> {
    if !is_valid_provider_id(&raw.id)
        || !text(&raw.label, 320)
        || raw.label.chars().count() > 80
        || !text(&raw.client_id, 255)
    {
        return Err(ConfigError::Invalid(
            "invalid provider id, label or client_id",
        ));
    }
    if raw.default_role == Role::Writer
        || raw.role_mappings.values().any(|r| *r == Role::Writer)
        || raw.role_claim.as_ref().is_some_and(|v| !text(v, 256))
        || (!raw.role_mappings.is_empty() && raw.role_claim.is_none())
        || raw.role_mappings.len() > 64
        || raw.role_mappings.keys().any(|k| !text(k, 256))
    {
        return Err(ConfigError::Invalid(
            "invalid OIDC role policy; writer is not a personal identity role",
        ));
    }
    if !text(&raw.issuer, 1024) {
        return Err(ConfigError::Invalid(
            "issuer must contain at most 1024 bytes",
        ));
    }
    let parsed_issuer = parse_url(&raw.issuer, true)?;
    let issuer = IssuerUrl::new(raw.issuer).map_err(|_| ConfigError::Invalid("invalid issuer"))?;
    let mut endpoint_origins = BTreeSet::from([parsed_issuer.origin().ascii_serialization()]);
    if raw.allowed_endpoint_origins.len() > 16 {
        return Err(ConfigError::Invalid("too many endpoint origins"));
    }
    for origin in raw.allowed_endpoint_origins {
        let _ = endpoint_origins.insert(parse_url(&origin, false)?.origin().ascii_serialization());
    }
    if raw.scopes.len() > 16
        || raw.scopes.iter().any(|s| {
            s.is_empty()
                || s.len() > 128
                || s == "offline_access"
                || !s
                    .bytes()
                    .all(|b| b == 0x21 || (0x23..=0x5b).contains(&b) || (0x5d..=0x7e).contains(&b))
        })
    {
        return Err(ConfigError::Invalid(
            "scopes must be bounded OAuth scope tokens without offline_access",
        ));
    }
    if raw.trusted_audiences.len() > 16 || raw.trusted_audiences.iter().any(|a| !text(a, 255)) {
        return Err(ConfigError::Invalid("invalid trusted_audiences"));
    }
    if raw.client_secret_env.is_some() && raw.client_secret_file.is_some() {
        return Err(ConfigError::Invalid(
            "choose client_secret_env or client_secret_file",
        ));
    }
    let secret = if let Some(name) = raw.client_secret_env {
        if name.is_empty()
            || name.len() > 128
            || !name
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        {
            return Err(ConfigError::Invalid(
                "client_secret_env must name an uppercase ASCII environment variable",
            ));
        }
        Some(env(&name).map_err(|_| {
            ConfigError::Invalid("client secret environment variable is unavailable")
        })?)
    } else if let Some(path) = raw.client_secret_file {
        let bytes = read_bounded(
            &base.join(path),
            4097,
            "client secret exceeds supported size",
        )?;
        Some(
            String::from_utf8(bytes)
                .map_err(|_| ConfigError::Invalid("client secret must be UTF-8"))?
                .trim_end_matches('\n')
                .to_string(),
        )
    } else {
        None
    };
    if secret.as_ref().is_some_and(|s| !text(s, 4096)) {
        return Err(ConfigError::Invalid(
            "client secret must be nonempty and bounded without controls",
        ));
    }
    let auth_method = raw.token_endpoint_auth_method.unwrap_or_else(|| {
        if secret.is_some() {
            AuthMethod::ClientSecretBasic
        } else {
            AuthMethod::None
        }
    });
    if (auth_method == AuthMethod::None) != secret.is_none() {
        return Err(ConfigError::Invalid(
            "token endpoint authentication must match client secret presence",
        ));
    }
    Ok(ProviderConfig {
        id: raw.id,
        label: raw.label,
        issuer,
        client_id: raw.client_id,
        client_secret: secret.map(ClientSecret::new),
        auth_method,
        endpoint_origins,
        scopes: raw.scopes,
        trusted_audiences: raw.trusted_audiences.into_iter().collect(),
        default_role: raw.default_role,
        role_claim: raw.role_claim,
        role_mappings: raw.role_mappings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn valid_json() -> Value {
        json!({"public_url":"https://costtorch.example","providers":[{
            "id":"authentik","label":"Company account","issuer":"https://auth.example/application/o/costtorch/","client_id":"costtorch"
        }]})
    }

    fn parse(value: &Value) -> Result<Config, ConfigError> {
        let directory = tempfile::tempdir().map_err(ConfigError::Read)?;
        let path = directory.path().join("oidc.json");
        std::fs::write(&path, value.to_string()).map_err(ConfigError::Read)?;
        load(&path)
    }

    #[test]
    fn defaults_are_reader_and_explicit_opt_in() {
        assert!(from_optional_path(None).unwrap().is_none());
        let config = parse(&valid_json()).unwrap();
        assert_eq!(config.session_ttl_seconds, 28_800);
        assert_eq!(config.providers[0].default_role, Role::Reader);
        assert!(config.providers[0].client_secret.is_none());
    }

    #[test]
    fn accepts_generic_org_and_path_issuers() {
        for issuer in [
            "https://example.okta.com",
            "https://example.okta.com/oauth2/default",
            "http://localhost:19090/application/o/costtorch/",
        ] {
            let mut value = valid_json();
            value["providers"][0]["issuer"] = json!(issuer);
            assert!(parse(&value).is_ok(), "{issuer}");
        }
    }

    #[test]
    fn rejects_ambiguous_origins_and_untrusted_http_issuers() {
        for origin in [
            "http://example.com",
            "https://user:password@example.com",
            "https://example.com/path",
            "https://example.com/?x=1",
            "https://example.com/#x",
            "http://127.1",
            "http://127.0.0.1.evil",
            "https://example.com\\evil",
        ] {
            let mut value = valid_json();
            value["public_url"] = json!(origin);
            assert!(parse(&value).is_err(), "{origin}");
        }
        for issuer in [
            "http://10.0.0.1/oidc",
            "http://example.com",
            "https://user:password@example.com",
            "https://example.com/issuer?x=1",
            "https://example.com/issuer#x",
            "http://127.1",
            "http://LOCALHOST",
        ] {
            let mut value = valid_json();
            value["providers"][0]["issuer"] = json!(issuer);
            assert!(parse(&value).is_err(), "{issuer}");
        }
    }

    #[test]
    fn rejects_duplicate_ids_inline_secrets_and_invalid_role_policy() {
        let mut value = valid_json();
        value["providers"] = json!([value["providers"][0].clone(), value["providers"][0].clone()]);
        assert!(parse(&value).is_err());
        let mut value = valid_json();
        value["providers"][0]["client_secret"] = json!("must-not-appear-in-error");
        let error = parse(&value).unwrap_err();
        assert!(!format!("{error:?} {error}").contains("must-not-appear-in-error"));
        for changed in [
            json!({"default_role":"writer"}),
            json!({"role_mappings":{"Admins":"administrator"}}),
            json!({"role_claim":"groups","role_mappings":{"Admins":"writer"}}),
        ] {
            let mut value = valid_json();
            for (key, field) in changed.as_object().unwrap() {
                value["providers"][0][key] = field.clone();
            }
            assert!(parse(&value).is_err());
        }
    }

    #[test]
    fn endpoint_exceptions_are_explicit_origins_and_scopes_do_not_request_refresh_tokens() {
        let mut value = valid_json();
        value["providers"][0]["allowed_endpoint_origins"] =
            json!(["https://oauth2.googleapis.com"]);
        assert!(parse(&value).is_ok());
        value["providers"][0]["allowed_endpoint_origins"] =
            json!(["https://oauth2.googleapis.com/token"]);
        assert!(parse(&value).is_err());
        for scope in ["offline_access", "contains spaces", "bad\\scope"] {
            let mut value = valid_json();
            value["providers"][0]["scopes"] = json!([scope]);
            assert!(parse(&value).is_err());
        }
    }

    #[test]
    fn client_secret_env_resolves_through_injected_lookup() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("oidc.json");
        let mut value = valid_json();
        value["providers"][0]["client_secret_env"] = json!("OIDC_TEST_SECRET");
        std::fs::write(&path, value.to_string()).unwrap();

        let loaded = load_with_env(&path, |name| match name {
            "OIDC_TEST_SECRET" => Ok("resolved-secret-value".to_owned()),
            _ => Err(std::env::VarError::NotPresent),
        })
        .unwrap();
        assert_eq!(
            loaded.providers[0].auth_method,
            AuthMethod::ClientSecretBasic
        );
        assert!(loaded.providers[0].client_secret.is_some());

        let missing = load_with_env(&path, |_| Err(std::env::VarError::NotPresent));
        assert!(missing.is_err());

        let blank = load_with_env(&path, |_| Ok("   ".to_owned()));
        assert!(blank.is_err());

        value["providers"][0]["client_secret_env"] = json!("lowercase_invalid");
        std::fs::write(&path, value.to_string()).unwrap();
        assert!(load_with_env(&path, |_| Ok("secret".to_owned())).is_err());
    }
}
