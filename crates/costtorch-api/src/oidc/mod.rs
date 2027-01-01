//! Provider-independent `OpenID` Connect login using authorization code and PKCE.
//!
//! Provider tokens exist only during verification. CostTorch issues its own revocable
//! browser session after an exact issuer and subject identity has been verified.
mod config;

use crate::{
    AppState, browser_sessions,
    error::ApiError,
    identities::{self, IdentityProtocol, SsoIdentity},
    security::Role,
    sso::ProviderInfo,
};
use aes_gcm::{
    Aes256Gcm,
    aead::{Aead, Generate as _, KeyInit, Nonce as AeadNonce, Payload},
};
use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use bigdecimal::BigDecimal;
use chrono::{DateTime, Utc};
use openidconnect::{
    AccessTokenHash, AsyncHttpClient, AuthType, AuthUrl, AuthorizationCode,
    ClaimsVerificationError, ClientId, CsrfToken, EndpointNotSet, EndpointSet, HttpRequest,
    HttpResponse, Nonce, OAuth2TokenResponse, PkceCodeChallenge, PkceCodeVerifier, RedirectUrl,
    Scope, SignatureVerificationError, TokenResponse, TokenUrl,
    core::{
        CoreAuthenticationFlow, CoreClient, CoreIdToken, CoreJsonWebKeySet,
        CoreJwsSigningAlgorithm, CoreProviderMetadata,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::PgPool;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path as FilePath,
    pin::Pin,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::{Mutex, Semaphore};
use url::Url;

const FLOW_SECONDS: u64 = 300;
const PENDING_CAPACITY: i64 = 10_000;
// A shared PostgreSQL namespace serializes capacity decisions across replicas.
const CAPACITY_LOCK: i64 = 728_419_027;
const HTTP_LIMIT: usize = 256 * 1024;
const REFRESH_INTERVAL: Duration = Duration::from_mins(1);
type ReadyClient = CoreClient<
    EndpointSet,
    EndpointNotSet,
    EndpointNotSet,
    EndpointNotSet,
    EndpointSet,
    EndpointNotSet,
>;

/// A safely formatted startup failure. Provider responses and secrets are omitted.
pub struct OidcError {
    message: &'static str,
    source: Option<Box<dyn std::error::Error + Send + Sync>>,
}
impl std::fmt::Display for OidcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message)
    }
}
impl std::fmt::Debug for OidcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(self, f)
    }
}
impl std::error::Error for OidcError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.source
            .as_deref()
            .map(|error| -> &(dyn std::error::Error + 'static) { error })
    }
}
impl OidcError {
    fn trust() -> Self {
        Self {
            message: "OIDC provider discovery or signing-key trust validation failed",
            source: None,
        }
    }
    fn configuration(error: config::ConfigError) -> Self {
        Self {
            message: "Cannot load OIDC configuration",
            source: Some(Box::new(error)),
        }
    }
}

/// Configured trusted issuers and the keys used to encrypt pending login state.
pub struct Oidc {
    origin: String,
    secure: bool,
    session_ttl: u64,
    cipher: Aes256Gcm,
    providers: BTreeMap<String, Arc<Provider>>,
    pub(crate) admission: Arc<Semaphore>,
    http: reqwest::Client,
}
impl std::fmt::Debug for Oidc {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Oidc")
            .field("providers", &self.providers.len())
            .finish_non_exhaustive()
    }
}
struct Provider {
    config: config::ProviderConfig,
    config_hash: String,
    authorization_url: Url,
    token_url: Url,
    jwks_url: Url,
    redirect_url: Url,
    algorithms: Vec<CoreJwsSigningAlgorithm>,
    keys: Mutex<KeyCache>,
    verification: Arc<Semaphore>,
}
struct KeyCache {
    keys: CoreJsonWebKeySet,
    kids: BTreeSet<String>,
    last_refresh: Option<Instant>,
    generation: u64,
}
#[derive(Debug)]
enum TokenVerificationFailure {
    Signature,
    Rejected(ApiError),
}
impl From<ApiError> for TokenVerificationFailure {
    fn from(error: ApiError) -> Self {
        Self::Rejected(error)
    }
}
impl TokenVerificationFailure {
    fn into_api_error(self) -> ApiError {
        match self {
            Self::Signature => failed_login(),
            Self::Rejected(error) => error,
        }
    }
}

impl KeyCache {
    fn can_refresh_at(&self, now: Instant) -> bool {
        self.last_refresh
            .is_none_or(|last| now.saturating_duration_since(last) >= REFRESH_INTERVAL)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Tracker {
    verifier: String,
    nonce: String,
    issued_at: i64,
}
#[derive(sqlx::FromRow)]
struct Pending {
    tracker: String,
    created_at: DateTime<Utc>,
}

impl Oidc {
    /// Load opt-in OIDC configuration. With no path, no secrets or network are read.
    ///
    /// # Errors
    /// Returns a safely formatted error for invalid configuration, missing tracker keys, or untrusted discovery.
    pub async fn from_environment() -> Result<Option<Arc<Self>>, OidcError> {
        let Some(config) = config::from_environment().map_err(OidcError::configuration)? else {
            return Ok(None);
        };
        let key = std::env::var("COSTTORCH_OIDC_TRACKER_KEY").map_err(|_| tracker_error())?;
        Self::from_config(config, parse_key(&key)?).await.map(Some)
    }
    /// Load a trusted provider configuration using an explicitly supplied tracker key.
    ///
    /// # Errors
    /// Returns a safely formatted error for invalid configuration or untrusted provider discovery.
    pub async fn load(
        path: impl AsRef<FilePath>,
        tracker_key: [u8; 32],
    ) -> Result<Arc<Self>, OidcError> {
        Self::from_config(
            config::load(path).map_err(OidcError::configuration)?,
            tracker_key,
        )
        .await
    }
    async fn from_config(
        config: config::Config,
        tracker_key: [u8; 32],
    ) -> Result<Arc<Self>, OidcError> {
        let http = crate::http_client_builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(2))
            .timeout(Duration::from_secs(5))
            .build()
            .map_err(|_| OidcError::trust())?;
        let origin = config.public_url.origin().ascii_serialization();
        let mut providers = BTreeMap::new();
        let verification = Arc::new(Semaphore::new(8));
        for provider in config.providers {
            let mut prepared = discover(
                &http,
                provider,
                &config.public_url,
                config.session_ttl_seconds,
                &tracker_key,
            )
            .await?;
            prepared.verification = verification.clone();
            let _ = providers.insert(prepared.config.id.clone(), Arc::new(prepared));
        }
        Ok(Arc::new(Self {
            secure: config.public_url.scheme() == "https",
            origin,
            session_ttl: config.session_ttl_seconds,
            cipher: Aes256Gcm::new((&tracker_key).into()),
            providers,
            admission: Arc::new(Semaphore::new(16)),
            http,
        }))
    }
    /// Browser origin shared by all configured identity providers.
    pub fn origin(&self) -> &str {
        &self.origin
    }
    /// Whether browser credentials require HTTPS.
    pub const fn secure(&self) -> bool {
        self.secure
    }
    /// Public login choices without configuration or client secrets.
    pub fn provider_info(&self) -> Vec<ProviderInfo> {
        self.providers
            .values()
            .map(|provider| ProviderInfo {
                id: provider.config.id.clone(),
                label: provider.config.label.clone(),
                login_url: format!("/api/v1/auth/oidc/{}/login", provider.config.id),
            })
            .collect()
    }
    /// Exact trusted issuer used to scope a provider identity.
    pub fn issuer(&self, id: &str) -> Option<&str> {
        self.providers
            .get(id)
            .map(|provider| provider.config.issuer.as_str())
    }
    /// Changing trusted identity or role policy immediately invalidates older sessions.
    pub fn accepts_session(&self, id: &str, config_hash: &str) -> bool {
        self.providers
            .get(id)
            .is_some_and(|provider| provider.config_hash == config_hash)
    }

    /// Begin one browser-bound authorization code flow with a durable encrypted verifier.
    ///
    /// # Errors
    /// Returns an error for an unknown provider, failed encryption, or unavailable durable storage.
    pub async fn start(&self, pool: &PgPool, id: &str) -> Result<Response, ApiError> {
        let provider = self.provider(id)?;
        let client = provider.client(CoreJsonWebKeySet::new(Vec::new()));
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let mut authorization = client
            .authorize_url(
                CoreAuthenticationFlow::AuthorizationCode,
                CsrfToken::new_random,
                Nonce::new_random,
            )
            .set_pkce_challenge(challenge);
        for scope in &provider.config.scopes {
            authorization = authorization.add_scope(Scope::new(scope.clone()));
        }
        let (url, state, nonce) = authorization.url();
        let browser = browser_sessions::random_token();
        let state_hash = browser_sessions::hash(state.secret());
        let browser_hash = browser_sessions::hash(&browser);
        let tracker = Tracker {
            verifier: verifier.secret().clone(),
            nonce: nonce.secret().clone(),
            issued_at: Utc::now().timestamp(),
        };
        let encrypted = self.encrypt(&tracker, &aad(provider, &state_hash, &browser_hash))?;
        let work = async {
            let mut tx = pool.begin().await?;
            let _ = sqlx::query("SELECT pg_advisory_xact_lock($1)")
                .bind(CAPACITY_LOCK)
                .execute(&mut *tx)
                .await?;
            let _ = sqlx::query("DELETE FROM oidc_login_requests WHERE expires_at<=now()")
                .execute(&mut *tx)
                .await?;
            let _ = sqlx::query("DELETE FROM oidc_code_replays WHERE expires_at<=now()")
                .execute(&mut *tx)
                .await?;
            let pending: i64 = sqlx::query_scalar("SELECT count(*) FROM oidc_login_requests")
                .fetch_one(&mut *tx)
                .await?;
            if pending >= PENDING_CAPACITY {
                return Err(ApiError::Conflict(
                    "OIDC login capacity is busy; retry later".into(),
                ));
            }
            let _ = sqlx::query("INSERT INTO oidc_login_requests(provider_id,config_hash,state_hash,browser_hash,tracker,expires_at) VALUES($1,$2,$3,$4,$5,now()+interval '5 minutes')")
                .bind(id).bind(&provider.config_hash).bind(state_hash).bind(browser_hash).bind(encrypted).execute(&mut *tx).await?;
            tx.commit().await?;
            Ok::<_, ApiError>(())
        };
        db_deadline(work).await?;
        let mut response = Redirect::to(url.as_str()).into_response();
        let _ = response.headers_mut().append(
            header::SET_COOKIE,
            browser_sessions::pending_cookie(
                self.secure,
                IdentityProtocol::Oidc,
                &browser,
                FLOW_SECONDS,
            )?,
        );
        Ok(response)
    }
    fn provider(&self, id: &str) -> Result<&Arc<Provider>, ApiError> {
        self.providers
            .get(id)
            .ok_or_else(|| ApiError::NotFound("OIDC provider is not configured".into()))
    }
    fn encrypt(&self, tracker: &Tracker, aad: &[u8]) -> Result<String, ApiError> {
        let nonce = AeadNonce::<Aes256Gcm>::try_generate().map_err(|_| failed_login())?;
        let plaintext = serde_json::to_vec(tracker).map_err(|_| failed_login())?;
        let ciphertext = self
            .cipher
            .encrypt(
                &nonce,
                Payload {
                    msg: &plaintext,
                    aad,
                },
            )
            .map_err(|_| failed_login())?;
        let mut result = nonce.to_vec();
        result.extend(ciphertext);
        Ok(URL_SAFE_NO_PAD.encode(result))
    }
    fn decrypt(&self, tracker: &str, aad: &[u8]) -> Result<Tracker, ApiError> {
        let ciphertext = URL_SAFE_NO_PAD
            .decode(tracker)
            .map_err(|_| failed_login())?;
        if !(29..=8192).contains(&ciphertext.len()) {
            return Err(failed_login());
        }
        let plaintext = self
            .cipher
            .decrypt(
                ciphertext[..12].try_into().map_err(|_| failed_login())?,
                Payload {
                    msg: &ciphertext[12..],
                    aad,
                },
            )
            .map_err(|_| failed_login())?;
        serde_json::from_slice(&plaintext).map_err(|_| failed_login())
    }
    pub(crate) async fn complete(
        &self,
        pool: &PgPool,
        id: &str,
        headers: &HeaderMap,
        callback: Callback,
        scim: Option<&crate::scim::Scim>,
    ) -> Result<Response, ApiError> {
        let provider = self.provider(id)?;
        let state = callback
            .state
            .filter(|value| bounded(value, 1024))
            .ok_or_else(failed_login)?;
        let browser = browser_sessions::cookie(
            headers,
            browser_sessions::pending_name(self.secure, IdentityProtocol::Oidc),
        )
        .ok_or_else(failed_login)?;
        let state_hash = browser_sessions::hash(&state);
        let browser_hash = browser_sessions::hash(&browser);
        // Commit this claim before contacting the provider. A failed or interrupted
        // exchange burns the flow, so concurrent callbacks can never exchange twice.
        let pending: Pending = db_deadline(async {
            sqlx::query_as("UPDATE oidc_login_requests SET consumed_at=now() WHERE provider_id=$1 AND config_hash=$2 AND state_hash=$3 AND browser_hash=$4 AND expires_at>now() AND consumed_at IS NULL RETURNING tracker,created_at")
                .bind(id).bind(&provider.config_hash).bind(&state_hash).bind(&browser_hash).fetch_optional(pool).await?.ok_or_else(failed_login)
        }).await?;
        if callback.error.is_some()
            || callback
                .iss
                .as_ref()
                .is_some_and(|issuer| issuer != provider.config.issuer.as_str())
        {
            return Err(failed_login());
        }
        let code = callback
            .code
            .filter(|value| bounded(value, 4096))
            .ok_or_else(failed_login)?;
        let tracker = self.decrypt(&pending.tracker, &aad(provider, &state_hash, &browser_hash))?;
        if tracker.issued_at < pending.created_at.timestamp() - 60
            || tracker.issued_at > Utc::now().timestamp() + 60
        {
            return Err(failed_login());
        }
        let keys = provider.keys.lock().await.keys.clone();
        let client = provider.client(keys);
        let http = BoundedHttp(self.http.clone());
        let token = client
            .exchange_code(AuthorizationCode::new(code.clone()))
            .set_pkce_verifier(PkceCodeVerifier::new(tracker.verifier))
            .request_async(&http)
            .await
            .map_err(|_| failed_login())?;
        let id_token = token.id_token().ok_or_else(failed_login)?;
        let raw_token = id_token.to_string();
        let identity = provider
            .verify(
                &self.http,
                &raw_token,
                &tracker.nonce,
                pending.created_at,
                token.access_token(),
            )
            .await?;
        let session_token = browser_sessions::random_token();
        let code_hash = browser_sessions::hash(&code);
        db_deadline(async {
            let mut tx = pool.begin().await?;
            let inserted: Option<i64> = sqlx::query_scalar("INSERT INTO oidc_code_replays(provider_id,code_hash,expires_at) VALUES($1,$2,now()+interval '15 minutes') ON CONFLICT(provider_id,code_hash) DO NOTHING RETURNING id")
                .bind(id).bind(&code_hash).fetch_optional(&mut *tx).await?;
            if inserted.is_none() { return Err(failed_login()); }
            let resolved = identities::resolve_sso_identity(&mut tx, &identity, scim).await?;
            let seconds = i64::try_from(self.session_ttl).map_err(|_| failed_login())?;
            let _ = sqlx::query("INSERT INTO sso_sessions(token_hash,actor_id,identity_id,provider_id,config_hash,assertion_id,expires_at,protocol) VALUES($1,$2,$3,$4,$5,$6,now()+$7*interval '1 second','oidc')")
                .bind(browser_sessions::hash(&session_token)).bind(resolved.actor_id).bind(resolved.identity_id).bind(id).bind(&provider.config_hash).bind(&code_hash).bind(seconds).execute(&mut *tx).await?;
            browser_sessions::remove_previous_session(&mut tx, headers, self.secure).await?;
            tx.commit().await?;
            Ok(())
        }).await?;
        browser_sessions::login_response(
            self.secure,
            IdentityProtocol::Oidc,
            &session_token,
            self.session_ttl,
        )
    }
}
impl Provider {
    fn client(&self, keys: CoreJsonWebKeySet) -> ReadyClient {
        let mut client = CoreClient::new(
            ClientId::new(self.config.client_id.clone()),
            self.config.issuer.clone(),
            keys,
        )
        .set_auth_uri(AuthUrl::from_url(self.authorization_url.clone()))
        .set_token_uri(TokenUrl::from_url(self.token_url.clone()))
        .set_redirect_uri(RedirectUrl::from_url(self.redirect_url.clone()))
        .set_auth_type(match self.config.auth_method {
            config::AuthMethod::ClientSecretBasic => AuthType::BasicAuth,
            config::AuthMethod::ClientSecretPost | config::AuthMethod::None => {
                AuthType::RequestBody
            }
        });
        if let Some(secret) = &self.config.client_secret {
            client = client.set_client_secret(secret.clone());
        }
        client
    }
    async fn verify(
        self: &Arc<Self>,
        http: &reqwest::Client,
        raw: &str,
        nonce: &str,
        created_at: DateTime<Utc>,
        access_token: &openidconnect::AccessToken,
    ) -> Result<SsoIdentity, ApiError> {
        self.verify_at(
            http,
            raw,
            nonce,
            created_at,
            access_token,
            Utc::now,
            Instant::now,
        )
        .await
    }

    async fn verify_at(
        self: &Arc<Self>,
        http: &reqwest::Client,
        raw: &str,
        nonce: &str,
        created_at: DateTime<Utc>,
        access_token: &openidconnect::AccessToken,
        now_utc: impl Fn() -> DateTime<Utc> + Copy + Send + 'static,
        now_instant: impl Fn() -> Instant + Send + Sync,
    ) -> Result<SsoIdentity, ApiError> {
        let header = jwt_header(raw)?;
        let mut cache = self.keys.lock().await;
        if header
            .kid
            .as_ref()
            .is_some_and(|kid| !cache.kids.contains(kid))
            && cache.can_refresh_at(now_instant())
        {
            self.refresh(http, &mut cache, now_instant()).await?;
        }
        let generation = cache.generation;
        let keys = cache.keys.clone();
        drop(cache);
        let first = self
            .verify_with_keys_at(keys, raw, nonce, created_at, access_token, now_utc)
            .await?;
        match first {
            Ok(identity) => Ok(identity),
            Err(TokenVerificationFailure::Rejected(error)) => Err(error),
            Err(TokenVerificationFailure::Signature) => {
                // Providers may rotate material while keeping a key id, or omit
                // kid for a single signing key. Retry only signature selection or
                // cryptography failures, never failed identity/nonce/time claims.
                let mut cache = self.keys.lock().await;
                if cache.generation == generation {
                    let refresh_at = now_instant();
                    if !cache.can_refresh_at(refresh_at) {
                        return Err(failed_login());
                    }
                    self.refresh(http, &mut cache, refresh_at).await?;
                }
                let keys = cache.keys.clone();
                drop(cache);
                self.verify_with_keys_at(keys, raw, nonce, created_at, access_token, now_utc)
                    .await?
                    .map_err(TokenVerificationFailure::into_api_error)
            }
        }
    }
    async fn refresh(
        &self,
        http: &reqwest::Client,
        cache: &mut KeyCache,
        now: Instant,
    ) -> Result<(), ApiError> {
        // The cache mutex makes refresh singleflight. Failed attempts are also
        // throttled, and a generation lets concurrent verifiers reuse its result.
        cache.last_refresh = Some(now);
        let (keys, kids) = fetch_keys(http, &self.jwks_url)
            .await
            .map_err(|_| failed_login())?;
        cache.keys = keys;
        cache.kids = kids;
        cache.generation += 1;
        Ok(())
    }
    async fn verify_with_keys_at(
        self: &Arc<Self>,
        keys: CoreJsonWebKeySet,
        raw: &str,
        nonce: &str,
        created_at: DateTime<Utc>,
        access_token: &openidconnect::AccessToken,
        now_utc: impl Fn() -> DateTime<Utc> + Copy + Send + 'static,
    ) -> Result<Result<SsoIdentity, TokenVerificationFailure>, ApiError> {
        let provider = self.clone();
        let raw = raw.to_string();
        let nonce = nonce.to_string();
        let access_token = access_token.clone();
        let permit = self.verification.clone().try_acquire_owned().map_err(|_| {
            ApiError::Conflict("OIDC verification capacity is busy; retry later".into())
        })?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            provider.verify_claims(keys, &raw, &nonce, created_at, &access_token, now_utc())
        })
        .await
        .map_err(|_| failed_login())
    }
    fn verify_claims(
        &self,
        keys: CoreJsonWebKeySet,
        raw: &str,
        nonce: &str,
        created_at: DateTime<Utc>,
        access_token: &openidconnect::AccessToken,
        now: DateTime<Utc>,
    ) -> Result<SsoIdentity, TokenVerificationFailure> {
        let client = self.client(keys);
        let audiences = &self.config.trusted_audiences;
        let verifier = client
            .id_token_verifier()
            .set_allowed_algs(self.algorithms.clone())
            .set_time_fn(move || now)
            .set_other_audience_verifier_fn(move |audience| audiences.contains(audience.as_str()));
        let id_token: CoreIdToken =
            serde_json::from_value(Value::String(raw.to_string())).map_err(|_| failed_login())?;
        let nonce = Nonce::new(nonce.to_string());
        let claims = id_token
            .claims(&verifier, &nonce)
            .map_err(|error| match error {
                ClaimsVerificationError::SignatureVerification(
                    SignatureVerificationError::CryptoError(_)
                    | SignatureVerificationError::NoMatchingKey,
                ) => TokenVerificationFailure::Signature,
                _ => TokenVerificationFailure::Rejected(failed_login()),
            })?;
        // openidconnect 4.0.1 intentionally leaves azp verification to callers.
        if claims
            .authorized_party()
            .is_some_and(|party| party.as_str() != self.config.client_id)
            || (claims.audiences().len() > 1 && claims.authorized_party().is_none())
            || claims.issue_time() > now + chrono::Duration::seconds(60)
            || claims.issue_time() < created_at - chrono::Duration::seconds(60)
            || claims.expiration() <= claims.issue_time()
        {
            return Err(failed_login().into());
        }
        if let Some(expected) = claims.access_token_hash() {
            let actual = AccessTokenHash::from_token(
                access_token,
                id_token.signing_alg().map_err(|_| failed_login())?,
                id_token
                    .signing_key(&verifier)
                    .map_err(|_| failed_login())?,
            )
            .map_err(|_| failed_login())?;
            if &actual != expected {
                return Err(failed_login().into());
            }
        }
        let subject = claims.subject().as_str();
        if !bounded(subject, 255) {
            return Err(failed_login().into());
        }
        // Additional role/display claims are read only after the complete ID token
        // has passed signature, issuer, audience, nonce and time verification.
        let payload = raw.split('.').nth(1).ok_or_else(failed_login)?;
        let values: Value = serde_json::from_slice(
            &URL_SAFE_NO_PAD
                .decode(payload)
                .map_err(|_| failed_login())?,
        )
        .map_err(|_| failed_login())?;
        // nbf is an optional registered JWT claim that the OIDC library does not
        // model. Enforce its validity after verifying the signed payload.
        if let Some(value) = values.get("nbf") {
            let number = value.as_number().ok_or_else(failed_login)?.to_string();
            if number.len() > 64 {
                return Err(failed_login().into());
            }
            let timestamp = number.parse::<BigDecimal>().map_err(|_| failed_login())?;
            if timestamp > numeric_date(now + chrono::Duration::seconds(60))
                || timestamp >= numeric_date(claims.expiration())
            {
                return Err(failed_login().into());
            }
        }
        let name = values
            .get("name")
            .or_else(|| values.get("preferred_username"))
            .and_then(Value::as_str)
            .filter(|value| bounded(value, 255))
            .map(str::to_string);
        Ok(SsoIdentity {
            protocol: IdentityProtocol::Oidc,
            provider_id: self.config.id.clone(),
            issuer: self.config.issuer.to_string(),
            subject: subject.to_string(),
            role: mapped_role(&self.config, &values)?,
            name,
        })
    }
}

#[derive(Deserialize)]
struct JwtHeader {
    alg: String,
    #[serde(default)]
    kid: Option<String>,
    #[serde(default)]
    crit: Option<Value>,
    #[serde(default)]
    jku: Option<Value>,
    #[serde(default)]
    x5u: Option<Value>,
}
fn jwt_header(raw: &str) -> Result<JwtHeader, ApiError> {
    if raw.len() > 128 * 1024 || raw.split('.').count() != 3 {
        return Err(failed_login());
    }
    let bytes = URL_SAFE_NO_PAD
        .decode(raw.split('.').next().ok_or_else(failed_login)?)
        .map_err(|_| failed_login())?;
    if bytes.len() > 4096 {
        return Err(failed_login());
    }
    let header: JwtHeader = serde_json::from_slice(&bytes).map_err(|_| failed_login())?;
    if !allowed_algorithm_name(&header.alg)
        || header.kid.as_ref().is_some_and(|kid| !bounded(kid, 255))
        || header.crit.is_some()
        || header.jku.is_some()
        || header.x5u.is_some()
    {
        return Err(failed_login());
    }
    Ok(header)
}
fn allowed_algorithm_name(algorithm: &str) -> bool {
    matches!(
        algorithm,
        "RS256" | "RS384" | "RS512" | "PS256" | "PS384" | "PS512" | "ES256" | "ES384" | "EdDSA"
    )
}
fn supported_algorithm(algorithm: &CoreJwsSigningAlgorithm) -> bool {
    serde_json::to_value(algorithm)
        .ok()
        .and_then(|value| value.as_str().map(allowed_algorithm_name))
        .unwrap_or(false)
}
async fn discover(
    http: &reqwest::Client,
    config: config::ProviderConfig,
    public_url: &Url,
    session_ttl: u64,
    tracker_key: &[u8; 32],
) -> Result<Provider, OidcError> {
    let discovery = Url::parse(&format!(
        "{}/.well-known/openid-configuration",
        config.issuer.as_str().trim_end_matches('/')
    ))
    .map_err(|_| OidcError::trust())?;
    let bytes = get_json(http, &discovery).await?;
    let raw: Value = serde_json::from_slice(&bytes).map_err(|_| OidcError::trust())?;
    let metadata: CoreProviderMetadata =
        serde_json::from_slice(&bytes).map_err(|_| OidcError::trust())?;
    if metadata.issuer().as_str() != config.issuer.as_str()
        || !raw
            .get("code_challenge_methods_supported")
            .and_then(Value::as_array)
            .is_some_and(|methods| methods.iter().any(|value| value.as_str() == Some("S256")))
        || !raw
            .get("response_types_supported")
            .and_then(Value::as_array)
            .is_some_and(|types| types.iter().any(|value| value.as_str() == Some("code")))
    {
        return Err(OidcError::trust());
    }
    let method = match config.auth_method {
        config::AuthMethod::ClientSecretBasic => "client_secret_basic",
        config::AuthMethod::ClientSecretPost => "client_secret_post",
        config::AuthMethod::None => "none",
    };
    if raw
        .get("token_endpoint_auth_methods_supported")
        .and_then(Value::as_array)
        .is_some_and(|methods| !methods.iter().any(|value| value.as_str() == Some(method)))
    {
        return Err(OidcError::trust());
    }
    let authorization_url = trusted_endpoint(metadata.authorization_endpoint().as_str(), &config)?;
    let token_url = trusted_endpoint(
        metadata
            .token_endpoint()
            .ok_or_else(OidcError::trust)?
            .as_str(),
        &config,
    )?;
    let jwks_url = trusted_endpoint(metadata.jwks_uri().as_str(), &config)?;
    let algorithms: Vec<_> = metadata
        .id_token_signing_alg_values_supported()
        .iter()
        .filter(|algorithm| supported_algorithm(algorithm))
        .cloned()
        .collect();
    if algorithms.is_empty() {
        return Err(OidcError::trust());
    }
    let (keys, kids) = fetch_keys(http, &jwks_url).await?;
    let redirect_url = public_url
        .join(&format!("/api/v1/auth/oidc/{}/callback", config.id))
        .map_err(|_| OidcError::trust())?;
    let policy = serde_json::json!({"version":1,"origin":public_url.as_str(),"ttl":session_ttl,"issuer":config.issuer.as_str(),"client":config.client_id,"secret":config.client_secret.as_ref().map(|secret| browser_sessions::hash(secret.secret())),"tracker":browser_sessions::hash(&URL_SAFE_NO_PAD.encode(tracker_key)),"auth_method":config.auth_method,"endpoints":config.endpoint_origins,"authorization":authorization_url.as_str(),"token":token_url.as_str(),"jwks":jwks_url.as_str(),"algorithms":algorithms,"scopes":config.scopes,"audiences":config.trusted_audiences,"default_role":config.default_role,"role_claim":config.role_claim,"role_mappings":config.role_mappings});
    let config_hash = browser_sessions::hash(&policy.to_string());
    Ok(Provider {
        config,
        config_hash,
        authorization_url,
        token_url,
        jwks_url,
        redirect_url,
        algorithms,
        keys: Mutex::new(KeyCache {
            keys,
            kids,
            last_refresh: None,
            generation: 0,
        }),
        verification: Arc::new(Semaphore::new(8)),
    })
}
fn trusted_endpoint(value: &str, config: &config::ProviderConfig) -> Result<Url, OidcError> {
    let url = config::parse_url(value, true).map_err(|_| OidcError::trust())?;
    if !config
        .endpoint_origins
        .contains(&url.origin().ascii_serialization())
    {
        return Err(OidcError::trust());
    }
    Ok(url)
}
async fn get_json(http: &reqwest::Client, url: &Url) -> Result<Vec<u8>, OidcError> {
    let request = axum::http::Request::get(url.as_str())
        .header(header::ACCEPT, "application/json")
        .body(Vec::new())
        .map_err(|_| OidcError::trust())?;
    let response = bounded_http(http, request).await?;
    if response.status() != StatusCode::OK {
        return Err(OidcError::trust());
    }
    Ok(response.into_body())
}
struct BoundedHttp(reqwest::Client);
impl<'c> AsyncHttpClient<'c> for BoundedHttp {
    type Error = OidcError;
    type Future = Pin<Box<dyn Future<Output = Result<HttpResponse, OidcError>> + Send + Sync + 'c>>;
    fn call(&'c self, request: HttpRequest) -> Self::Future {
        Box::pin(bounded_http(&self.0, request))
    }
}
async fn bounded_http(
    http: &reqwest::Client,
    request: HttpRequest,
) -> Result<HttpResponse, OidcError> {
    let mut response = http
        .execute(request.try_into().map_err(|_| OidcError::trust())?)
        .await
        .map_err(|_| OidcError::trust())?;
    if response.status().is_redirection()
        || response
            .content_length()
            .is_some_and(|size| size > HTTP_LIMIT as u64)
    {
        return Err(OidcError::trust());
    }
    let mut builder = axum::http::Response::builder().status(response.status());
    for (name, value) in response.headers() {
        builder = builder.header(name, value);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| OidcError::trust())? {
        if bytes.len() + chunk.len() > HTTP_LIMIT {
            return Err(OidcError::trust());
        }
        bytes.extend_from_slice(&chunk);
    }
    builder.body(bytes).map_err(|_| OidcError::trust())
}
async fn fetch_keys(
    http: &reqwest::Client,
    url: &Url,
) -> Result<(CoreJsonWebKeySet, BTreeSet<String>), OidcError> {
    let bytes = get_json(http, url).await?;
    parse_keys(&bytes)
}
fn parse_keys(bytes: &[u8]) -> Result<(CoreJsonWebKeySet, BTreeSet<String>), OidcError> {
    let raw: Value = serde_json::from_slice(bytes).map_err(|_| OidcError::trust())?;
    let keys = raw
        .get("keys")
        .and_then(Value::as_array)
        .ok_or_else(OidcError::trust)?;
    if keys.is_empty() || keys.len() > 64 {
        return Err(OidcError::trust());
    }
    let mut kids = BTreeSet::new();
    for key in keys {
        if ["d", "p", "q", "dp", "dq", "qi", "k"]
            .iter()
            .any(|name| key.get(name).is_some())
        {
            return Err(OidcError::trust());
        }
        if let Some(kid) = key.get("kid") {
            let kid = kid
                .as_str()
                .filter(|kid| bounded(kid, 255))
                .ok_or_else(OidcError::trust)?;
            if !kids.insert(kid.to_string()) {
                return Err(OidcError::trust());
            }
        }
        match key.get("kty").and_then(Value::as_str) {
            Some("RSA") => {
                let modulus = URL_SAFE_NO_PAD
                    .decode(
                        key.get("n")
                            .and_then(Value::as_str)
                            .ok_or_else(OidcError::trust)?,
                    )
                    .map_err(|_| OidcError::trust())?;
                let significant = modulus
                    .iter()
                    .position(|byte| *byte != 0)
                    .map_or(&[][..], |position| &modulus[position..]);
                let bits = significant.first().map_or(0, |first| {
                    significant.len() * 8 - first.leading_zeros() as usize
                });
                if !(2048..=8192).contains(&bits) {
                    return Err(OidcError::trust());
                }
            }
            Some("EC")
                if matches!(
                    key.get("crv").and_then(Value::as_str),
                    Some("P-256" | "P-384")
                ) => {}
            Some("OKP") if key.get("crv").and_then(Value::as_str) == Some("Ed25519") => {}
            _ => return Err(OidcError::trust()),
        }
    }
    let parsed: CoreJsonWebKeySet =
        serde_json::from_slice(bytes).map_err(|_| OidcError::trust())?;
    if parsed.keys().len() != keys.len() {
        return Err(OidcError::trust());
    }
    Ok((parsed, kids))
}
fn aad(provider: &Provider, state_hash: &str, browser_hash: &str) -> Vec<u8> {
    format!(
        "costtorch-oidc-v1:{}:{}:{state_hash}:{browser_hash}",
        provider.config.id, provider.config_hash
    )
    .into_bytes()
}
fn numeric_date(time: DateTime<Utc>) -> BigDecimal {
    BigDecimal::from(time.timestamp()) + BigDecimal::new(time.timestamp_subsec_nanos().into(), 9)
}

fn bounded(value: &str, maximum: usize) -> bool {
    !value.is_empty() && value.len() <= maximum && !value.chars().any(char::is_control)
}
fn mapped_role(config: &config::ProviderConfig, claims: &Value) -> Result<Role, ApiError> {
    let Some(name) = &config.role_claim else {
        return Ok(config.default_role);
    };
    let Some(values) = claims.get(name) else {
        return Ok(config.default_role);
    };
    let values = match values {
        Value::String(value) if bounded(value, 256) => vec![value.as_str()],
        Value::Array(values) if values.len() <= 256 => values
            .iter()
            .map(|value| {
                value
                    .as_str()
                    .filter(|value| bounded(value, 256))
                    .ok_or_else(failed_login)
            })
            .collect::<Result<Vec<_>, _>>()?,
        _ => return Err(failed_login()),
    };
    Ok(values
        .into_iter()
        .filter_map(|value| config.role_mappings.get(value))
        .copied()
        .max_by_key(|role| role.rank())
        .unwrap_or(config.default_role))
}
fn tracker_error() -> OidcError {
    OidcError {
        message: "COSTTORCH_OIDC_TRACKER_KEY must contain exactly 64 hexadecimal characters",
        source: None,
    }
}
fn parse_key(value: &str) -> Result<[u8; 32], OidcError> {
    crate::auth_primitives::decode_hex_32(value).ok_or_else(tracker_error)
}
fn failed_login() -> ApiError {
    ApiError::Forbidden(
        "OIDC login could not be verified. Start a new sign-in from CostTorch.".into(),
    )
}
async fn db_deadline<T>(work: impl Future<Output = Result<T, ApiError>>) -> Result<T, ApiError> {
    tokio::time::timeout(Duration::from_secs(3), work)
        .await
        .map_err(|_| ApiError::QueryTimeout("OIDC database work exceeded its deadline".into()))?
}

#[derive(Deserialize)]
pub(crate) struct Callback {
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    iss: Option<String>,
}
fn enabled(state: &AppState) -> Result<&Oidc, ApiError> {
    state
        .oidc
        .as_deref()
        .ok_or_else(|| ApiError::NotFound("OIDC is not configured".into()))
}
pub(crate) async fn login(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    enabled(&state)?.start(&state.pool, &id).await
}
pub(crate) async fn callback(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(callback): Query<Callback>,
) -> Result<Response, ApiError> {
    enabled(&state)?
        .complete(&state.pool, &id, &headers, callback, state.scim.as_deref())
        .await
}

#[cfg(test)]
mod tests;
