//! Public startup and probe regressions for the SAML trust boundary.

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use costtorch_api::{AppState, routes::api_router, security::AccessPolicy, sso::Sso};
use http_body_util::BodyExt as _;
use rsa::{PrivateKey, pkcs1v15::SigningKey, pkcs8::EncodePublicKey as _};
use saml::X509Certificate;
use serde_json::{Value, json};
use sha2::Sha256;
use sqlx::postgres::PgPoolOptions;
use std::{
    path::PathBuf,
    str::FromStr as _,
    sync::{Arc, OnceLock},
    time::{Duration, SystemTime},
};
use tempfile::TempDir;
use tower::ServiceExt as _;
use x509_cert::{
    builder::{Builder as _, CertificateBuilder, profile::cabf::Root},
    der::Encode as _,
    name::Name,
    serial_number::SerialNumber,
    spki::SubjectPublicKeyInfoOwned,
    time::{Time, Validity},
};

const MD_NS: &str = "urn:oasis:names:tc:SAML:2.0:metadata";
const READER_KEY: &str = "saml-test-reader-key-000000000000000000000000000000";
const WRITER_KEY: &str = "saml-test-writer-key-111111111111111111111111111111";

fn private_key() -> &'static PrivateKey {
    static PRIVATE_KEY: OnceLock<PrivateKey> = OnceLock::new();
    PRIVATE_KEY.get_or_init(|| PrivateKey::new(&mut rand::rngs::SysRng, 2048).unwrap())
}

fn certificate(validity: Validity) -> X509Certificate {
    let private = private_key();
    let public = private.to_public_key().to_public_key_der().unwrap();
    let signer = SigningKey::<Sha256>::new(private.clone());
    let certificate = CertificateBuilder::new(
        Root::new(
            false,
            Name::from_str("CN=CostTorch disposable configuration test,O=CostTorch,C=US").unwrap(),
        )
        .unwrap(),
        SerialNumber::from(1_u32),
        validity,
        SubjectPublicKeyInfoOwned::try_from(public.as_bytes()).unwrap(),
    )
    .unwrap()
    .build::<_, rsa::pkcs1v15::Signature>(&signer)
    .unwrap();
    X509Certificate::from_der(&certificate.to_der().unwrap()).unwrap()
}

fn valid_certificate() -> &'static X509Certificate {
    static CERTIFICATE: OnceLock<X509Certificate> = OnceLock::new();
    CERTIFICATE.get_or_init(|| certificate(Validity::from_now(Duration::from_hours(24)).unwrap()))
}

fn metadata(cert: &X509Certificate) -> String {
    format!(
        concat!(
            "<md:EntityDescriptor xmlns:md=\"{}\" entityID=\"https://idp.example.test/metadata\">",
            "<md:IDPSSODescriptor protocolSupportEnumeration=\"urn:oasis:names:tc:SAML:2.0:protocol\" WantAuthnRequestsSigned=\"false\">",
            "<md:KeyDescriptor use=\"signing\"><ds:KeyInfo xmlns:ds=\"http://www.w3.org/2000/09/xmldsig#\">",
            "<ds:X509Data><ds:X509Certificate>{}</ds:X509Certificate></ds:X509Data></ds:KeyInfo></md:KeyDescriptor>",
            "<md:NameIDFormat>urn:oasis:names:tc:SAML:2.0:nameid-format:persistent</md:NameIDFormat>",
            "<md:SingleSignOnService Binding=\"urn:oasis:names:tc:SAML:2.0:bindings:HTTP-Redirect\" Location=\"https://idp.example.test/sso\"/>",
            "</md:IDPSSODescriptor></md:EntityDescriptor>"
        ),
        MD_NS,
        cert.to_base64_x509(),
    )
}

fn fixture(xml: &str) -> (TempDir, PathBuf) {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(directory.path().join("idp.xml"), xml).unwrap();
    let path = directory.path().join("saml.json");
    std::fs::write(
        &path,
        serde_json::to_vec(&json!({
            "public_url": "https://costtorch.example.test",
            "providers": [
                {"id": "authentik", "label": "Company Authentik", "metadata_path": "idp.xml"},
                {"id": "okta", "label": "Company Okta", "metadata_path": "idp.xml"}
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    (directory, path)
}

fn assert_startup_rejected(xml: &str) {
    let (_directory, path) = fixture(xml);
    assert!(Sso::load(path, [7; 32]).is_err());
}

#[test]
fn same_provider_independent_trust_config_supports_authentik_and_okta() {
    let (_directory, path) = fixture(&metadata(valid_certificate()));
    let sso = Sso::load(path, [7; 32]).unwrap();
    let providers = sso.provider_info();
    assert_eq!(providers.len(), 2);
    assert_eq!(providers[0].id, "authentik");
    assert_eq!(providers[1].id, "okta");
    assert_eq!(providers[0].label, "Company Authentik");
    assert_eq!(providers[1].label, "Company Okta");
    assert_eq!(providers[0].login_url, "/api/v1/auth/saml/authentik/login");
    assert_eq!(providers[1].login_url, "/api/v1/auth/saml/okta/login");
}

#[test]
fn startup_enforces_the_earliest_entity_or_role_metadata_expiry() {
    let xml = metadata(valid_certificate());
    let expired_root = xml
        .replace(
            "entityID=\"https://idp.example.test/metadata\"",
            "entityID=\"https://idp.example.test/metadata\" validUntil=\"2020-01-01T00:00:00Z\"",
        )
        .replace(
            "WantAuthnRequestsSigned=\"false\"",
            "WantAuthnRequestsSigned=\"false\" validUntil=\"2099-01-01T00:00:00Z\"",
        );
    assert_startup_rejected(&expired_root);
    let expired_role = xml
        .replace(
            "entityID=\"https://idp.example.test/metadata\"",
            "entityID=\"https://idp.example.test/metadata\" validUntil=\"2099-01-01T00:00:00Z\"",
        )
        .replace(
            "WantAuthnRequestsSigned=\"false\"",
            "WantAuthnRequestsSigned=\"false\" validUntil=\"2020-01-01T00:00:00Z\"",
        );
    assert_startup_rejected(&expired_role);
}

#[test]
fn startup_rejects_aggregate_metadata_instead_of_choosing_a_peer() {
    let xml = format!(
        "<md:EntitiesDescriptor xmlns:md=\"{MD_NS}\" validUntil=\"2020-01-01T00:00:00Z\">{}</md:EntitiesDescriptor>",
        metadata(valid_certificate()),
    );
    assert_startup_rejected(&xml);
}

#[test]
fn startup_rejects_metadata_without_a_pinned_signing_key() {
    let xml = metadata(valid_certificate());
    let start = xml.find("<md:KeyDescriptor").unwrap();
    let end = xml.find("</md:KeyDescriptor>").unwrap() + "</md:KeyDescriptor>".len();
    assert_startup_rejected(&format!("{}{}", &xml[..start], &xml[end..]));
    assert_startup_rejected(&xml.replace("use=\"signing\"", "use=\"encryption\""));
}

#[test]
fn startup_rejects_peers_requiring_unsupported_signed_requests() {
    assert_startup_rejected(&metadata(valid_certificate()).replace(
        "WantAuthnRequestsSigned=\"false\"",
        "WantAuthnRequestsSigned=\"true\"",
    ));
}

#[test]
fn startup_rejects_insecure_or_credentialed_redirect_endpoints() {
    for endpoint in [
        "http://idp.example.test/sso",
        "http://localhost:9000/sso",
        "https://alice:secret@idp.example.test/sso",
        "https://idp.example.test/sso#fragment",
    ] {
        assert_startup_rejected(
            &metadata(valid_certificate()).replace("https://idp.example.test/sso", endpoint),
        );
    }
    assert_startup_rejected(&metadata(valid_certificate()).replace(
        "urn:oasis:names:tc:SAML:2.0:bindings:HTTP-Redirect",
        "urn:oasis:names:tc:SAML:2.0:bindings:HTTP-POST",
    ));
}

#[test]
fn pinned_certificate_times_do_not_override_accepted_metadata_trust() {
    // OASIS Metadata Interoperability Profile section 2.6 treats the pinned
    // certificate as a public-key wrapper. Certificate validity dates do not
    // supersede accepted metadata validity:
    // https://docs.oasis-open.org/security/saml/Post2.0/sstc-metadata-iop-os.html
    let now = SystemTime::now();
    for (not_before, not_after) in [
        (
            now - Duration::from_hours(24),
            now - Duration::from_hours(1),
        ),
        (
            now + Duration::from_hours(1),
            now + Duration::from_hours(24),
        ),
    ] {
        let cert = certificate(Validity::new(
            Time::try_from(not_before).unwrap(),
            Time::try_from(not_after).unwrap(),
        ));
        let (_directory, path) = fixture(&metadata(&cert));
        assert!(Sso::load(path, [7; 32]).is_ok());
    }
}

async fn logout(
    app: &axum::Router,
    origin: Option<&str>,
    host_cookie: Option<(&str, &str)>,
) -> axum::response::Response {
    let mut request = Request::post("/api/v1/auth/logout");
    if let Some((host, cookie)) = host_cookie {
        request = request.header("host", host).header("cookie", cookie);
    }
    if let Some(origin) = origin {
        request = request.header("origin", origin);
    }
    app.clone()
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap()
}

fn assert_cleared_cookies(cookies: &[String]) {
    assert_eq!(cookies.len(), 6);
    for name in [
        "__Host-costtorch_session",
        "__Host-costtorch_saml",
        "__Host-costtorch_oidc",
        "costtorch_session",
        "costtorch_saml",
        "costtorch_oidc",
    ] {
        assert!(cookies.iter().any(|value| value.starts_with(&format!("{name}=;")) && value.contains("Max-Age=0")));
    }
}

async fn unavailable_app() -> axum::Router {
    let (_directory, path) = fixture(&metadata(valid_certificate()));
    let policy = AccessPolicy::authenticated(READER_KEY, WRITER_KEY).unwrap();
    let mut state = (*AppState::with_access_policy(unavailable_pool().await, policy)).clone();
    state.sso = Some(Sso::load(path, [7; 32]).unwrap());
    api_router(Arc::new(state))
}

async fn unavailable_pool() -> sqlx::PgPool {
    let pool = PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(20))
        .connect_lazy("postgres://test:test@127.0.0.1:1/unavailable")
        .unwrap();
    // Closing the lazy pool guarantees no external database is contacted.
    // Any identity lookup would immediately fail instead of producing a probe.
    pool.close().await;
    pool
}

#[tokio::test]
async fn disabled_sso_logout_clears_old_cookies_only_for_same_origin_requests() {
    let app = api_router(disabled_state().await);
    let old_cookie = format!(
        "__Host-costtorch_session=malformed; __Host-costtorch_saml={}",
        "a".repeat(64)
    );
    for origin in [None, Some("https://attacker.example.test"), Some("null")] {
        let response = logout(&app, origin, Some(("costtorch.example.test", &old_cookie))).await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert!(!response.headers().contains_key("set-cookie"));
    }
    let response = logout(
        &app,
        Some("https://costtorch.example.test"),
        Some(("costtorch.example.test", &old_cookie)),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let cookies: Vec<_> = response
        .headers()
        .get_all("set-cookie")
        .iter()
        .map(|value| value.to_str().unwrap().to_owned())
        .collect();
    assert_cleared_cookies(&cookies);
    let legacy_response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/logout")
                .header("authorization", format!("Bearer {READER_KEY}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(legacy_response.status(), StatusCode::OK);
    assert!(!legacy_response.headers().contains_key("set-cookie"));
}

async fn disabled_state() -> Arc<AppState> {
    let policy = AccessPolicy::authenticated(READER_KEY, WRITER_KEY).unwrap();
    AppState::with_access_policy(unavailable_pool().await, policy)
}

#[tokio::test]
async fn disabled_sso_capabilities_clear_old_cookies_without_identity_lookups() {
    let app = api_router(disabled_state().await);
    let token = "a".repeat(64);
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/capabilities")
                .header(
                    "cookie",
                    format!(
                        "__Host-costtorch_session={token}; costtorch_session={token}; __Host-costtorch_saml={token}; costtorch_saml={token}"
                    ),
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let cookies: Vec<_> = response
        .headers()
        .get_all("set-cookie")
        .iter()
        .map(|value| value.to_str().unwrap().to_owned())
        .collect();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["data"]["signed_in"], false);
    assert_eq!(body["data"]["csrf_token"], Value::Null);
    assert_eq!(body["data"]["sso_providers"], json!([]));
    assert_cleared_cookies(&cookies);
    for credential in [None, Some(READER_KEY)] {
        let mut request = Request::builder().uri("/api/v1/capabilities");
        if let Some(key) = credential {
            request = request.header("authorization", format!("Bearer {key}"));
        }
        let response = app
            .clone()
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(!response.headers().contains_key("set-cookie"));
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["data"]["signed_in"], credential.is_some());
        assert_eq!(body["data"]["csrf_token"], Value::Null);
        assert_eq!(body["data"]["sso_providers"], json!([]));
        assert_eq!(body["data"]["can_read"], credential.is_some());
    }
}

#[tokio::test]
async fn disabled_sso_logout_accepts_only_matching_https_or_literal_loopback_origins() {
    let app = api_router(disabled_state().await);
    for (origin, host, expected) in [
        ("http://localhost:9000", "localhost:9000", StatusCode::OK),
        ("http://127.0.0.1:9000", "127.0.0.1:9000", StatusCode::OK),
        ("http://[::1]:9000", "[::1]:9000", StatusCode::OK),
        (
            "http://costtorch.example.test",
            "costtorch.example.test",
            StatusCode::FORBIDDEN,
        ),
        ("http://127.1:9000", "127.1:9000", StatusCode::FORBIDDEN),
        (
            "https://costtorch.example.test",
            "attacker.example.test",
            StatusCode::FORBIDDEN,
        ),
        (
            "https://costtorch.example.test:8443",
            "costtorch.example.test",
            StatusCode::FORBIDDEN,
        ),
        (
            "https://costtorch.example.test",
            "alice@costtorch.example.test",
            StatusCode::FORBIDDEN,
        ),
    ] {
        let response = logout(
            &app,
            Some(origin),
            Some((host, "__Host-costtorch_session=malformed")),
        )
        .await;
        assert_eq!(response.status(), expected, "{origin} against Host {host}");
        assert_eq!(
            response.headers().contains_key("set-cookie"),
            expected == StatusCode::OK,
            "{origin} against Host {host}",
        );
    }
}

#[tokio::test]
async fn disabled_sso_logout_refuses_valid_token_cleanup_when_write_budget_is_busy() {
    let state = disabled_state().await;
    let permit = state.write_admission.clone().try_acquire_owned().unwrap();
    let cookie = format!("__Host-costtorch_session={}", "a".repeat(64));
    let response = logout(
        &api_router(state),
        Some("https://costtorch.example.test"),
        Some(("costtorch.example.test", &cookie)),
    )
    .await;
    assert!(matches!(
        response.status(),
        StatusCode::CONFLICT | StatusCode::TOO_MANY_REQUESTS
    ));
    assert!(!response.headers().contains_key("set-cookie"));
    drop(permit);
}

#[tokio::test]
async fn probes_ignore_unknown_session_and_bearer_credentials() {
    let app = unavailable_app().await;
    for (header, value) in [
        (
            "cookie",
            format!("__Host-costtorch_session={}", "a".repeat(64)),
        ),
        ("authorization", format!("Bearer {}", "b".repeat(64))),
    ] {
        for (path, expected) in [
            ("/api/v1/live", StatusCode::OK),
            ("/api/v1/ready", StatusCode::SERVICE_UNAVAILABLE),
            ("/api/v1/health", StatusCode::SERVICE_UNAVAILABLE),
        ] {
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(path)
                        .header(header, &value)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), expected, "{path} with {header}");
            let bytes = response.into_body().collect().await.unwrap().to_bytes();
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(body["success"], true, "{path} with {header}: {body}");
            assert_eq!(
                body["data"]["status"],
                if expected == StatusCode::OK {
                    "ok"
                } else {
                    "degraded"
                },
            );
        }
    }
}

#[tokio::test]
async fn logout_rejects_cross_origin_posts_even_when_lax_cookie_was_not_sent() {
    let app = unavailable_app().await;
    for origin in [None, Some("https://attacker.example.test"), Some("null")] {
        let response = logout(&app, origin, None).await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert!(!response.headers().contains_key("set-cookie"));
    }
    let response = logout(&app, Some("https://costtorch.example.test"), None).await;
    assert_eq!(response.status(), StatusCode::OK);
    let cookies: Vec<_> = response
        .headers()
        .get_all("set-cookie")
        .iter()
        .map(|value| value.to_str().unwrap().to_owned())
        .collect();
    assert_eq!(cookies.len(), 6);
    assert!(cookies.iter().all(|value| value.contains("Max-Age=0")));
    for name in [
        "__Host-costtorch_oidc",
        "costtorch_session",
        "costtorch_saml",
        "costtorch_oidc",
    ] {
        assert!(
            cookies
                .iter()
                .any(|value| value.starts_with(&format!("{name}=;")))
        );
    }
    assert!(
        cookies
            .iter()
            .any(|value| value.starts_with("__Host-costtorch_session=;"))
    );
    assert!(
        cookies
            .iter()
            .any(|value| value.starts_with("__Host-costtorch_saml=;"))
    );
}
