//! Fail-closed access control for one organization per database.
use crate::{AppState, error::ApiResponse};
use axum::{
    Extension, Json,
    extract::{Request, State},
    http::{HeaderMap, Method, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use subtle::ConstantTimeEq;

/// Organization-level permissions; readers cannot mutate or download original inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// Read normalized analytics and evidence.
    Reader,
    /// Manage definitions, owned sources, telemetry, and original evidence.
    Writer,
    /// Author and validate organization proposals.
    Editor,
    /// Publish validated proposals without administering inputs or identities.
    Publisher,
    /// Manage identities, ingestion and publication.
    Administrator,
}

impl Role {
    pub(crate) const fn enterprise_name(self) -> &'static str {
        match self {
            Self::Reader => "reader",
            Self::Editor => "editor",
            Self::Publisher => "publisher",
            Self::Administrator | Self::Writer => "administrator",
        }
    }

    pub(crate) const fn can_administer(self) -> bool {
        matches!(self, Self::Writer | Self::Administrator)
    }

    pub(crate) const fn can_publish(self) -> bool {
        self.can_administer() || matches!(self, Self::Publisher)
    }

    pub(crate) const fn can_edit(self) -> bool {
        self.can_publish() || matches!(self, Self::Editor)
    }

    /// Privilege rank used when selecting the highest mapped enterprise identity role.
    pub(crate) const fn rank(self) -> u8 {
        match self {
            Self::Reader => 0,
            Self::Editor => 1,
            Self::Publisher => 2,
            Self::Administrator | Self::Writer => 3,
        }
    }
}

/// Private access configuration. Secret values and digests are never formatted.
#[derive(Clone)]
pub struct PrivateAccess {
    reader: [u8; 32],
    writer: [u8; 32],
    writer_sources: Option<Vec<String>>,
}
impl std::fmt::Debug for PrivateAccess {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("PrivateAccess([redacted])")
    }
}

/// Deployment access mode; the default is a public read-only demo.
#[derive(Debug, Clone, Default)]
pub enum AccessPolicy {
    /// Public demo: read operations only, never original input downloads.
    #[default]
    Demo,
    /// Bearer credentials with distinct organization reader/writer roles.
    Private(PrivateAccess),
    /// Anonymous normalized analytics with authenticated collaboration and publication.
    PublicRead(PrivateAccess),
    /// Explicitly trusted in-process embedding/testing, never selectable by environment.
    TrustedEmbedding,
}

/// Safe configuration failures that never include credential values.
#[derive(Debug, thiserror::Error)]
pub enum SecurityConfigError {
    /// Operator storage connection profiles are invalid or unavailable.
    #[error("invalid ingestion connection profiles")]
    IngestionConnections(#[source] costtorch_ingest::connectors::ConnectorError),
    /// SSO is available only in explicitly authenticated deployment modes.
    #[error("Enterprise identity requires private or public_read access mode")]
    SsoMode,
    /// Provider trust or session configuration is invalid.
    #[error("cannot configure SAML SSO")]
    Sso(#[source] crate::sso::SsoConfigError),
    /// `OpenID Connect` discovery or client configuration is invalid.
    #[error("cannot configure OIDC login")]
    Oidc(#[source] crate::oidc::OidcError),
    /// Provisioning authority configuration is invalid.
    #[error("cannot configure SCIM provisioning")]
    Scim(#[source] crate::scim::ConfigError),
    /// Durable provisioning policy could not be reconciled.
    #[error("cannot reconcile SCIM provisioning")]
    ScimStorage(#[source] crate::error::ApiError),
    /// Identity providers must share one origin and have distinct credentials/scopes.
    #[error(
        "identity configuration has conflicting origins, provider IDs, credentials or issuer bindings"
    )]
    IdentityScope,
    /// Deployment modes must be explicit and recognized.
    #[error("COSTTORCH_ACCESS_MODE must be demo, public_read or private")]
    Mode,
    /// Private deployments require independently generated long reader/writer keys.
    #[error(
        "private mode requires distinct COSTTORCH_READER_KEY and COSTTORCH_WRITER_KEY of 32–512 bytes"
    )]
    Keys,
    /// A source restriction is empty or too large.
    #[error(
        "COSTTORCH_WRITER_SOURCES must contain 1–64 nonempty source namespaces of at most 128 bytes"
    )]
    Sources,
    /// Origins must be concrete HTTP(S) origins without credentials or paths.
    #[error("COSTTORCH_CORS_ORIGINS must contain concrete HTTP(S) origins, never wildcard or null")]
    Origins,
    /// Header construction failed, retaining its safe parser cause.
    #[error("invalid CORS origin header")]
    Header(#[source] header::InvalidHeaderValue),
    /// An integer setting is malformed.
    #[error("invalid numeric server setting")]
    Number(#[source] std::num::ParseIntError),
    /// Server admission/timeout settings exceed supported ranges.
    #[error("query timeout must be 1–120s, assistant timeout 5–300s, and concurrency budgets 1–8")]
    Limits,
    /// Assistant settings are incomplete or use an unsafe URL.
    #[error(
        "assistant configuration requires HTTPS or loopback HTTP COSTTORCH_ASSISTANT_URL, COSTTORCH_ASSISTANT_MODEL, and COSTTORCH_ASSISTANT_KEY"
    )]
    Assistant,
}

impl AccessPolicy {
    pub(crate) fn is_bootstrap_hash(&self, hash: &str) -> bool {
        let (Self::Private(private) | Self::PublicRead(private)) = self else {
            return false;
        };
        let Some(digest) = crate::auth_primitives::decode_hex_32(hash) else {
            return false;
        };
        bool::from(digest.ct_eq(&private.reader)) || bool::from(digest.ct_eq(&private.writer))
    }
    /// Construct private access without retaining the supplied secret strings.
    ///
    /// # Errors
    /// Rejects short/oversized or identical credentials.
    pub fn authenticated(reader: &str, writer: &str) -> Result<Self, SecurityConfigError> {
        if !(32..=512).contains(&reader.len())
            || !(32..=512).contains(&writer.len())
            || reader == writer
        {
            return Err(SecurityConfigError::Keys);
        }
        Ok(Self::Private(PrivateAccess {
            reader: Sha256::digest(reader.as_bytes()).into(),
            writer: Sha256::digest(writer.as_bytes()).into(),
            writer_sources: None,
        }))
    }

    /// Construct public analytics with individually authenticated writers.
    ///
    /// # Errors
    /// Rejects short/oversized or identical bootstrap credentials.
    pub fn public_read(reader: &str, writer: &str) -> Result<Self, SecurityConfigError> {
        let Self::Private(private) = Self::authenticated(reader, writer)? else {
            unreachable!("authenticated constructs private access")
        };
        Ok(Self::PublicRead(private))
    }

    /// Restrict the writer credential to explicitly owned source namespaces.
    ///
    /// # Errors
    /// Rejects empty or oversized scope lists. No restriction means organization ownership.
    pub fn restrict_writer_sources(
        mut self,
        sources: Vec<String>,
    ) -> Result<Self, SecurityConfigError> {
        if sources.is_empty()
            || sources.len() > 64
            || sources
                .iter()
                .any(|source| source.trim().is_empty() || source.len() > 128)
        {
            return Err(SecurityConfigError::Sources);
        }
        if let Self::Private(private) | Self::PublicRead(private) = &mut self {
            private.writer_sources = Some(sources);
        }
        Ok(self)
    }

    /// Verify a bearer credential with constant-time digest comparisons.
    pub fn role(&self, headers: &HeaderMap) -> Option<Role> {
        match self {
            Self::Demo => Some(Role::Reader),
            Self::TrustedEmbedding => Some(Role::Writer),
            Self::PublicRead(_) if !headers.contains_key(header::AUTHORIZATION) => {
                Some(Role::Reader)
            }
            Self::Private(private) | Self::PublicRead(private) => {
                let token = headers
                    .get(header::AUTHORIZATION)?
                    .to_str()
                    .ok()?
                    .strip_prefix("Bearer ")?;
                if token.len() > 512 {
                    return None;
                }
                let digest: [u8; 32] = Sha256::digest(token.as_bytes()).into();
                let reader = bool::from(digest.ct_eq(&private.reader));
                let writer = bool::from(digest.ct_eq(&private.writer));
                if writer {
                    Some(Role::Writer)
                } else if reader {
                    Some(Role::Reader)
                } else {
                    None
                }
            }
        }
    }

    /// Whether a writer owns a given source (role authentication is enforced separately).
    pub fn can_write_source(&self, source: &str) -> bool {
        match self {
            Self::Demo => false,
            Self::TrustedEmbedding => true,
            Self::Private(private) | Self::PublicRead(private) => private
                .writer_sources
                .as_ref()
                .is_none_or(|sources| sources.iter().any(|allowed| allowed == source)),
        }
    }

    /// Stable deployment mode for capability discovery.
    pub const fn mode(&self) -> &'static str {
        match self {
            Self::Demo => "demo",
            Self::Private(_) => "private",
            Self::PublicRead(_) => "public_read",
            Self::TrustedEmbedding => "trusted_embedding",
        }
    }
}

/// Safe client-side feature discovery; does not reveal credentials or source restrictions.
#[expect(
    clippy::struct_excessive_bools,
    reason = "Independent advertised permissions preserve the existing capability wire contract"
)]
#[derive(Debug, Serialize)]
pub struct Capabilities {
    /// Configured browser login providers.
    pub sso_providers: Vec<crate::sso::ProviderInfo>,
    /// Whether this request has an authenticated personal/session identity.
    pub signed_in: bool,
    /// CSRF value bound to the authenticated `HttpOnly` browser session.
    pub csrf_token: Option<String>,
    /// Explicit deployment mode.
    pub mode: String,
    /// Credential role (anonymous in a private deployment without a valid key).
    pub role: Option<Role>,
    /// Whether organization analytics may be read.
    pub can_read: bool,
    /// Whether mutations and original evidence downloads are authorized.
    pub can_write: bool,
    /// Whether managed source setup, polling and sync controls are implemented.
    pub can_manage_ingestion_sources: bool,
    /// Whether proposals can be edited and validated.
    pub can_edit: bool,
    /// Whether validated proposals can be committed.
    pub can_publish: bool,
    /// Stable audit identity when authenticated.
    pub actor: Option<String>,
}

/// Public capability discovery used to disable unsafe demo controls.
pub async fn capabilities(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    actor: Option<Extension<crate::identities::Actor>>,
) -> Response {
    let actor = actor.map(|Extension(actor)| actor);
    capability_response(&state, &headers, actor)
}

fn capability_response(
    state: &AppState,
    headers: &HeaderMap,
    actor: Option<crate::identities::Actor>,
) -> Response {
    let role = actor.as_ref().map(|actor| actor.role);
    let stale_cookie = !headers.contains_key(header::AUTHORIZATION)
        && actor.as_ref().is_none_or(|a| a.id.is_none());
    let mut response = Json(ApiResponse::success(Capabilities {
        sso_providers: state
            .oidc
            .as_ref()
            .map_or_else(Vec::new, |oidc| oidc.provider_info())
            .into_iter()
            .chain(
                state
                    .sso
                    .as_ref()
                    .map_or_else(Vec::new, |saml| saml.provider_info()),
            )
            .collect(),
        signed_in: actor.as_ref().is_some_and(|a| a.id.is_some())
            || (role.is_some() && headers.contains_key(header::AUTHORIZATION)),
        csrf_token: if actor.as_ref().is_some_and(|a| a.id.is_some()) {
            crate::browser_sessions::csrf_token(state, headers)
        } else {
            None
        },
        mode: state.access_policy.mode().to_string(),
        role,
        can_read: role.is_some(),
        can_write: role.is_some_and(Role::can_administer),
        can_manage_ingestion_sources: role.is_some_and(Role::can_administer),
        can_edit: role.is_some_and(Role::can_edit),
        can_publish: role.is_some_and(Role::can_publish),
        actor: actor.map(|a| a.name),
    }))
    .into_response();
    if stale_cookie || (state.sso.is_none() && state.oidc.is_none()) {
        crate::browser_sessions::clear_disabled_cookies(headers, &mut response);
    }
    response
}

fn rejection(status: StatusCode, message: &str) -> Response {
    let mut response = (status, Json(ApiResponse::error(message.to_string()))).into_response();
    if status == StatusCode::UNAUTHORIZED {
        let _ = response.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            axum::http::HeaderValue::from_static("Bearer realm=\"costtorch\""),
        );
    }
    response
}

/// Declarative access, admission, and deadline policy attached to each route group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteAccess {
    /// Public endpoint without database probe admission or actor lookup (`/live`).
    PublicUnbounded,
    /// Public capability discovery endpoint with optional actor lookup (`/capabilities`).
    PublicCapabilities,
    /// Public health/readiness endpoint using the bounded health probe budget.
    PublicProbed,
    /// Authenticated normalized read operation using the read admission budget.
    Read,
    /// Proposal authoring/validation/commit/rollback mutation requiring Editor+ role.
    ProposalWrite,
    /// Built-in assistant endpoint requiring Editor+ role with its own admission and deadline.
    Assistant,
    /// Organization write or original-evidence download requiring Writer or Administrator role.
    Writer,
    /// Legacy direct dimension write route (retired outside trusted embedding).
    RetiredDimensionWrite,
}

fn classify_path(method: &Method, path: &str) -> RouteAccess {
    match path {
        "/live" => return RouteAccess::PublicUnbounded,
        "/capabilities" => return RouteAccess::PublicCapabilities,
        "/health" | "/ready" => return RouteAccess::PublicProbed,
        "/assistant" => return RouteAccess::Assistant,
        _ => {}
    }
    if (method == Method::POST && matches!(path, "/dimensions" | "/dimensions/apply"))
        || (method == Method::DELETE && path.starts_with("/dimensions/"))
    {
        return RouteAccess::RetiredDimensionWrite;
    }
    if path.starts_with("/ingestion/deliveries/")
        && (path.ends_with("/content") || path.ends_with("/rows"))
    {
        return RouteAccess::Writer;
    }
    if method == Method::GET
        || method == Method::HEAD
        || (method == Method::POST
            && matches!(
                path,
                "/query"
                    | "/invoice-details/query"
                    | "/contract-commitments/query"
                    | "/billing-periods/query"
                    | "/dimensions/validate"
                    | "/dimensions/preview"
                    | "/reconciliation/invoice-tie-out"
            ))
    {
        return RouteAccess::Read;
    }
    if path.starts_with("/change-sets")
        || path.starts_with("/validation-runs")
        || path.starts_with("/releases/")
    {
        return RouteAccess::ProposalWrite;
    }
    RouteAccess::Writer
}

/// Authorize a route group with an explicit [`RouteAccess`] policy, admission budget, and deadline.
pub async fn authorize_policy(
    State((state, access)): State<(Arc<AppState>, RouteAccess)>,
    mut request: Request,
    next: Next,
) -> Response {
    let public = matches!(
        access,
        RouteAccess::PublicUnbounded | RouteAccess::PublicCapabilities | RouteAccess::PublicProbed
    );
    let actor = if matches!(
        access,
        RouteAccess::PublicUnbounded | RouteAccess::PublicProbed
    ) {
        None
    } else {
        match crate::identities::authenticate(&state, request.headers()).await {
            Ok(actor) => actor,
            Err(error) => return error.into_response(),
        }
    };
    let role = actor.as_ref().map(|a| a.role);
    if !public
        && !matches!(*request.method(), Method::GET | Method::HEAD)
        && actor.as_ref().is_some_and(|a| a.id.is_some())
        && !request.headers().contains_key(header::AUTHORIZATION)
        && crate::browser_sessions::has_cookie(&state, request.headers())
        && !crate::browser_sessions::check_csrf(&state, request.headers())
    {
        return rejection(StatusCode::FORBIDDEN, "Session CSRF verification failed");
    }
    if !public && role.is_none() {
        return rejection(
            StatusCode::UNAUTHORIZED,
            "A valid bearer credential is required",
        );
    }
    let allowed = match access {
        RouteAccess::PublicUnbounded
        | RouteAccess::PublicCapabilities
        | RouteAccess::PublicProbed
        | RouteAccess::Read => true,
        RouteAccess::ProposalWrite | RouteAccess::Assistant => role.is_some_and(Role::can_edit),
        RouteAccess::Writer | RouteAccess::RetiredDimensionWrite => {
            role.is_some_and(Role::can_administer)
        }
    };
    if !allowed {
        return rejection(
            StatusCode::FORBIDDEN,
            if matches!(state.access_policy, AccessPolicy::Demo) {
                "This public demo is read-only; original input downloads are disabled"
            } else {
                "Writer access is required"
            },
        );
    }
    if access == RouteAccess::RetiredDimensionWrite
        && !matches!(state.access_policy, AccessPolicy::TrustedEmbedding)
    {
        return crate::error::ApiError::Conflict(
            "Direct dimension publication is retired. Create a /change-sets proposal, validate it, then commit with the returned validation_id.".into(),
        )
        .into_response();
    }
    if let Some(actor) = actor {
        let _ = request.extensions_mut().insert(actor);
    }
    let (admission, timeout) = match access {
        RouteAccess::PublicUnbounded | RouteAccess::PublicCapabilities => {
            return next.run(request).await;
        }
        RouteAccess::PublicProbed => (&state.health_admission, state.query_timeout),
        RouteAccess::Read => (&state.read_admission, state.query_timeout),
        RouteAccess::Assistant => (&state.assistant_admission, state.assistant_timeout),
        RouteAccess::ProposalWrite | RouteAccess::Writer | RouteAccess::RetiredDimensionWrite => {
            (&state.write_admission, state.query_timeout)
        }
    };
    let Ok(_permit) = admission.clone().try_acquire_owned() else {
        let status = if public {
            StatusCode::SERVICE_UNAVAILABLE
        } else {
            StatusCode::TOO_MANY_REQUESTS
        };
        let mut response = rejection(status, "Request admission budget is busy; retry later");
        let _ = response.headers_mut().insert(
            header::RETRY_AFTER,
            axum::http::HeaderValue::from_static("1"),
        );
        return response;
    };
    tokio::time::timeout(timeout, next.run(request))
        .await
        .unwrap_or_else(|_| {
            rejection(
                StatusCode::GATEWAY_TIMEOUT,
                "Request exceeded its execution deadline",
            )
        })
}

/// Authorize before extracting bodies, apply bounded admission, and cancel overdue work.
///
/// Prefer attaching [`authorize_policy`] per route group when assembling routers.
pub async fn authorize(
    State(state): State<Arc<AppState>>,
    request: Request,
    next: Next,
) -> Response {
    let path = request
        .uri()
        .path()
        .strip_prefix("/api/v1")
        .unwrap_or_else(|| request.uri().path());
    let access = classify_path(request.method(), path);
    authorize_policy(State((state, access)), request, next).await
}
