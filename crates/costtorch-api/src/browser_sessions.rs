//! Shared browser credentials for OIDC and SAML; no provider tokens are retained.
use crate::{
    AppState,
    error::{ApiError, ApiResponse},
    identities::{Actor, IdentityProtocol, SsoIdentity},
};
use axum::{
    Json,
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Redirect, Response},
};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::{sync::Arc, time::Duration};
use subtle::ConstantTimeEq;

const COOKIE_NAMES: [&str; 6] = [
    "__Host-costtorch_session",
    "costtorch_session",
    "__Host-costtorch_saml",
    "costtorch_saml",
    "__Host-costtorch_oidc",
    "costtorch_oidc",
];

/// Route browser sign-in results to the UI without forwarding callback data.
pub async fn finish_login_navigation(request: Request, next: Next) -> Response {
    let accepts_html = request
        .headers()
        .get_all(header::ACCEPT)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .any(|media_type| media_type.trim().eq_ignore_ascii_case("text/html"));
    let mut response = next.run(request).await;
    if accepts_html {
        if response.status().is_client_error() || response.status().is_server_error() {
            return Redirect::to("/explore#sso-failed").into_response();
        }
        if response.status() == StatusCode::SEE_OTHER
            && response.headers().get(header::LOCATION)
                == Some(&HeaderValue::from_static("/explore"))
        {
            let _ = response.headers_mut().insert(
                header::LOCATION,
                HeaderValue::from_static("/explore#sso-complete"),
            );
        }
    }
    response
}

pub fn random_token() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}
pub fn hash(value: &str) -> String {
    hex::encode(Sha256::digest(value.as_bytes()))
}
pub fn is_token(token: &str) -> bool {
    token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit())
}
pub fn csrf_for_token(token: &str) -> String {
    hash(&format!("costtorch-session-csrf:{token}"))
}
pub const fn session_name(secure: bool) -> &'static str {
    if secure {
        "__Host-costtorch_session"
    } else {
        "costtorch_session"
    }
}
pub const fn pending_name(secure: bool, protocol: IdentityProtocol) -> &'static str {
    match (secure, protocol) {
        (true, IdentityProtocol::Oidc) => "__Host-costtorch_oidc",
        (false, IdentityProtocol::Oidc) => "costtorch_oidc",
        (true, IdentityProtocol::Saml) => "__Host-costtorch_saml",
        (false, IdentityProtocol::Saml) => "costtorch_saml",
    }
}
pub fn cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    let mut found = None;
    for value in headers.get_all(header::COOKIE) {
        for part in value.to_str().ok()?.split(';') {
            if let Some((key, value)) = part.trim().split_once('=')
                && key == name
            {
                if found.is_some() || !is_token(value) {
                    return None;
                }
                found = Some(value.to_string());
            }
        }
    }
    found
}
fn cookie_header(
    secure: bool,
    name: &str,
    token: &str,
    seconds: u64,
    same_site: &str,
) -> Result<HeaderValue, ApiError> {
    HeaderValue::from_str(&format!(
        "{name}={token}; Path=/; HttpOnly; SameSite={same_site}; Max-Age={seconds}{}",
        if secure { "; Secure" } else { "" }
    ))
    .map_err(|_| ApiError::InternalServerError("Cannot set session cookie".into()))
}
pub fn session_cookie(secure: bool, token: &str, seconds: u64) -> Result<HeaderValue, ApiError> {
    cookie_header(secure, session_name(secure), token, seconds, "Lax")
}
pub fn pending_cookie(
    secure: bool,
    protocol: IdentityProtocol,
    token: &str,
    seconds: u64,
) -> Result<HeaderValue, ApiError> {
    let same_site = if secure && protocol == IdentityProtocol::Saml {
        "None"
    } else {
        "Lax"
    };
    cookie_header(
        secure,
        pending_name(secure, protocol),
        token,
        seconds,
        same_site,
    )
}

/// Rotate the previous session in the same transaction as the new one.
pub async fn remove_previous_session(
    tx: &mut sqlx::PgTransaction<'_>,
    headers: &HeaderMap,
    secure: bool,
) -> Result<(), ApiError> {
    if let Some(old) = cookie(headers, session_name(secure)) {
        let _ = sqlx::query("DELETE FROM sso_sessions WHERE token_hash=$1")
            .bind(hash(&old))
            .execute(&mut **tx)
            .await?;
    }
    Ok(())
}

/// Issue the new session cookie and expire only this protocol's pending login.
pub fn login_response(
    secure: bool,
    protocol: IdentityProtocol,
    token: &str,
    seconds: u64,
) -> Result<Response, ApiError> {
    let mut response = Redirect::to("/explore").into_response();
    let headers = response.headers_mut();
    let _ = headers.append(header::SET_COOKIE, session_cookie(secure, token, seconds)?);
    let _ = headers.append(header::SET_COOKIE, pending_cookie(secure, protocol, "", 0)?);
    Ok(response)
}

fn has_named_cookie(headers: &HeaderMap, name: &str) -> bool {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .any(|part| {
            part.trim()
                .split_once('=')
                .is_some_and(|(key, _)| key == name)
        })
}
pub fn origin(state: &AppState) -> Option<&str> {
    state
        .oidc
        .as_ref()
        .map(|oidc| oidc.origin())
        .or_else(|| state.sso.as_ref().map(|saml| saml.origin()))
}
fn secure(state: &AppState) -> Option<bool> {
    state
        .oidc
        .as_ref()
        .map(|oidc| oidc.secure())
        .or_else(|| state.sso.as_ref().map(|saml| saml.secure()))
}
pub fn has_cookie(state: &AppState, headers: &HeaderMap) -> bool {
    secure(state).is_some_and(|secure| has_named_cookie(headers, session_name(secure)))
}
pub fn csrf_token(state: &AppState, headers: &HeaderMap) -> Option<String> {
    if headers.contains_key(header::AUTHORIZATION) {
        return None;
    }
    cookie(headers, session_name(secure(state)?)).map(|token| csrf_for_token(&token))
}
pub fn check_csrf(state: &AppState, headers: &HeaderMap) -> bool {
    let Some(origin) = origin(state) else {
        return false;
    };
    let Some(token) = secure(state).and_then(|secure| cookie(headers, session_name(secure))) else {
        return false;
    };
    valid_csrf(headers, &token, origin)
}
pub fn valid_csrf(headers: &HeaderMap, token: &str, origin: &str) -> bool {
    let expected = csrf_for_token(token);
    headers.get_all(header::ORIGIN).iter().count() == 1
        && headers
            .get(header::ORIGIN)
            .and_then(|value| value.to_str().ok())
            == Some(origin)
        && headers.get_all("x-costtorch-csrf").iter().count() == 1
        && headers
            .get("x-costtorch-csrf")
            .is_some_and(|value| bool::from(value.as_bytes().ct_eq(expected.as_bytes())))
}

pub async fn permits_actor(
    pool: &PgPool,
    scim: Option<&crate::scim::Scim>,
    id: i64,
) -> Result<bool, ApiError> {
    if let Some(scim) = scim {
        return scim.authorize_actor(pool, id).await;
    }
    Ok(!crate::scim::Scim::actor_requires_provisioning(pool, id).await?)
}

#[derive(sqlx::FromRow)]
struct SessionRow {
    actor_id: i64,
    name: String,
    role: String,
    protocol: String,
    provider_id: String,
    config_hash: String,
    identity_id: Option<i64>,
    issuer: Option<String>,
    subject: Option<String>,
}
pub async fn authenticate(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<Option<Actor>, ApiError> {
    if !matches!(
        state.access_policy,
        crate::security::AccessPolicy::Private(_) | crate::security::AccessPolicy::PublicRead(_)
    ) {
        return Ok(None);
    }
    let Some(token) = secure(state).and_then(|secure| cookie(headers, session_name(secure))) else {
        return Ok(None);
    };
    let _permit = state
        .session_admission
        .clone()
        .try_acquire_owned()
        .map_err(|_| {
            ApiError::Conflict("Session verification capacity is busy; retry later".into())
        })?;
    let work = async {
        let row: Option<SessionRow> = sqlx::query_as("SELECT a.id AS actor_id,a.name,a.role,s.protocol,s.provider_id,s.config_hash,s.identity_id,i.issuer,i.subject FROM sso_sessions s JOIN platform_actors a ON a.id=s.actor_id LEFT JOIN sso_identities i ON i.id=s.identity_id AND i.actor_id=a.id AND i.provider_id=s.provider_id AND i.protocol=s.protocol WHERE s.token_hash=$1 AND s.expires_at>now() AND a.revoked_at IS NULL")
            .bind(hash(&token)).fetch_optional(&state.pool).await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let (protocol, current_issuer) = match row.protocol.as_str() {
            "oidc" => match &state.oidc {
                Some(oidc) if oidc.accepts_session(&row.provider_id, &row.config_hash) => {
                    (IdentityProtocol::Oidc, oidc.issuer(&row.provider_id))
                }
                _ => return Ok(None),
            },
            "saml" => match &state.sso {
                Some(saml) if saml.accepts_session(&row.provider_id, &row.config_hash) => {
                    (IdentityProtocol::Saml, saml.issuer(&row.provider_id))
                }
                _ => return Ok(None),
            },
            _ => return Ok(None),
        };
        let Some(current_issuer) = current_issuer else {
            return Ok(None);
        };
        let identity = match (row.identity_id, row.issuer, row.subject) {
            (Some(_), Some(issuer), Some(subject)) if issuer == current_issuer => Some((issuer, subject)),
            (None, _, _) => sqlx::query_as("SELECT issuer,subject FROM sso_identities WHERE actor_id=$1 AND provider_id=$2 AND protocol=$3 AND issuer=$4")
                .bind(row.actor_id).bind(&row.provider_id).bind(protocol.as_str()).bind(current_issuer).fetch_optional(&state.pool).await?,
            _ => None,
        };
        let Some((issuer, subject)) = identity else {
            return Ok(None);
        };
        let actor = crate::identities::actor_from_row(row.actor_id, &row.name, &row.role)?;
        let identity = SsoIdentity {
            protocol,
            provider_id: row.provider_id,
            issuer,
            subject,
            role: actor.role,
            name: None,
        };
        let permitted = match &state.scim {
            Some(scim) => {
                scim.authorize_identity(&state.pool, row.actor_id, &identity)
                    .await?
            }
            None => permits_actor(&state.pool, None, row.actor_id).await?,
        };
        Ok::<_, ApiError>(permitted.then_some(actor))
    };
    tokio::time::timeout(Duration::from_secs(3), work)
        .await
        .map_err(|_| ApiError::QueryTimeout("Session verification exceeded its deadline".into()))?
}

pub async fn logout_session(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let Some(origin) = origin(&state) else {
        return logout_disabled(&state, &headers).await;
    };
    if headers.get_all(header::ORIGIN).iter().count() != 1
        || headers
            .get(header::ORIGIN)
            .and_then(|value| value.to_str().ok())
            != Some(origin)
    {
        return Err(ApiError::Forbidden(
            "Session origin verification failed".into(),
        ));
    }
    let work = async {
        // Logout authenticates the cookie even when an unrelated bearer is also supplied.
        if has_cookie(&state, &headers)
            && authenticate(&state, &headers).await?.is_some()
            && !check_csrf(&state, &headers)
        {
            return Err(ApiError::Forbidden(
                "Session CSRF verification failed".into(),
            ));
        }
        if let Some(token) =
            secure(&state).and_then(|secure| cookie(&headers, session_name(secure)))
        {
            let _ = sqlx::query("DELETE FROM sso_sessions WHERE token_hash=$1")
                .bind(hash(&token))
                .execute(&state.pool)
                .await?;
        }
        let mut response =
            Json(ApiResponse::success(serde_json::json!({"signed_out":true}))).into_response();
        expire_known_cookies(&mut response);
        Ok(response)
    };
    tokio::time::timeout(Duration::from_secs(10), work)
        .await
        .map_err(|_| ApiError::QueryTimeout("Session logout exceeded its deadline".into()))?
}

async fn logout_disabled(state: &AppState, headers: &HeaderMap) -> Result<Response, ApiError> {
    if !headers.contains_key(header::ORIGIN)
        && !COOKIE_NAMES
            .iter()
            .any(|name| has_named_cookie(headers, name))
    {
        return Ok(
            Json(ApiResponse::success(serde_json::json!({"signed_out":true}))).into_response(),
        );
    }
    // Without configured SSO, the browser's Host and Origin still establish same-origin logout.
    if !matches_request_origin(headers) {
        return Err(ApiError::Forbidden(
            "Session origin verification failed".into(),
        ));
    }
    let tokens: Vec<_> = COOKIE_NAMES[..2]
        .iter()
        .filter_map(|name| cookie(headers, name))
        .map(|token| hash(&token))
        .collect();
    if !tokens.is_empty() {
        let _permit = state
            .write_admission
            .clone()
            .try_acquire_owned()
            .map_err(|_| {
                ApiError::Conflict("Session logout capacity is busy; retry later".into())
            })?;
        let revoke = async {
            let exists: bool = sqlx::query_scalar("SELECT to_regclass('sso_sessions') IS NOT NULL")
                .fetch_one(&state.pool)
                .await?;
            if exists {
                let _ = sqlx::query("DELETE FROM sso_sessions WHERE token_hash=ANY($1)")
                    .bind(&tokens)
                    .execute(&state.pool)
                    .await?;
            }
            Ok::<_, ApiError>(())
        };
        tokio::time::timeout(Duration::from_secs(3), revoke)
            .await
            .map_err(|_| ApiError::QueryTimeout("Session logout exceeded its deadline".into()))??;
    }
    let mut response =
        Json(ApiResponse::success(serde_json::json!({"signed_out":true}))).into_response();
    expire_known_cookies(&mut response);
    Ok(response)
}

/// Forget abandoned browser credentials when SSO configuration has been removed.
pub fn clear_disabled_cookies(headers: &HeaderMap, response: &mut Response) {
    if COOKIE_NAMES
        .iter()
        .any(|name| has_named_cookie(headers, name))
    {
        expire_known_cookies(response);
    }
}

pub fn expire_known_cookies(response: &mut Response) {
    for value in [
        "__Host-costtorch_session=; Path=/; HttpOnly; Secure; SameSite=Lax; Max-Age=0",
        "costtorch_session=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0",
        "__Host-costtorch_saml=; Path=/; HttpOnly; Secure; SameSite=None; Max-Age=0",
        "costtorch_saml=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0",
        "__Host-costtorch_oidc=; Path=/; HttpOnly; Secure; SameSite=Lax; Max-Age=0",
        "costtorch_oidc=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0",
    ] {
        let _ = response
            .headers_mut()
            .append(header::SET_COOKIE, HeaderValue::from_static(value));
    }
}

fn matches_request_origin(headers: &HeaderMap) -> bool {
    if headers.get_all(header::ORIGIN).iter().count() != 1
        || headers.get_all(header::HOST).iter().count() != 1
    {
        return false;
    }
    let Some(origin) = headers
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok())
    else {
        return false;
    };
    let Some(url) = crate::auth_primitives::parse_trusted_url(
        origin,
        crate::auth_primitives::UrlPolicy::Origin,
    ) else {
        return false;
    };
    if url.origin().ascii_serialization() != origin {
        return false;
    }
    let Some(host) = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
    else {
        return false;
    };
    url::Url::parse(&format!("{}://{host}", url.scheme())).is_ok_and(|request| {
        request.origin() == url.origin()
            && request.username().is_empty()
            && request.password().is_none()
            && request.path() == "/"
            && request.query().is_none()
            && request.fragment().is_none()
    })
}

/// Bound public login separately from API admission. Blocking SAML verification
/// retains its own permit inside the blocking task even if this deadline expires.
pub async fn admit_login(
    State((state, protocol)): State<(Arc<AppState>, IdentityProtocol)>,
    request: Request,
    next: Next,
) -> Response {
    use crate::security::AccessPolicy;
    let (admission, seconds) = match protocol {
        IdentityProtocol::Saml => (state.sso.as_ref().map(|s| &s.admission), 10),
        IdentityProtocol::Oidc => (state.oidc.as_ref().map(|s| &s.admission), 15),
    };
    let Some(admission) = admission else {
        return next.run(request).await;
    };
    if matches!(
        state.access_policy,
        AccessPolicy::Demo | AccessPolicy::TrustedEmbedding
    ) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Ok(_permit) = admission.clone().try_acquire_owned() else {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    };
    tokio::time::timeout(Duration::from_secs(seconds), next.run(request))
        .await
        .unwrap_or_else(|_| StatusCode::GATEWAY_TIMEOUT.into_response())
}

pub async fn admit_logout(
    State(state): State<Arc<AppState>>,
    request: Request,
    next: Next,
) -> Response {
    let Ok(_permit) = state.logout_admission.clone().try_acquire_owned() else {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    };
    tokio::time::timeout(Duration::from_secs(10), next.run(request))
        .await
        .unwrap_or_else(|_| StatusCode::GATEWAY_TIMEOUT.into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_hash_preserves_the_persisted_hex_format() {
        assert_eq!(
            hash("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        );
    }
    #[test]
    fn pending_protocols_preserve_correct_cross_site_cookie_profiles() {
        let token = random_token();
        let oidc = pending_cookie(true, IdentityProtocol::Oidc, &token, 300).unwrap();
        assert!(oidc.to_str().unwrap().starts_with("__Host-costtorch_oidc="));
        assert!(oidc.to_str().unwrap().contains("SameSite=Lax"));
        let saml = pending_cookie(true, IdentityProtocol::Saml, &token, 300).unwrap();
        assert!(saml.to_str().unwrap().contains("SameSite=None"));
        for value in [oidc, saml, session_cookie(true, &token, 3600).unwrap()] {
            assert!(value.to_str().unwrap().contains("HttpOnly"));
            assert!(value.to_str().unwrap().contains("; Secure"));
            assert!(!value.to_str().unwrap().contains("Domain="));
        }
    }
    #[test]
    fn shared_cookie_parser_never_accepts_duplicate_or_malformed_credentials() {
        let token = random_token();
        let mut headers = HeaderMap::new();
        let _ = headers.insert(
            header::COOKIE,
            HeaderValue::from_str(&format!("costtorch_session={token}")).unwrap(),
        );
        assert_eq!(cookie(&headers, "costtorch_session"), Some(token.clone()));
        let _ = headers.append(
            header::COOKIE,
            HeaderValue::from_str(&format!("costtorch_session={token}")).unwrap(),
        );
        assert_eq!(cookie(&headers, "costtorch_session"), None);
        let _ = headers.insert(
            header::COOKIE,
            HeaderValue::from_static("costtorch_session=short"),
        );
        assert_eq!(cookie(&headers, "costtorch_session"), None);
    }

    #[test]
    fn matches_request_origin_accepts_same_origin_and_rejects_mismatches() {
        let mut headers = HeaderMap::new();
        let _ = headers.insert(
            header::ORIGIN,
            HeaderValue::from_static("https://costtorch.example"),
        );
        let _ = headers.insert(header::HOST, HeaderValue::from_static("costtorch.example"));
        assert!(matches_request_origin(&headers));

        let _ = headers.insert(
            header::ORIGIN,
            HeaderValue::from_static("http://127.0.0.1:8080"),
        );
        let _ = headers.insert(header::HOST, HeaderValue::from_static("127.0.0.1:8080"));
        assert!(matches_request_origin(&headers));

        // Reject normalized loopback alias and cross-origin mismatches.
        let _ = headers.insert(
            header::ORIGIN,
            HeaderValue::from_static("http://127.1:8080"),
        );
        let _ = headers.insert(header::HOST, HeaderValue::from_static("127.1:8080"));
        assert!(!matches_request_origin(&headers));

        let _ = headers.insert(
            header::ORIGIN,
            HeaderValue::from_static("https://evil.example"),
        );
        let _ = headers.insert(header::HOST, HeaderValue::from_static("costtorch.example"));
        assert!(!matches_request_origin(&headers));
    }

    #[test]
    fn clear_disabled_cookies_expires_only_when_known_cookie_is_present() {
        let mut empty_response = StatusCode::OK.into_response();
        clear_disabled_cookies(&HeaderMap::new(), &mut empty_response);
        assert_eq!(
            empty_response
                .headers()
                .get_all(header::SET_COOKIE)
                .iter()
                .count(),
            0
        );

        let mut headers = HeaderMap::new();
        let _ = headers.insert(
            header::COOKIE,
            HeaderValue::from_static("costtorch_oidc=abandoned"),
        );
        let mut response = StatusCode::OK.into_response();
        clear_disabled_cookies(&headers, &mut response);
        assert_eq!(
            response
                .headers()
                .get_all(header::SET_COOKIE)
                .iter()
                .count(),
            COOKIE_NAMES.len()
        );
    }
}
