//! Provider-independent SAML login and revocable browser sessions.
mod config;

use crate::{
    AppState, auth_primitives, browser_sessions, error::ApiError, identities::IdentityProtocol,
    security::Role,
};
use axum::{
    extract::{Form, Path, State},
    http::{HeaderMap, header},
    response::{IntoResponse, Redirect, Response},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use chrono::{DateTime, Utc};
use saml::{
    ConsumeResponse, IdpDescriptor, LoginTracker, NameIdFormat, ServiceProvider,
    ServiceProviderConfig, SpWantSigned, StartLogin,
    binding::{Binding, Dispatch, SsoResponseBinding, SsoResponseEndpoint},
    dsig::algorithms::{DigestAlgorithm, PeerCryptoPolicy, SignatureAlgorithm},
    replay::{InMemoryReplayCache, ReplayMode},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::{
    io::Read as _,
    path::Path as FilePath,
    sync::Arc,
    time::{Duration, SystemTime},
};
use tokio::sync::Semaphore;

const REQUEST_TTL: Duration = Duration::from_mins(5);
const CLOCK_SKEW: Duration = Duration::from_mins(1);
const MAX_XML_BYTES: usize = 96 * 1024;
const SAML_NS: &str = "urn:oasis:names:tc:SAML:2.0:assertion";
const SAMLP_NS: &str = "urn:oasis:names:tc:SAML:2.0:protocol";

/// Safe startup failures; configuration values and secret keys are not formatted.
#[derive(thiserror::Error)]
pub enum SsoConfigError {
    /// Invalid or unreadable configuration file.
    #[error("invalid SAML configuration")]
    Configuration(#[source] Box<dyn std::error::Error + Send + Sync>),
    /// Trust metadata could not be loaded.
    #[error("cannot read SAML identity provider metadata")]
    MetadataFile(#[source] std::io::Error),
    /// Metadata or protocol configuration is invalid.
    #[error("invalid SAML identity provider metadata or service provider settings")]
    Protocol(#[source] ProtocolConfigError),
    /// Configuration exceeds the supported SAML login profile.
    #[error(
        "SAML configuration must have trusted signing certificates, a valid HTTPS Redirect endpoint, unexpired metadata and unsigned AuthnRequests"
    )]
    Trust,
    /// Durable login trackers require a shared secret.
    #[error("SAML requires COSTTORCH_SAML_TRACKER_KEY containing 64 hexadecimal characters")]
    TrackerKey,
}
impl std::fmt::Debug for SsoConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(self, f)
    }
}

/// Preserved protocol diagnostics whose formatting never includes metadata values.
pub struct ProtocolConfigError {
    source: saml::Error,
}
impl From<saml::Error> for ProtocolConfigError {
    fn from(source: saml::Error) -> Self {
        Self { source }
    }
}
impl std::fmt::Display for ProtocolConfigError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match &self.source {
            saml::Error::XmlParse(_) => "SAML metadata XML parsing failed",
            saml::Error::XmlEmit(_) => "SAML metadata XML emission failed",
            saml::Error::X509Parse => "SAML certificate parsing failed",
            _ => "SAML protocol or trust validation failed",
        })
    }
}
impl std::fmt::Debug for ProtocolConfigError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(self, formatter)
    }
}
impl std::error::Error for ProtocolConfigError {}
fn protocol_error(source: saml::Error) -> SsoConfigError {
    SsoConfigError::Protocol(source.into())
}

/// Safe discovery information, excluding trust and authorization configuration.
#[derive(Debug, Clone, Serialize)]
pub struct ProviderInfo {
    /// Stable deployment-local provider identifier.
    pub id: String,
    /// Operator-selected login button label.
    pub label: String,
    /// Same-origin login endpoint.
    pub login_url: String,
}

#[derive(Debug)]
struct Provider {
    config: config::ProviderConfig,
    idp: IdpDescriptor,
    sp: ServiceProvider,
    config_hash: String,
}

/// Validated SAML trust configuration and bounded login admission.
pub struct Sso {
    origin: String,
    secure: bool,
    session_ttl: Duration,
    providers: Vec<Provider>,
    tracker_key: [u8; 32],
    pub(crate) admission: Arc<Semaphore>,
    verification: Arc<Semaphore>,
}
impl std::fmt::Debug for Sso {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sso")
            .field("origin", &self.origin)
            .field("providers", &self.provider_info())
            .finish_non_exhaustive()
    }
}

impl Sso {
    pub(crate) fn origin(&self) -> &str {
        &self.origin
    }
    pub(crate) const fn secure(&self) -> bool {
        self.secure
    }
    pub(crate) fn issuer(&self, id: &str) -> Option<&str> {
        self.providers
            .iter()
            .find(|provider| provider.config.id == id)
            .map(|provider| provider.idp.entity_id.as_str())
    }
    pub(crate) fn accepts_session(&self, id: &str, config_hash: &str) -> bool {
        self.accepts_session_at(id, config_hash, SystemTime::now())
    }
    pub(crate) fn accepts_session_at(&self, id: &str, config_hash: &str, now: SystemTime) -> bool {
        self.providers.iter().any(|provider| {
            provider.config.id == id
                && provider.config_hash == config_hash
                && provider.idp.valid_until.is_none_or(|expiry| expiry > now)
        })
    }
    /// Load SSO only when explicitly configured, with a shared tracker sealing key.
    ///
    /// # Errors
    /// Rejects invalid configuration, trust metadata, or missing tracker secrets.
    pub fn from_environment() -> Result<Option<Arc<Self>>, SsoConfigError> {
        let Some(config) =
            config::from_environment().map_err(|e| SsoConfigError::Configuration(Box::new(e)))?
        else {
            return Ok(None);
        };
        let key =
            std::env::var("COSTTORCH_SAML_TRACKER_KEY").map_err(|_| SsoConfigError::TrackerKey)?;
        let tracker_key = parse_key(&key)?;
        Self::build_at(config, tracker_key, SystemTime::now())
            .map(Arc::new)
            .map(Some)
    }

    /// Load a configuration file with an explicit shared 256-bit tracker key.
    ///
    /// # Errors
    /// Rejects invalid configuration or metadata.
    pub fn load(
        path: impl AsRef<FilePath>,
        tracker_key: [u8; 32],
    ) -> Result<Arc<Self>, SsoConfigError> {
        let config = config::load(path).map_err(|e| SsoConfigError::Configuration(Box::new(e)))?;
        Self::build_at(config, tracker_key, SystemTime::now()).map(Arc::new)
    }

    fn build_at(
        config: config::Config,
        tracker_key: [u8; 32],
        now: SystemTime,
    ) -> Result<Self, SsoConfigError> {
        let origin = config.public_url.origin().ascii_serialization();
        let secure = config.public_url.scheme() == "https";
        let mut providers = Vec::new();
        for provider_config in config.providers {
            let mut metadata = Vec::new();
            let _ = std::fs::File::open(&provider_config.metadata_path)
                .map_err(SsoConfigError::MetadataFile)?
                .take(96 * 1024 + 1)
                .read_to_end(&mut metadata)
                .map_err(SsoConfigError::MetadataFile)?;
            if metadata.len() > MAX_XML_BYTES {
                return Err(SsoConfigError::Trust);
            }
            let mut idp = IdpDescriptor::from_metadata_xml(&metadata).map_err(protocol_error)?;
            idp.valid_until = metadata_expiry(&metadata)?;
            let endpoint = idp
                .sso_endpoint(Binding::HttpRedirect)
                .ok_or(SsoConfigError::Trust)?;
            let endpoint = url::Url::parse(&endpoint.url).map_err(|_| SsoConfigError::Trust)?;
            let local_http = !secure
                && endpoint.scheme() == "http"
                && matches!(
                    endpoint.host_str(),
                    Some("localhost" | "127.0.0.1" | "[::1]")
                );
            if idp.signing_certs.is_empty()
                || idp.entity_id.is_empty()
                || idp.entity_id.len() > 1024
                || idp.want_authn_requests_signed
                || idp.valid_until.is_some_and(|expiry| expiry <= now)
                || !(endpoint.scheme() == "https" || local_http)
                || !endpoint.username().is_empty()
                || endpoint.password().is_some()
                || endpoint.fragment().is_some()
            {
                return Err(SsoConfigError::Trust);
            }
            let base = format!("{origin}/api/v1/auth/saml/{}", provider_config.id);
            let sp = ServiceProvider::new(ServiceProviderConfig {
                entity_id: format!("{base}/metadata"),
                acs: vec![SsoResponseEndpoint::post(format!("{base}/acs"), 0, true)],
                slo: vec![],
                name_id_formats: vec![NameIdFormat::Persistent],
                signing_key: None,
                decryption_key: None,
                sign_authn_requests: false,
                want_signed: SpWantSigned {
                    response: true,
                    assertions: true,
                },
                allow_unsolicited: false,
                default_peer_crypto_policy: PeerCryptoPolicy::strong_defaults(),
                verifier: None,
                outbound_signature_algorithm: SignatureAlgorithm::RsaSha256,
                outbound_digest_algorithm: DigestAlgorithm::Sha256,
            })
            .map_err(protocol_error)?;
            let policy = serde_json::json!({"origin":origin,"ttl":config.session_ttl_seconds,"default_role":provider_config.default_role,"role_attribute":provider_config.role_attribute,"role_mappings":provider_config.role_mappings});
            let mut digest = Sha256::new();
            digest.update(metadata);
            digest.update(policy.to_string());
            digest.update(tracker_key);
            let config_hash = hex::encode(digest.finalize());
            providers.push(Provider {
                config: provider_config,
                idp,
                sp,
                config_hash,
            });
        }
        Ok(Self {
            origin,
            secure,
            session_ttl: Duration::from_secs(config.session_ttl_seconds),
            providers,
            tracker_key,
            admission: Arc::new(Semaphore::new(4)),
            verification: Arc::new(Semaphore::new(4)),
        })
    }

    /// Advertise configured providers without exposing certificates or role rules.
    pub fn provider_info(&self) -> Vec<ProviderInfo> {
        self.providers
            .iter()
            .map(|p| ProviderInfo {
                id: p.config.id.clone(),
                label: p.config.label.clone(),
                login_url: format!("/api/v1/auth/saml/{}/login", p.config.id),
            })
            .collect()
    }
    fn provider(&self, id: &str) -> Result<&Provider, ApiError> {
        self.providers
            .iter()
            .find(|p| p.config.id == id)
            .ok_or_else(|| ApiError::NotFound("Unknown SSO provider".into()))
    }
    fn metadata(&self, id: &str) -> Result<Response, ApiError> {
        let xml = self
            .provider(id)?
            .sp
            .metadata_xml(false)
            .map_err(|_| failed_login())?;
        Ok((
            [(header::CONTENT_TYPE, "application/samlmetadata+xml")],
            xml,
        )
            .into_response())
    }
    async fn start(&self, pool: &PgPool, id: &str) -> Result<Response, ApiError> {
        self.start_at(pool, id, SystemTime::now()).await
    }

    async fn start_at(
        &self,
        pool: &PgPool,
        id: &str,
        now: SystemTime,
    ) -> Result<Response, ApiError> {
        let provider = self.provider(id)?;
        if provider.idp.valid_until.is_some_and(|expiry| expiry <= now) {
            return Err(failed_login());
        }
        let browser = browser_sessions::random_token();
        let relay = browser_sessions::random_token();
        let result = provider
            .sp
            .start_login(
                &provider.idp,
                StartLogin {
                    relay_state: Some(&relay),
                    binding: Binding::HttpRedirect,
                    force_authn: false,
                    is_passive: false,
                    requested_name_id_format: Some(NameIdFormat::Persistent),
                    requested_authn_context: None,
                    acs_index: None,
                    acs_url: Some(&provider.sp.config().acs[0].url),
                    response_binding: Some(SsoResponseBinding::HttpPost),
                },
            )
            .map_err(|_| failed_login())?;
        let tracker = result
            .tracker
            .to_payload()
            .seal(&self.tracker_key)
            .map_err(|_| failed_login())?;
        let Dispatch::Redirect(url) = result.dispatch else {
            return Err(failed_login());
        };
        // Serialize login creation to impose a global bound across application replicas.
        let mut tx = pool.begin().await?;
        let _ = sqlx::query("SELECT pg_advisory_xact_lock(728419023)")
            .execute(&mut *tx)
            .await?;
        let _ = sqlx::query("DELETE FROM sso_login_requests WHERE expires_at<=now()")
            .execute(&mut *tx)
            .await?;
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM sso_login_requests")
            .fetch_one(&mut *tx)
            .await?;
        if count >= 10000 {
            return Err(ApiError::Conflict(
                "SSO login capacity is busy; retry later".into(),
            ));
        }
        let _ = sqlx::query("INSERT INTO sso_login_requests(request_id,relay_hash,browser_hash,provider_id,config_hash,tracker,expires_at) VALUES($1,$2,$3,$4,$5,$6,now()+interval '5 minutes')")
            .bind(result.tracker.request_id()).bind(browser_sessions::hash(&relay)).bind(browser_sessions::hash(&browser)).bind(id).bind(&provider.config_hash).bind(tracker).execute(&mut *tx).await?;
        tx.commit().await?;
        let mut response = Redirect::to(url.as_str()).into_response();
        let _ = response.headers_mut().insert(
            header::SET_COOKIE,
            browser_sessions::pending_cookie(
                self.secure,
                IdentityProtocol::Saml,
                &browser,
                REQUEST_TTL.as_secs(),
            )?,
        );
        Ok(response)
    }

    async fn complete(
        &self,
        pool: &PgPool,
        id: &str,
        headers: &HeaderMap,
        form: SamlForm,
        scim: Option<&crate::scim::Scim>,
    ) -> Result<Response, ApiError> {
        let provider = self.provider(id)?;
        let pending_name = browser_sessions::pending_name(self.secure, IdentityProtocol::Saml);
        let browser = browser_sessions::cookie(headers, pending_name).ok_or_else(failed_login)?;
        if !browser_sessions::is_token(&form.relay_state) || form.saml_response.len() > 128 * 1024 {
            return Err(failed_login());
        }
        let row:Option<(String,String)> = sqlx::query_as("SELECT request_id,tracker FROM sso_login_requests WHERE relay_hash=$1 AND browser_hash=$2 AND provider_id=$3 AND config_hash=$4 AND expires_at>now()")
            .bind(browser_sessions::hash(&form.relay_state)).bind(browser_sessions::hash(&browser)).bind(id).bind(&provider.config_hash).fetch_optional(pool).await?;
        let (request_id, blob) = row.ok_or_else(failed_login)?;
        let now = SystemTime::now();
        let tracker = LoginTracker::open(&blob, &self.tracker_key, now, REQUEST_TTL)
            .map_err(|_| failed_login())?;
        let xml = STANDARD
            .decode(&form.saml_response)
            .map_err(|_| failed_login())?;
        if xml.len() > MAX_XML_BYTES || tracker.request_id() != request_id {
            return Err(failed_login());
        }
        let sp = provider.sp.clone();
        let idp = provider.idp.clone();
        let relay = form.relay_state;
        let identity = bounded_verification(self.verification.clone(), move || {
            let cache = InMemoryReplayCache::default();
            let identity = sp
                .consume_response(ConsumeResponse {
                    idp: &idp,
                    peer_crypto_policy: None,
                    saml_response: &xml,
                    binding: SsoResponseBinding::HttpPost,
                    relay_state: Some(&relay),
                    tracker: Some(&tracker),
                    expected_destination: &sp.config().acs[0].url,
                    now,
                    clock_skew: CLOCK_SKEW,
                    replay_cache: Some(&cache),
                    replay_mode: ReplayMode::All,
                    holder_of_key_cert: None,
                })
                .map_err(|_| failed_login())?;
            validate_envelope(&xml, &sp.config().acs[0].url, now)?;
            if identity.name_id().format != NameIdFormat::Persistent
                || identity.name_id().value.trim().is_empty()
                || identity.name_id().value.len() > 1024
                || identity
                    .name_id()
                    .name_qualifier
                    .as_ref()
                    .is_some_and(|qualifier| qualifier != &idp.entity_id)
                || identity.assertion_id().len() > 256
                || identity.not_on_or_after() <= now
                || identity.subject_confirmation_not_on_or_after() <= now
            {
                return Err(failed_login());
            }
            Ok(identity)
        })
        .await?;
        let role = mapped_role(&provider.config, identity.attributes());
        let commit_now = SystemTime::now();
        let ttl_expiry = commit_now
            .checked_add(self.session_ttl)
            .ok_or_else(failed_login)?;
        let expiry = identity
            .session_not_on_or_after()
            .map_or(ttl_expiry, |expiry| expiry.min(ttl_expiry));
        // Recheck expiry against the post-verification clock and require at least
        // 1 second remaining so we never replace an active session with an expired
        // one or emit Max-Age=0.
        if expiry
            .duration_since(commit_now)
            .ok()
            .is_none_or(|remaining| remaining < Duration::from_secs(1))
        {
            return Err(failed_login());
        }
        let token = browser_sessions::random_token();
        let subject = &identity.name_id().value;
        let mut tx = pool.begin().await?;
        let consumed:Option<i64> = sqlx::query_scalar("DELETE FROM sso_login_requests WHERE request_id=$1 AND browser_hash=$2 AND provider_id=$3 AND config_hash=$4 AND expires_at>now() RETURNING id")
            .bind(request_id).bind(browser_sessions::hash(&browser)).bind(id).bind(&provider.config_hash).fetch_optional(&mut *tx).await?;
        if consumed.is_none() {
            return Err(failed_login());
        }
        let verified = crate::identities::SsoIdentity {
            protocol: IdentityProtocol::Saml,
            provider_id: id.to_string(),
            issuer: provider.idp.entity_id.clone(),
            subject: subject.clone(),
            role,
            name: None,
        };
        let resolved = crate::identities::resolve_sso_identity(&mut tx, &verified, scim).await?;
        let _ = sqlx::query("DELETE FROM sso_sessions WHERE expires_at<=now()")
            .execute(&mut *tx)
            .await?;
        let _ = sqlx::query("DELETE FROM sso_assertion_replays WHERE expires_at<=now()")
            .execute(&mut *tx)
            .await?;
        let assertion_record: Option<i64> = sqlx::query_scalar("INSERT INTO sso_assertion_replays(provider_id,assertion_id,expires_at) VALUES($1,$2,$3) ON CONFLICT(provider_id,assertion_id) DO NOTHING RETURNING id")
            .bind(id).bind(identity.assertion_id()).bind(DateTime::<Utc>::from(identity.not_on_or_after())).fetch_optional(&mut *tx).await?;
        if assertion_record.is_none() {
            return Err(failed_login());
        }
        let session:Option<i64> = sqlx::query_scalar("INSERT INTO sso_sessions(token_hash,actor_id,provider_id,config_hash,assertion_id,expires_at,identity_id) VALUES($1,$2,$3,$4,$5,$6,$7) ON CONFLICT(provider_id,assertion_id) DO NOTHING RETURNING id")
            .bind(browser_sessions::hash(&token)).bind(resolved.actor_id).bind(id).bind(&provider.config_hash).bind(identity.assertion_id()).bind(DateTime::<Utc>::from(expiry)).bind(resolved.identity_id).fetch_optional(&mut *tx).await?;
        if session.is_none() {
            return Err(failed_login());
        }
        browser_sessions::remove_previous_session(&mut tx, headers, self.secure).await?;
        tx.commit().await?;
        let seconds = expiry
            .duration_since(SystemTime::now())
            .map_or(1, |remaining| remaining.as_secs().max(1));
        browser_sessions::login_response(self.secure, IdentityProtocol::Saml, &token, seconds)
    }
}

fn parse_key(value: &str) -> Result<[u8; 32], SsoConfigError> {
    auth_primitives::decode_hex_32(value).ok_or(SsoConfigError::TrackerKey)
}

async fn bounded_verification<T: Send + 'static>(
    budget: Arc<Semaphore>,
    work: impl FnOnce() -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    let permit = budget
        .try_acquire_owned()
        .map_err(|_| ApiError::Conflict("SSO verification capacity is busy; retry later".into()))?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        work()
    })
    .await
    .map_err(|_| failed_login())?
}

fn metadata_expiry(xml: &[u8]) -> Result<Option<SystemTime>, SsoConfigError> {
    const MD_NS: &str = "urn:oasis:names:tc:SAML:2.0:metadata";
    let text = std::str::from_utf8(xml).map_err(|_| SsoConfigError::Trust)?;
    let document = roxmltree::Document::parse(text).map_err(|_| SsoConfigError::Trust)?;
    let root = document.root_element();
    if !root.has_tag_name((MD_NS, "EntityDescriptor")) {
        return Err(SsoConfigError::Trust);
    }
    let mut descriptors = root
        .children()
        .filter(|node| node.has_tag_name((MD_NS, "IDPSSODescriptor")));
    let descriptor = descriptors.next().ok_or(SsoConfigError::Trust)?;
    if descriptors.next().is_some() {
        return Err(SsoConfigError::Trust);
    }
    [root, descriptor]
        .iter()
        .filter_map(|node| node.attribute("validUntil"))
        .map(|value| {
            DateTime::parse_from_rfc3339(value)
                .map(|value| SystemTime::from(value.with_timezone(&Utc)))
                .map_err(|_| SsoConfigError::Trust)
        })
        .collect::<Result<Vec<_>, _>>()
        .map(|values| values.into_iter().min())
}
fn failed_login() -> ApiError {
    ApiError::Forbidden(
        "SSO login could not be verified. Start a new sign-in from CostTorch.".into(),
    )
}
fn mapped_role(config: &config::ProviderConfig, attributes: &[saml::Attribute]) -> Role {
    let Some(name) = &config.role_attribute else {
        return config.default_role;
    };
    attributes
        .iter()
        .filter(|attr| &attr.name == name)
        .flat_map(|attr| &attr.values)
        .filter_map(|value| config.role_mappings.get(value))
        .copied()
        .max_by_key(|role| role.rank())
        .unwrap_or(config.default_role)
}

fn validate_envelope(xml: &[u8], destination: &str, now: SystemTime) -> Result<(), ApiError> {
    let text = std::str::from_utf8(xml).map_err(|_| failed_login())?;
    let document = roxmltree::Document::parse(text).map_err(|_| failed_login())?;
    let root = document.root_element();
    if !root.has_tag_name((SAMLP_NS, "Response"))
        || root.attribute("Destination") != Some(destination)
    {
        return Err(failed_login());
    }
    let assertion = root
        .children()
        .find(|node| node.has_tag_name((SAML_NS, "Assertion")))
        .ok_or_else(failed_login)?;
    for node in [root, assertion] {
        let instant =
            DateTime::parse_from_rfc3339(node.attribute("IssueInstant").ok_or_else(failed_login)?)
                .map_err(|_| failed_login())?;
        let instant: SystemTime = instant.with_timezone(&Utc).into();
        if instant > now.checked_add(CLOCK_SKEW).ok_or_else(failed_login)?
            || now
                .duration_since(instant)
                .is_ok_and(|age| age > REQUEST_TTL + CLOCK_SKEW)
        {
            return Err(failed_login());
        }
    }
    if assertion
        .children()
        .filter(|node| node.has_tag_name((SAML_NS, "AuthnStatement")))
        .count()
        != 1
    {
        return Err(failed_login());
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SamlForm {
    #[serde(rename = "SAMLResponse")]
    saml_response: String,
    #[serde(rename = "RelayState")]
    relay_state: String,
}
fn enabled(state: &AppState) -> Result<&Sso, ApiError> {
    state
        .sso
        .as_deref()
        .ok_or_else(|| ApiError::NotFound("SSO is not configured".into()))
}

pub(crate) async fn metadata(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    enabled(&state)?.metadata(&id)
}
pub(crate) async fn login(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    enabled(&state)?.start(&state.pool, &id).await
}
pub(crate) async fn acs(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Form(form): Form<SamlForm>,
) -> Result<Response, ApiError> {
    enabled(&state)?
        .complete(&state.pool, &id, &headers, form, state.scim.as_deref())
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{HeaderMap, HeaderValue, header};

    #[tokio::test]
    async fn cancelled_verification_keeps_its_budget_until_blocking_work_finishes() {
        let budget = Arc::new(Semaphore::new(1));
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let task = tokio::spawn(bounded_verification(budget.clone(), move || {
            started_tx.send(()).map_err(|()| failed_login())?;
            release_rx.recv().map_err(|_| failed_login())?;
            Ok(())
        }));
        started_rx.await.unwrap();
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        assert_eq!(budget.available_permits(), 0);
        release_tx.send(()).unwrap();
        let _permit = tokio::time::timeout(Duration::from_secs(1), budget.acquire())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(budget.available_permits(), 0);
    }

    #[test]
    fn metadata_validity_uses_earliest_expiry_and_rejects_ambiguous_aggregates() {
        let xml = br#"<EntityDescriptor xmlns="urn:oasis:names:tc:SAML:2.0:metadata" validUntil="2020-01-01T00:00:00Z"><IDPSSODescriptor validUntil="2099-01-01T00:00:00Z"/></EntityDescriptor>"#;
        assert!(metadata_expiry(xml).unwrap().unwrap() < SystemTime::now());
        let aggregate = br#"<EntitiesDescriptor xmlns="urn:oasis:names:tc:SAML:2.0:metadata"><EntityDescriptor><IDPSSODescriptor/></EntityDescriptor></EntitiesDescriptor>"#;
        assert!(metadata_expiry(aggregate).is_err());
        let duplicate = br#"<EntityDescriptor xmlns="urn:oasis:names:tc:SAML:2.0:metadata"><IDPSSODescriptor/><IDPSSODescriptor/></EntityDescriptor>"#;
        assert!(metadata_expiry(duplicate).is_err());
    }

    #[test]
    fn startup_errors_do_not_format_metadata_or_tracker_secrets() {
        use std::error::Error as _;
        let secret = "untrusted-secret-value";
        let error = protocol_error(saml::Error::XmlParse(secret.into()));
        assert!(!format!("{error}").contains(secret));
        assert!(!format!("{error:?}").contains(secret));
        let mut source = error.source();
        while let Some(error) = source {
            assert!(!format!("{error}: {error:?}").contains(secret));
            source = error.source();
        }
        assert!(parse_key(secret).is_err());
        assert_eq!(parse_key(&"a".repeat(64)).unwrap(), [0xaa; 32]);
    }

    #[test]
    fn cookie_parser_rejects_duplicate_and_malformed_session_tokens() {
        let token = "a".repeat(64);
        let mut headers = HeaderMap::new();
        let _ = headers.insert(
            header::COOKIE,
            HeaderValue::from_str(&format!("other=1; __Host-costtorch_session={token}")).unwrap(),
        );
        assert_eq!(
            browser_sessions::cookie(&headers, "__Host-costtorch_session"),
            Some(token.clone())
        );
        let _ = headers.append(
            header::COOKIE,
            HeaderValue::from_str(&format!("__Host-costtorch_session={token}")).unwrap(),
        );
        assert_eq!(
            browser_sessions::cookie(&headers, "__Host-costtorch_session"),
            None
        );
        let _ = headers.insert(
            header::COOKIE,
            HeaderValue::from_static("__Host-costtorch_session=bad"),
        );
        assert_eq!(
            browser_sessions::cookie(&headers, "__Host-costtorch_session"),
            None
        );
    }

    #[test]
    fn csrf_requires_origin_and_a_token_derived_from_the_session() {
        let token = "b".repeat(64);
        let mut headers = HeaderMap::new();
        assert!(!browser_sessions::valid_csrf(
            &headers,
            &token,
            "https://costtorch.example"
        ));
        let _ = headers.insert(
            "x-costtorch-csrf",
            HeaderValue::from_str(&browser_sessions::csrf_for_token(&token)).unwrap(),
        );
        assert!(!browser_sessions::valid_csrf(
            &headers,
            &token,
            "https://costtorch.example"
        ));
        let _ = headers.insert(
            header::ORIGIN,
            HeaderValue::from_static("https://evil.example"),
        );
        assert!(!browser_sessions::valid_csrf(
            &headers,
            &token,
            "https://costtorch.example"
        ));
        let _ = headers.insert(
            header::ORIGIN,
            HeaderValue::from_static("https://costtorch.example"),
        );
        assert!(browser_sessions::valid_csrf(
            &headers,
            &token,
            "https://costtorch.example"
        ));
        assert!(!browser_sessions::valid_csrf(
            &headers,
            &"c".repeat(64),
            "https://costtorch.example"
        ));
    }

    #[test]
    fn tokens_and_csrf_are_separate_unpredictable_values() {
        let one = browser_sessions::random_token();
        let two = browser_sessions::random_token();
        assert_ne!(one, two);
        assert_eq!(one.len(), 64);
        assert_ne!(
            browser_sessions::csrf_for_token(&one),
            browser_sessions::hash(&one)
        );
        assert_ne!(browser_sessions::csrf_for_token(&one), one);
    }
}
