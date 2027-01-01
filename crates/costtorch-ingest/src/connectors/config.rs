//! Typed nonsecret source settings and operator-owned credential profiles.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use url::Url;

use super::ConnectorError;

/// Nonsecret settings saved with a configured S3 source.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct S3SourceConfig {
    /// Operator-provisioned connection profile; clients cannot supply endpoints.
    pub profile_id: String,
    /// Bucket containing already-normalized FOCUS exports.
    pub bucket: String,
    /// Folder prefix within the bucket, or empty for the whole bucket.
    pub prefix: String,
    /// Interval between scans, from sixty seconds to one day.
    #[serde(default = "poll_interval")]
    pub poll_interval_seconds: u64,
    /// Ignore recently modified objects until this settling interval elapses.
    #[serde(default = "settle_delay")]
    pub settle_delay_seconds: u64,
    /// Optional expected interval between new drops, used for freshness display.
    #[serde(default)]
    pub expected_drop_interval_seconds: Option<u64>,
    /// Reject structurally nonconformant input when enabled.
    #[serde(default)]
    pub strict_mode: bool,
    /// Optional explicit FOCUS specification declaration, distinct from inference.
    #[serde(default)]
    pub focus_version_declared: Option<String>,
    /// Optional canonical FOCUS dataset declaration; provider-native input is excluded.
    #[serde(default)]
    pub expected_dataset: Option<String>,
}

const fn poll_interval() -> u64 {
    300
}
const fn settle_delay() -> u64 {
    60
}

impl S3SourceConfig {
    /// Validate the source configuration before saving it or issuing requests.
    ///
    /// # Errors
    /// Rejects invalid names, traversal-like prefixes, unsupported declarations,
    /// and intervals outside the bounded connector settings.
    pub fn validate(&self) -> Result<(), ConnectorError> {
        if !valid_profile_id(&self.profile_id) {
            return Err(ConnectorError::Configuration(
                "profile_id must be a bounded simple identifier",
            ));
        }
        if !valid_bucket(&self.bucket) {
            return Err(ConnectorError::Configuration(
                "bucket must be a valid S3 bucket name",
            ));
        }
        if self.prefix.len() > 1024
            || self.prefix.starts_with('/')
            || self.prefix.contains('\\')
            || self.prefix.chars().any(char::is_control)
            || self
                .prefix
                .split('/')
                .any(|segment| matches!(segment, "." | ".."))
            || self.prefix.contains("//")
            || (!self.prefix.is_empty() && !self.prefix.ends_with('/'))
        {
            return Err(ConnectorError::Configuration(
                "prefix must be empty or a relative folder ending in /",
            ));
        }
        if !(60..=86_400).contains(&self.poll_interval_seconds)
            || self.settle_delay_seconds > 86_400
            || self
                .expected_drop_interval_seconds
                .is_some_and(|interval| !(60..=2_678_400).contains(&interval))
        {
            return Err(ConnectorError::Configuration(
                "poll, settling or expected-drop interval is outside supported bounds",
            ));
        }
        if self
            .focus_version_declared
            .as_deref()
            .is_some_and(|version| {
                !matches!(version, "1.0" | "1.1" | "1.2" | "1.3" | "1.4" | "1.5")
            })
        {
            return Err(ConnectorError::Configuration(
                "declared FOCUS specification must be 1.0 through 1.5",
            ));
        }
        if self.expected_dataset.as_ref().is_some_and(|dataset| {
            ![
                "cost_and_usage",
                "billing_period",
                "invoice_detail",
                "contract_commitment",
                "sku_price",
            ]
            .contains(&dataset.as_str())
        }) {
            return Err(ConnectorError::Configuration(
                "expected_dataset must name a supported FOCUS dataset",
            ));
        }
        Ok(())
    }
}

/// Public connection choices, excluding credential values and environment names.
#[derive(Debug, Clone, Serialize)]
pub struct SafeS3Profile {
    /// Stable profile identifier selected by a configured source.
    pub id: String,
    /// Operator-provided display label.
    pub label: String,
    /// Operator-approved endpoint, without credentials, queries or fragments.
    pub endpoint: String,
    /// Signing region.
    pub region: String,
    /// Whether the operator explicitly enabled plaintext HTTP for this endpoint.
    pub allow_http: bool,
    /// `server_environment` or `workload_identity`; never secret references.
    pub auth_method: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Credentials {
    Environment {
        access_key_id_env: String,
        secret_access_key_env: String,
        session_token_env: Option<String>,
    },
    WorkloadIdentity,
}

/// Validated operator connection configuration, never supplied by browser clients.
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct S3ConnectionProfile {
    pub(super) id: String,
    pub(super) label: String,
    pub(super) endpoint: String,
    pub(super) region: String,
    #[serde(default)]
    pub(super) allow_http: bool,
    #[serde(default = "path_style")]
    pub(super) path_style: bool,
    #[serde(default)]
    pub(super) allowed_buckets: Vec<String>,
    pub(super) credentials: Credentials,
}

impl std::fmt::Debug for S3ConnectionProfile {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("S3ConnectionProfile")
            .field("id", &self.id)
            .field("credentials", &"[redacted]")
            .finish_non_exhaustive()
    }
}

const fn path_style() -> bool {
    true
}

impl S3ConnectionProfile {
    /// Return the explicitly safe display fields of an operator profile.
    pub fn safe(&self) -> SafeS3Profile {
        SafeS3Profile {
            id: self.id.clone(),
            label: self.label.clone(),
            endpoint: self.endpoint.clone(),
            region: self.region.clone(),
            allow_http: self.allow_http,
            auth_method: match self.credentials {
                Credentials::Environment { .. } => "server_environment",
                Credentials::WorkloadIdentity => "workload_identity",
            }
            .into(),
        }
    }
}

/// Immutable registry of operator-provisioned S3 connection profiles.
#[derive(Debug, Clone, Default)]
pub struct S3ConnectionProfiles {
    profiles: Vec<S3ConnectionProfile>,
}

impl S3ConnectionProfiles {
    /// Read the operator JSON from `COSTTORCH_S3_CONNECTION_PROFILES`.
    ///
    /// An absent variable disables connector setup while preserving ingestion.
    ///
    /// # Errors
    /// Rejects malformed JSON or unsafe operator settings.
    pub fn from_environment() -> Result<Self, ConnectorError> {
        Self::from_env_lookup(|name| std::env::var(name))
    }

    /// Resolve operator profiles through an injected environment lookup without touching global env.
    ///
    /// # Errors
    /// Rejects malformed JSON, non-UTF-8 values, or unsafe operator settings.
    pub fn from_env_lookup(
        env: impl Fn(&str) -> Result<String, std::env::VarError>,
    ) -> Result<Self, ConnectorError> {
        match env("COSTTORCH_S3_CONNECTION_PROFILES") {
            Ok(json) => Self::from_json(&json),
            Err(std::env::VarError::NotPresent) => Ok(Self::default()),
            Err(std::env::VarError::NotUnicode(_)) => Err(ConnectorError::Configuration(
                "operator profile JSON must be UTF-8",
            )),
        }
    }

    /// Parse and validate an operator-owned profile registry.
    ///
    /// # Errors
    /// Rejects malformed JSON, duplicate IDs and unsafe endpoints or references.
    pub fn from_json(json: &str) -> Result<Self, ConnectorError> {
        let profiles: Vec<S3ConnectionProfile> =
            serde_json::from_str(json).map_err(ConnectorError::ProfileJson)?;
        if profiles.len() > 64 {
            return Err(ConnectorError::Configuration(
                "at most 64 connection profiles are supported",
            ));
        }
        let mut ids = BTreeSet::new();
        for profile in &profiles {
            if !valid_profile_id(&profile.id)
                || !ids.insert(profile.id.clone())
                || profile.label.trim().is_empty()
                || profile.label.len() > 128
                || profile.label.chars().any(char::is_control)
                || profile.region.is_empty()
                || profile.region.len() > 64
                || !profile
                    .region
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            {
                return Err(ConnectorError::Configuration(
                    "operator profile IDs, labels and signing regions must be valid and unique",
                ));
            }
            let endpoint = Url::parse(&profile.endpoint).map_err(|_| {
                ConnectorError::Configuration("profile endpoint must be an HTTP(S) origin")
            })?;
            if !matches!(endpoint.scheme(), "http" | "https")
                || endpoint.host_str().is_none()
                || !endpoint.username().is_empty()
                || endpoint.password().is_some()
                || endpoint.query().is_some()
                || endpoint.fragment().is_some()
                || endpoint.path() != "/"
                || (endpoint.scheme() == "http" && !profile.allow_http)
            {
                return Err(ConnectorError::Configuration(
                    "profile endpoint requires HTTPS or explicit operator HTTP permission, with no credentials, path, query or fragment",
                ));
            }
            if profile
                .allowed_buckets
                .iter()
                .any(|bucket| !valid_bucket(bucket))
            {
                return Err(ConnectorError::Configuration(
                    "operator bucket allow-list contains an invalid bucket",
                ));
            }
            if let Credentials::Environment {
                access_key_id_env,
                secret_access_key_env,
                session_token_env,
            } = &profile.credentials
                && (!valid_environment_name(access_key_id_env)
                    || !valid_environment_name(secret_access_key_env)
                    || session_token_env
                        .as_ref()
                        .is_some_and(|name| !valid_environment_name(name)))
            {
                return Err(ConnectorError::Configuration(
                    "operator credentials must reference valid environment variable names",
                ));
            }
        }
        Ok(Self { profiles })
    }

    /// Return only connection choices safe to send to the browser.
    pub fn safe_profiles(&self) -> Vec<SafeS3Profile> {
        self.profiles
            .iter()
            .map(S3ConnectionProfile::safe)
            .collect()
    }

    /// Look up an operator-owned profile by its stable identifier.
    pub fn lookup(&self, id: &str) -> Option<&S3ConnectionProfile> {
        self.profiles.iter().find(|profile| profile.id == id)
    }

    /// Validate a source and resolve its permitted operator profile.
    ///
    /// # Errors
    /// Rejects invalid source settings, unknown profiles and disallowed buckets.
    pub fn profile_for(
        &self,
        source: &S3SourceConfig,
    ) -> Result<&S3ConnectionProfile, ConnectorError> {
        source.validate()?;
        let profile = self
            .lookup(&source.profile_id)
            .ok_or(ConnectorError::Configuration(
                "the selected operator connection profile is unavailable",
            ))?;
        if !profile.allowed_buckets.is_empty() && !profile.allowed_buckets.contains(&source.bucket)
        {
            return Err(ConnectorError::Configuration(
                "bucket is not allowed by the selected operator profile",
            ));
        }
        Ok(profile)
    }
}

fn valid_profile_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}
fn valid_environment_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        && !name.as_bytes()[0].is_ascii_digit()
}
fn valid_bucket(bucket: &str) -> bool {
    (3..=63).contains(&bucket.len())
        && bucket.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'-')
        })
        && bucket.as_bytes()[0].is_ascii_alphanumeric()
        && bucket.as_bytes()[bucket.len() - 1].is_ascii_alphanumeric()
        && !bucket.contains("..")
        && bucket.parse::<std::net::Ipv4Addr>().is_err()
}
