//! Real HTTP authorization-code exchange and `PostgreSQL` OIDC security regressions.
//! Disposable RSA keys are generated at runtime; no provider secrets are fixtures.
#[path = "support/sso.rs"]
mod sso;

use axum::{
    Json, Router,
    body::Body,
    extract::{Form, State},
    http::{Request, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::Utc;
use costtorch_api::{AppState, oidc::Oidc, routes::api_router, security::AccessPolicy};
use costtorch_test_utils::setup_pool;
use rsa::{
    PrivateKey,
    pkcs1v15::SigningKey,
    signature::{SignatureEncoding as _, Signer as _},
    traits::PublicKeyParts as _,
};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use sqlx::PgPool;
use sso::{ORIGIN, json_body, named_cookie};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
};
use tempfile::TempDir;
use tokio::{sync::Mutex, task::JoinHandle};
use tower::ServiceExt as _;
use url::Url;

const LOGIN: &str = "/api/v1/auth/oidc/company/login";
const CALLBACK: &str = "/api/v1/auth/oidc/company/callback";
const SUBJECT: &str = "immutable-oidc-user";
fn key() -> &'static PrivateKey {
    static KEY: OnceLock<PrivateKey> = OnceLock::new();
    KEY.get_or_init(|| PrivateKey::new(&mut rand::rngs::SysRng, 2048).unwrap())
}
fn jwks() -> Value {
    json!({"keys":[{"kty":"RSA","alg":"RS256","use":"sig","kid":"fixture","n":URL_SAFE_NO_PAD.encode(key().n_bytes()),"e":URL_SAFE_NO_PAD.encode(key().e_bytes())}]})
}
fn sign(claims: &Value) -> String {
    let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"RS256","kid":"fixture"}"#);
    let payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(claims).unwrap());
    let input = format!("{header}.{payload}");
    let signature = SigningKey::<Sha256>::new(key().clone()).sign(input.as_bytes());
    format!("{input}.{}", URL_SAFE_NO_PAD.encode(signature.to_bytes()))
}
#[derive(Clone)]
struct Grant {
    challenge: String,
    claims: Value,
    fail: bool,
}
struct Idp {
    origin: String,
    grants: Mutex<BTreeMap<String, Grant>>,
    calls: AtomicUsize,
}
async fn discovery(State(idp): State<Arc<Idp>>) -> Json<Value> {
    Json(
        json!({"issuer":idp.origin,"authorization_endpoint":format!("{}/authorize",idp.origin),"token_endpoint":format!("{}/token",idp.origin),"jwks_uri":format!("{}/jwks",idp.origin),"response_types_supported":["code"],"subject_types_supported":["public"],"id_token_signing_alg_values_supported":["RS256"],"code_challenge_methods_supported":["S256"],"token_endpoint_auth_methods_supported":["none"],"scopes_supported":["openid","profile"]}),
    )
}
async fn token(
    State(idp): State<Arc<Idp>>,
    Form(form): Form<BTreeMap<String, String>>,
) -> Response {
    let _ = idp.calls.fetch_add(1, Ordering::Relaxed);
    assert_eq!(
        form.get("grant_type").map(String::as_str),
        Some("authorization_code")
    );
    assert_eq!(form.get("client_id").map(String::as_str), Some("costtorch"));
    assert_eq!(
        form.get("redirect_uri").map(String::as_str),
        Some("https://costtorch.example.test/api/v1/auth/oidc/company/callback")
    );
    let grant = idp
        .grants
        .lock()
        .await
        .get(form.get("code").unwrap())
        .unwrap()
        .clone();
    assert_eq!(
        URL_SAFE_NO_PAD.encode(Sha256::digest(
            form.get("code_verifier").unwrap().as_bytes()
        )),
        grant.challenge
    );
    if grant.fail {
        return (StatusCode::BAD_REQUEST,Json(json!({"error":"invalid_grant","error_description":"private-provider-secret-never-log"}))).into_response();
    }
    Json(json!({"access_token":"discarded-fixture-access-token","refresh_token":"discarded-fixture-refresh-token","token_type":"Bearer","expires_in":300,"id_token":sign(&grant.claims)})).into_response()
}
struct Fixture {
    directory: TempDir,
    config: Value,
    path: std::path::PathBuf,
    pool: PgPool,
    app: Router,
    idp: Arc<Idp>,
    server: JoinHandle<()>,
}
struct Pending {
    browser: String,
    state: String,
    nonce: String,
    challenge: String,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}
impl Fixture {
    async fn new(label: &str) -> Self {
        // Generate disposable credentials before starting any bounded HTTP request.
        let public_keys = jwks();
        let pool = setup_pool(label).await;
        let directory = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let idp = Arc::new(Idp {
            origin: origin.clone(),
            grants: Mutex::new(BTreeMap::new()),
            calls: AtomicUsize::new(0),
        });
        let mock = Router::new()
            .route("/.well-known/openid-configuration", get(discovery))
            .route(
                "/jwks",
                get(move || {
                    let keys = public_keys.clone();
                    async move { Json(keys) }
                }),
            )
            .route("/token", post(token))
            .with_state(idp.clone());
        let server = tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
        let config = json!({"public_url":ORIGIN,"session_ttl_seconds":3600,"providers":[{"id":"company","label":"Company OIDC","issuer":origin,"client_id":"costtorch","scopes":["profile"],"role_claim":"groups","role_mappings":{"Admins":"administrator"}}]});
        let path = directory.path().join("oidc.json");
        std::fs::write(&path, serde_json::to_vec(&config).unwrap()).unwrap();
        let app = Self::router(&pool, &path).await;
        Self {
            directory,
            config,
            path,
            pool,
            app,
            idp,
            server,
        }
    }
    async fn router(pool: &PgPool, path: &std::path::Path) -> Router {
        let policy = AccessPolicy::authenticated(
            "fixture-reader-00000000000000000000000000000000",
            "fixture-writer-11111111111111111111111111111111",
        )
        .unwrap();
        let mut state = (*AppState::with_access_policy(pool.clone(), policy)).clone();
        state.oidc = Some(Oidc::load(path, [7; 32]).await.unwrap());
        api_router(Arc::new(state))
    }
    async fn begin(&self) -> Pending {
        let response = sso::get(&self.app, LOGIN, None).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        let browser = named_cookie(response.headers(), "__Host-costtorch_oidc");
        assert!(
            response
                .headers()
                .get_all("set-cookie")
                .iter()
                .all(|value| value.to_str().unwrap().contains("SameSite=Lax"))
        );
        let location = Url::parse(response.headers()["location"].to_str().unwrap()).unwrap();
        let fields: BTreeMap<_, _> = location
            .query_pairs()
            .map(|(name, value)| (name.into_owned(), value.into_owned()))
            .collect();
        assert_eq!(fields["response_type"], "code");
        assert_eq!(fields["code_challenge_method"], "S256");
        assert!(fields["scope"].split(' ').any(|value| value == "openid"));
        assert!(!fields.contains_key("client_secret"));
        Pending {
            browser,
            state: fields["state"].clone(),
            nonce: fields["nonce"].clone(),
            challenge: fields["code_challenge"].clone(),
        }
    }
    async fn grant(
        &self,
        pending: &Pending,
        changed: Value,
        reused: Option<&str>,
        fail: bool,
    ) -> String {
        let now = Utc::now().timestamp();
        let mut claims = json!({"iss":self.idp.origin,"aud":"costtorch","sub":SUBJECT,"exp":now+300,"iat":now,"nonce":pending.nonce,"groups":["Admins"],"name":"Human display name","email":"shared@example.test"});
        for (name, value) in changed.as_object().unwrap() {
            claims[name] = value.clone();
        }
        let code = reused.map_or_else(|| uuid::Uuid::new_v4().simple().to_string(), str::to_string);
        let _ = self.idp.grants.lock().await.insert(
            code.clone(),
            Grant {
                challenge: pending.challenge.clone(),
                claims,
                fail,
            },
        );
        code
    }
    async fn complete(&self, pending: &Pending, code: &str) -> Response {
        self.callback(&pending.state, code, Some(&pending.browser), None)
            .await
    }
    async fn callback(
        &self,
        state: &str,
        code: &str,
        browser: Option<&str>,
        issuer: Option<&str>,
    ) -> Response {
        let path = {
            let mut params = url::form_urlencoded::Serializer::new(String::new());
            let _ = params.append_pair("state", state).append_pair("code", code);
            if let Some(issuer) = issuer {
                let _ = params.append_pair("iss", issuer);
            }
            format!("{CALLBACK}?{}", params.finish())
        };
        sso::get(&self.app, &path, browser).await
    }
    async fn logout(&self, session: &str, origin: &str, csrf: Option<&str>) -> Response {
        let mut request = Request::post("/api/v1/auth/logout").header("origin", origin);
        if let Some(csrf) = csrf {
            request = request.header("x-costtorch-csrf", csrf);
        }
        sso::send(&self.app, request, Some(session), Body::empty()).await
    }

    async fn reload(&mut self) {
        std::fs::write(&self.path, serde_json::to_vec(&self.config).unwrap()).unwrap();
        self.app = Self::router(&self.pool, &self.path).await;
    }
}
#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn oidc_http_login_uses_encrypted_pkce_and_local_revocable_session() {
    let fixture = Fixture::new("oidc_http_session").await;
    let anonymous = sso::capabilities(&fixture.app, None).await;
    assert_eq!(anonymous["signed_in"], false);
    assert_eq!(anonymous["sso_providers"][0]["login_url"], LOGIN);
    let pending = fixture.begin().await;
    let tracker: String = sqlx::query_scalar("SELECT tracker FROM oidc_login_requests")
        .fetch_one(&fixture.pool)
        .await
        .unwrap();
    assert!(!tracker.contains(&pending.nonce));
    assert!(!tracker.contains(&pending.challenge));
    let code = fixture.grant(&pending, json!({}), None, false).await;
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("code", &code)
        .append_pair("state", &pending.state)
        .finish();
    let response = fixture
        .app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("{CALLBACK}?{query}"))
                .header("accept", "text/html")
                .header("cookie", &pending.browser)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(response.headers()["location"], "/explore#sso-complete");
    let session = named_cookie(response.headers(), "__Host-costtorch_session");
    assert!(named_cookie(response.headers(), "__Host-costtorch_oidc").ends_with('='));
    let capabilities = sso::capabilities(&fixture.app, Some(&session)).await;
    assert_eq!(capabilities["signed_in"], true);
    assert_eq!(capabilities["role"], "administrator");
    let row:(String,String,String,i64,String)=sqlx::query_as("SELECT i.protocol,i.issuer,i.subject,s.identity_id,s.token_hash FROM sso_sessions s JOIN sso_identities i ON i.id=s.identity_id").fetch_one(&fixture.pool).await.unwrap();
    assert_eq!(row.0, "oidc");
    assert_eq!(row.1, fixture.idp.origin);
    assert_eq!(row.2, SUBJECT);
    assert!(row.3 > 0);
    assert_ne!(row.4, session.split('=').nth(1).unwrap());
    assert_eq!(sso::count(&fixture.pool, "codes").await, 1);
    assert_eq!(
        fixture.complete(&pending, &code).await.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(fixture.idp.calls.load(Ordering::Relaxed), 1);
    let csrf = capabilities["csrf_token"].as_str().unwrap();
    assert_eq!(
        fixture
            .logout(&session, "https://attacker.example", Some(csrf))
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(sso::count(&fixture.pool, "sessions").await, 1);
    assert_eq!(
        fixture.logout(&session, ORIGIN, Some(csrf)).await.status(),
        StatusCode::OK
    );
    assert_eq!(sso::count(&fixture.pool, "sessions").await, 0);
    assert_eq!(sso::count(&fixture.pool, "codes").await, 1);
    assert_eq!(
        sso::capabilities(&fixture.app, Some(&session)).await["signed_in"],
        false
    );
    assert!(fixture.directory.path().exists());
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn oidc_http_browser_state_binding_and_failed_exchange_are_one_use() {
    let fixture = Fixture::new("oidc_http_binding").await;
    let pending = fixture.begin().await;
    let code = fixture.grant(&pending, json!({}), None, false).await;
    assert_eq!(
        fixture
            .callback(&pending.state, &code, None, None)
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        fixture
            .callback("wrong-state", &code, Some(&pending.browser), None)
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        fixture
            .callback(
                &pending.state,
                &code,
                Some(&format!("__Host-costtorch_oidc={}", "a".repeat(64))),
                None
            )
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(fixture.idp.calls.load(Ordering::Relaxed), 0);
    assert_eq!(sso::count(&fixture.pool, "consumed").await, 0);
    assert_eq!(
        fixture
            .callback(
                &pending.state,
                &code,
                Some(&pending.browser),
                Some("https://attacker.example")
            )
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(sso::count(&fixture.pool, "consumed").await, 1);
    assert_eq!(
        fixture.complete(&pending, &code).await.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(fixture.idp.calls.load(Ordering::Relaxed), 0);
    let expired = fixture.begin().await;
    let _=sqlx::query("UPDATE oidc_login_requests SET expires_at=now()-interval '1 second',created_at=now()-interval '10 minutes' WHERE consumed_at IS NULL").execute(&fixture.pool).await.unwrap();
    let code = fixture.grant(&expired, json!({}), None, false).await;
    assert_eq!(
        fixture.complete(&expired, &code).await.status(),
        StatusCode::FORBIDDEN
    );
    let failed = fixture.begin().await;
    let code = fixture.grant(&failed, json!({}), None, true).await;
    let response = fixture.complete(&failed, &code).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let body = json_body(response).await.to_string();
    assert!(!body.contains("private-provider-secret"));
    assert_eq!(
        fixture.complete(&failed, &code).await.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(fixture.idp.calls.load(Ordering::Relaxed), 1);
    assert_eq!(sso::count(&fixture.pool, "sessions").await, 0);
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn oidc_http_concurrent_callback_can_exchange_only_once() {
    let fixture = Fixture::new("oidc_http_concurrent").await;
    let pending = fixture.begin().await;
    let code = fixture.grant(&pending, json!({}), None, false).await;
    let (one, two) = tokio::join!(
        fixture.complete(&pending, &code),
        fixture.complete(&pending, &code)
    );
    let statuses = [one.status(), two.status()];
    assert_eq!(
        statuses
            .iter()
            .filter(|status| **status == StatusCode::SEE_OTHER)
            .count(),
        1
    );
    assert_eq!(
        statuses
            .iter()
            .filter(|status| **status == StatusCode::FORBIDDEN)
            .count(),
        1
    );
    assert_eq!(fixture.idp.calls.load(Ordering::Relaxed), 1);
    assert_eq!(sso::count(&fixture.pool, "sessions").await, 1);
    assert_eq!(sso::count(&fixture.pool, "identities").await, 1);
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn oidc_http_bad_signed_nonce_and_subject_do_not_provision_or_link_email() {
    let fixture = Fixture::new("oidc_http_identity").await;
    let pending = fixture.begin().await;
    let code = fixture
        .grant(&pending, json!({"nonce":"wrong-nonce"}), None, false)
        .await;
    assert_eq!(
        fixture.complete(&pending, &code).await.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(sso::count(&fixture.pool, "actors").await, 0);
    for subject in [SUBJECT, "another-immutable-person"] {
        let pending = fixture.begin().await;
        let code = fixture
            .grant(&pending, json!({"sub":subject}), None, false)
            .await;
        assert_eq!(
            fixture.complete(&pending, &code).await.status(),
            StatusCode::SEE_OTHER
        );
    }
    assert_eq!(sso::count(&fixture.pool, "actors").await, 2);
    assert_eq!(sso::count(&fixture.pool, "identities").await, 2);
    assert_eq!(sso::count(&fixture.pool, "sessions").await, 2);
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn oidc_http_role_changes_revoke_sessions_and_admin_revocation_stays_revoked() {
    let mut fixture = Fixture::new("oidc_http_policy").await;
    let pending = fixture.begin().await;
    let code = fixture.grant(&pending, json!({}), None, false).await;
    let response = fixture.complete(&pending, &code).await;
    let old = named_cookie(response.headers(), "__Host-costtorch_session");
    fixture.config["providers"][0]["role_mappings"] = json!({"Admins":"reader"});
    fixture.reload().await;
    assert_eq!(
        sso::capabilities(&fixture.app, Some(&old)).await["signed_in"],
        false
    );
    let pending = fixture.begin().await;
    let code = fixture.grant(&pending, json!({}), None, false).await;
    let response = fixture.complete(&pending, &code).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let current = named_cookie(response.headers(), "__Host-costtorch_session");
    assert_eq!(
        sso::capabilities(&fixture.app, Some(&current)).await["role"],
        "reader"
    );
    assert_eq!(sso::count(&fixture.pool, "sessions").await, 1);
    let _ = sqlx::query("UPDATE platform_actors SET revoked_at=now()")
        .execute(&fixture.pool)
        .await
        .unwrap();
    assert_eq!(
        sso::capabilities(&fixture.app, Some(&current)).await["signed_in"],
        false
    );
    let pending = fixture.begin().await;
    let code = fixture.grant(&pending, json!({}), None, false).await;
    assert_eq!(
        fixture.complete(&pending, &code).await.status(),
        StatusCode::FORBIDDEN
    );
    let revoked: bool = sqlx::query_scalar("SELECT revoked_at IS NOT NULL FROM platform_actors")
        .fetch_one(&fixture.pool)
        .await
        .unwrap();
    assert!(revoked);
    assert_eq!(sso::count(&fixture.pool, "actors").await, 1);
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn oidc_http_code_replay_survives_logout_and_rolls_back_new_actor_policy() {
    let fixture = Fixture::new("oidc_http_code_replay").await;
    let pending = fixture.begin().await;
    let code = fixture.grant(&pending, json!({}), None, false).await;
    let response = fixture.complete(&pending, &code).await;
    let session = named_cookie(response.headers(), "__Host-costtorch_session");
    let caps = sso::capabilities(&fixture.app, Some(&session)).await;
    assert_eq!(
        fixture
            .logout(&session, ORIGIN, caps["csrf_token"].as_str())
            .await
            .status(),
        StatusCode::OK
    );
    let fresh = fixture.begin().await;
    let duplicate = fixture
        .grant(&fresh, json!({"groups":[]}), Some(&code), false)
        .await;
    assert_eq!(
        fixture.complete(&fresh, &duplicate).await.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(sso::count(&fixture.pool, "sessions").await, 0);
    assert_eq!(sso::count(&fixture.pool, "codes").await, 1);
    assert_eq!(sso::count(&fixture.pool, "actors").await, 1);
    let role: String = sqlx::query_scalar("SELECT role FROM platform_actors")
        .fetch_one(&fixture.pool)
        .await
        .unwrap();
    assert_eq!(role, "administrator");
    assert_eq!(sso::count(&fixture.pool, "consumed").await, 2);
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn oidc_http_outstanding_flow_cap_is_atomic_and_expired_rows_release_capacity() {
    let fixture = Fixture::new("oidc_http_capacity").await;
    let _initial = fixture.begin().await;
    let _ = sqlx::query("INSERT INTO oidc_login_requests(provider_id,config_hash,state_hash,browser_hash,tracker,expires_at) SELECT source.provider_id,source.config_hash,md5(series::text)||md5((series+20000)::text),source.browser_hash,source.tracker,source.expires_at FROM oidc_login_requests source CROSS JOIN generate_series(1,9998) series")
        .execute(&fixture.pool).await.unwrap();
    let (one, two) = tokio::join!(
        sso::get(&fixture.app, LOGIN, None),
        sso::get(&fixture.app, LOGIN, None)
    );
    let statuses = [one.status(), two.status()];
    assert_eq!(
        statuses
            .iter()
            .filter(|status| **status == StatusCode::SEE_OTHER)
            .count(),
        1
    );
    assert_eq!(
        statuses
            .iter()
            .filter(|status| **status == StatusCode::CONFLICT)
            .count(),
        1
    );
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM oidc_login_requests")
        .fetch_one(&fixture.pool)
        .await
        .unwrap();
    assert_eq!(count, 10000);
    let _ = sqlx::query("UPDATE oidc_login_requests SET created_at=now()-interval '10 minutes',expires_at=now()-interval '1 second'").execute(&fixture.pool).await.unwrap();
    assert_eq!(
        sso::get(&fixture.app, LOGIN, None).await.status(),
        StatusCode::SEE_OTHER
    );
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM oidc_login_requests")
        .fetch_one(&fixture.pool)
        .await
        .unwrap();
    assert_eq!(count, 1);
}
