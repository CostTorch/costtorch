//! SCIM 2.0 protocol, provisioning, revocation, and concurrency boundaries.
use axum::{
    Router,
    body::Body,
    http::{HeaderMap, Request, StatusCode, header},
};
use costtorch_api::{AppState, scim::Scim, security::AccessPolicy};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::{sync::Arc, time::Duration};
use tower::ServiceExt;
use uuid::Uuid;
const USER: &str = "urn:ietf:params:scim:schemas:core:2.0:User";
const GROUP: &str = "urn:ietf:params:scim:schemas:core:2.0:Group";
const PATCH: &str = "urn:ietf:params:scim:api:messages:2.0:PatchOp";
const SECRET: &str = "dedicated-scim-secret-32-characters-long";
fn config() -> Value {
    json!({"public_url":"https://costtorch.example.test","connections":[{"id":"authentik","bindings":[{"protocol":"saml","provider_id":"authentik-saml","issuer":"https://id.example.test/saml"},{"protocol":"oidc","provider_id":"authentik-oidc","issuer":"https://id.example.test/oidc"}],"token_hash":hex::encode(Sha256::digest(SECRET.as_bytes())),"group_role_mappings":{"editors":"editor","publishers":"publisher"}}]})
}
fn scim(value: &Value) -> Arc<Scim> {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("scim.json");
    std::fs::write(&path, value.to_string()).unwrap();
    Scim::load(&path).unwrap()
}
fn router(pool: PgPool, value: &Value) -> Router {
    let mut state = (*AppState::with_access_policy(
        pool,
        AccessPolicy::authenticated(&"r".repeat(32), &"w".repeat(32)).unwrap(),
    ))
    .clone();
    state.scim = Some(scim(value));
    Router::new().nest("/scim/v2", costtorch_api::scim::router(Arc::new(state)))
}
async fn ready_router(pool: PgPool, value: &Value) -> Router {
    scim(value).reconcile(&pool).await.unwrap();
    router(pool, value)
}
async fn send(
    app: &Router,
    method: &str,
    path: &str,
    token: Option<&str>,
    value: Option<Value>,
) -> (StatusCode, HeaderMap, Value) {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::CONTENT_TYPE, "application/scim+json");
    if let Some(token) = token {
        request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    let response = app
        .clone()
        .oneshot(
            request
                .body(value.map_or_else(Body::empty, |value| Body::from(value.to_string())))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap()
    };
    (status, headers, value)
}
async fn pool() -> PgPool {
    costtorch_test_utils::setup_pool("scim_protocol").await
}
async fn setup() -> (PgPool, Router) {
    let pool = pool().await;
    let app = ready_router(pool.clone(), &config()).await;
    (pool, app)
}

// Queue identity then scope behind the legacy transaction. Commit only once
// both the blocker and the reconciler are waiting on advisory locks.
async fn assert_inflight_quarantined(
    pool: &PgPool,
    legacy: sqlx::Transaction<'_, sqlx::Postgres>,
    key: String,
    scope: &'static str,
    config: &Value,
    actor: i64,
) {
    let blocker_pool = pool.clone();
    let blocker = tokio::spawn(async move {
        let mut tx = blocker_pool.begin().await.unwrap();
        let _ = sqlx::query(
            "SELECT pg_advisory_xact_lock(hashtextextended($1,0)) /* fixture queued identity */",
        )
        .bind(key)
        .execute(&mut *tx)
        .await
        .unwrap();
        let _ = sqlx::query(
            "SELECT pg_advisory_xact_lock(hashtextextended($1,0)) /* fixture queued scope */",
        )
        .bind(scope)
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.rollback().await.unwrap();
    });
    let reconcile_pool = pool.clone();
    let provisioner = scim(config);
    let reconcile = tokio::spawn(async move { provisioner.reconcile(&reconcile_pool).await });
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let waiting: i64 = sqlx::query_scalar("SELECT count(*) FROM pg_stat_activity WHERE datname=current_database() AND wait_event_type='Lock' AND query LIKE 'SELECT pg_advisory_xact_lock%'")
                .fetch_one(pool).await.unwrap();
            if waiting >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }).await.unwrap();
    legacy.commit().await.unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        reconcile.await.unwrap().unwrap();
        blocker.await.unwrap();
    })
    .await
    .unwrap();
    let revoked: bool =
        sqlx::query_scalar("SELECT revoked_at IS NOT NULL FROM platform_actors WHERE id=$1")
            .bind(actor)
            .fetch_one(pool)
            .await
            .unwrap();
    assert!(
        revoked,
        "the committed inflight legacy identity must be included in policy quarantine"
    );
}

async fn assert_late_identity(pool: &PgPool, changed: &Value, actor: i64) {
    let key = json!(["new-saml", "https://new.example.test/saml", "inflight"]).to_string();
    let scope = "focura-scim-binding:new-saml\nhttps://new.example.test/saml";
    let mut legacy = pool.begin().await.unwrap();
    let _ = sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
        .bind(&key)
        .execute(&mut *legacy)
        .await
        .unwrap();
    let _=sqlx::query("INSERT INTO sso_identities(provider_id,issuer,subject,actor_id) VALUES('new-saml','https://new.example.test/saml','inflight',$1)").bind(actor).execute(&mut *legacy).await.unwrap();
    assert_inflight_quarantined(pool, legacy, key, scope, changed, actor).await;
}

async fn actor_role(pool: &PgPool, actor: i64) -> String {
    sqlx::query_scalar("SELECT role FROM platform_actors WHERE id=$1")
        .bind(actor)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn expect_scim(
    app: &Router,
    method: &str,
    path: &str,
    document: Option<Value>,
    expected: StatusCode,
) -> Value {
    let (status, _, body) = send(app, method, path, Some(SECRET), document).await;
    assert_eq!(status, expected, "{method} {path}: {body}");
    body
}

async fn get_ok(app: &Router, path: &str) -> Value {
    expect_scim(app, "GET", path, None, StatusCode::OK).await
}

async fn patch_ok(app: &Router, path: &str, operation: Value) -> Value {
    let document = json!({"schemas": [PATCH], "Operations": [operation]});
    expect_scim(app, "PATCH", path, Some(document), StatusCode::OK).await
}

async fn new_user(app: &Router, subject: &str, name: &str) -> Value {
    let document = json!({"schemas":[USER],"userName":name,"externalId":subject,"active":true,"password":"ignored-placeholder"});
    expect_scim(
        app,
        "POST",
        "/scim/v2/authentik/Users",
        Some(document),
        StatusCode::CREATED,
    )
    .await
}
async fn actor(pool: &PgPool, subject: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT actor_id FROM scim_users WHERE external_id=$1 AND deleted_at IS NULL",
    )
    .bind(subject)
    .fetch_one(pool)
    .await
    .unwrap()
}
async fn sessions(pool: &PgPool, actor: i64) {
    let identities: Vec<(i64, String, String)> =
        sqlx::query_as("SELECT id,protocol,provider_id FROM sso_identities WHERE actor_id=$1")
            .bind(actor)
            .fetch_all(pool)
            .await
            .unwrap();
    for (id, protocol, provider) in identities {
        let _=sqlx::query("INSERT INTO sso_sessions(token_hash,actor_id,provider_id,protocol,identity_id,config_hash,assertion_id,expires_at) VALUES($1,$2,$3,$4,$5,$6,$7,now()+interval '1 hour')").bind(hex::encode(Sha256::digest(Uuid::new_v4().as_bytes()))).bind(actor).bind(provider).bind(protocol).bind(id).bind("a".repeat(64)).bind(Uuid::new_v4().to_string()).execute(pool).await.unwrap();
    }
}
async fn session_count(pool: &PgPool, actor: i64) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM sso_sessions WHERE actor_id=$1")
        .bind(actor)
        .fetch_one(pool)
        .await
        .unwrap()
}
fn reactivate() -> Value {
    json!({"schemas":[PATCH],"Operations":[{"op":"replace","path":"active","value":true}]})
}

fn deactivate() -> Value {
    json!({"schemas":[PATCH],"Operations":[{"op":"replace","value":{"active":false}}]})
}

#[tokio::test]
async fn discovery_and_errors_use_scim_schemas_and_independent_credentials() {
    let pool = PgPool::connect_lazy("postgres://unused:unused@127.0.0.1:9/absent").unwrap();
    pool.close().await;
    let app = router(pool, &config());
    for token in [
        None,
        Some("rrrrrrrrrrrrrrrrrrrrrrrrrrrrrrrr"),
        Some("wwwwwwwwwwwwwwwwwwwwwwwwwwwwwwww"),
    ] {
        let (status, headers, body) = send(
            &app,
            "GET",
            "/scim/v2/authentik/ServiceProviderConfig",
            token,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(
            body["schemas"][0],
            "urn:ietf:params:scim:api:messages:2.0:Error"
        );
        assert_eq!(body["status"], "401");
        assert_eq!(headers[header::CONTENT_TYPE], "application/scim+json");
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        assert!(!headers.contains_key(header::SET_COOKIE));
    }
    let body = expect_scim(
        &app,
        "GET",
        "/scim/v2/authentik/Users",
        None,
        StatusCode::SERVICE_UNAVAILABLE,
    )
    .await;
    assert!(!body.to_string().contains("unused"));
    assert!(!body.to_string().contains(SECRET));
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn discovery_and_unsupported_bulk_validate_current_connection_policy() {
    let pool = pool().await;
    let app = ready_router(pool, &config()).await;
    let (status, headers, body) = send(
        &app,
        "GET",
        "/scim/v2/authentik/ServiceProviderConfig",
        Some(SECRET),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "application/scim+json");
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(body["patch"]["supported"], true);
    assert_eq!(body["filter"]["supported"], true);
    for feature in ["bulk", "sort", "etag", "changePassword"] {
        assert_eq!(body[feature]["supported"], false);
    }
    let body = get_ok(&app, "/scim/v2/authentik/Schemas").await;
    assert_eq!(body["totalResults"], 2);
    let external = &body["Resources"][0]["attributes"][0];
    assert_eq!(external["name"], "externalId");
    assert_eq!(external["required"], true);
    assert_eq!(external["mutability"], "immutable");
    assert_eq!(external["caseExact"], true);
    let body = expect_scim(
        &app,
        "POST",
        "/scim/v2/authentik/Bulk",
        Some(json!({})),
        StatusCode::NOT_IMPLEMENTED,
    )
    .await;
    assert_eq!(body["status"], "501");
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn creates_exact_multi_protocol_identity_and_filters_with_one_based_pagination() {
    let (pool, app) = setup().await;
    let user = new_user(&app, "immutable-SUBJECT", "Ångström").await;
    let _ = new_user(&app, "other", "Another").await;
    let a = actor(&pool, "immutable-SUBJECT").await;
    let identities: i64 =
        sqlx::query_scalar("SELECT count(*) FROM sso_identities WHERE actor_id=$1")
            .bind(a)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(identities, 2);
    assert!(user.get("password").is_none());
    let body = get_ok(&app, "/scim/v2/authentik/Users?filter=userName%20eq%20%22%C3%A5ngstr%C3%B6m%22&startIndex=1&count=100").await;
    assert_eq!(body["totalResults"], 1);
    assert_eq!(body["Resources"][0]["id"], user["id"]);
    let body = get_ok(&app, "/scim/v2/authentik/Users?startIndex=2&count=1").await;
    assert_eq!(body["totalResults"], 2);
    assert_eq!(body["itemsPerPage"], 1);
    assert_eq!(body["Resources"][0]["externalId"], "other");
    let body = get_ok(&app, "/scim/v2/authentik/Users?count=0").await;
    assert_eq!(body["totalResults"], 2);
    assert_eq!(body["itemsPerPage"], 0);
    let document = json!({"schemas":["urn:ietf:params:scim:api:messages:2.0:SearchRequest"],"filter":"externalId eq \"immutable-SUBJECT\""});
    let body = expect_scim(
        &app,
        "POST",
        "/scim/v2/authentik/Users/.search",
        Some(document),
        StatusCode::OK,
    )
    .await;
    assert_eq!(body["totalResults"], 1);
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn deactivation_revokes_all_protocol_sessions_and_manual_revocation_cannot_be_undone() {
    let (pool, app) = setup().await;
    let user = new_user(&app, "person", "Person").await;
    let a = actor(&pool, "person").await;
    sessions(&pool, a).await;
    assert_eq!(session_count(&pool, a).await, 2);
    let path = format!("/scim/v2/authentik/Users/{}", user["id"].as_str().unwrap());
    let body = expect_scim(&app, "PATCH", &path, Some(deactivate()), StatusCode::OK).await;
    assert_eq!(body["active"], false);
    assert_eq!(session_count(&pool, a).await, 0);
    let _ = expect_scim(&app, "PATCH", &path, Some(reactivate()), StatusCode::OK).await;
    let _ = expect_scim(&app, "PATCH", &path, Some(deactivate()), StatusCode::OK).await;
    let _ = sqlx::query("UPDATE platform_actors SET revoked_at=now() WHERE id=$1")
        .bind(a)
        .execute(&pool)
        .await
        .unwrap();
    let _ = expect_scim(
        &app,
        "PATCH",
        &path,
        Some(reactivate()),
        StatusCode::CONFLICT,
    )
    .await;
    let active: bool = sqlx::query_scalar("SELECT active FROM scim_users WHERE actor_id=$1")
        .bind(a)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(!active);
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn delete_preserves_tombstone_and_trusted_reassignment_reuses_actor_with_new_resource_id() {
    let (pool, app) = setup().await;
    let first = new_user(&app, "person", "Person").await;
    let a = actor(&pool, "person").await;
    sessions(&pool, a).await;
    let path = format!("/scim/v2/authentik/Users/{}", first["id"].as_str().unwrap());
    let _ = expect_scim(&app, "DELETE", &path, None, StatusCode::NO_CONTENT).await;
    assert_eq!(session_count(&pool, a).await, 0);
    let _ = expect_scim(&app, "GET", &path, None, StatusCode::NOT_FOUND).await;
    let second = new_user(&app, "person", "Reassigned").await;
    assert_ne!(first["id"], second["id"]);
    assert_eq!(actor(&pool, "person").await, a);
    let tombstones: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM scim_users WHERE actor_id=$1 AND deleted_at IS NOT NULL",
    )
    .bind(a)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(tombstones, 1);
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn group_membership_downgrade_and_failed_patch_are_atomic() {
    let (pool, app) = setup().await;
    let user = new_user(&app, "person", "Person").await;
    let a = actor(&pool, "person").await;
    let document = json!({"schemas":[GROUP],"externalId":"editors","displayName":"Editors","members":[{"value":user["id"]}]});
    let group = expect_scim(
        &app,
        "POST",
        "/scim/v2/authentik/Groups",
        Some(document),
        StatusCode::CREATED,
    )
    .await;
    assert_eq!(actor_role(&pool, a).await, "editor");
    sessions(&pool, a).await;
    let path = format!(
        "/scim/v2/authentik/Groups/{}",
        group["id"].as_str().unwrap()
    );
    let selector = format!("members[value eq \"{}\"]", user["id"].as_str().unwrap());
    let document = json!({"schemas":[PATCH],"Operations":[{"op":"remove","path":selector},{"op":"add","path":"members","value":[{"value":Uuid::new_v4()}]}]});
    let _ = expect_scim(
        &app,
        "PATCH",
        &path,
        Some(document),
        StatusCode::BAD_REQUEST,
    )
    .await;
    assert_eq!(session_count(&pool, a).await, 2);
    let body = get_ok(&app, &path).await;
    assert_eq!(body["members"].as_array().unwrap().len(), 1);
    let body = expect_scim(
        &app,
        "PATCH",
        &path,
        Some(json!({"schemas":[PATCH],"Operations":[{"op":"remove","path":selector}]})),
        StatusCode::OK,
    )
    .await;
    assert_eq!(body["members"], json!([]));
    assert_eq!(session_count(&pool, a).await, 0);
    assert_eq!(actor_role(&pool, a).await, "reader");
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn concurrent_provisioning_creates_one_actor_and_conflicting_exact_actors_never_merge() {
    let (pool, app) = setup().await;
    let input = json!({"schemas":[USER],"externalId":"same","userName":"Same"});
    let (one, two) = tokio::join!(
        send(
            &app,
            "POST",
            "/scim/v2/authentik/Users",
            Some(SECRET),
            Some(input.clone())
        ),
        send(
            &app,
            "POST",
            "/scim/v2/authentik/Users",
            Some(SECRET),
            Some(input)
        )
    );
    assert!(
        (one.0 == StatusCode::CREATED && two.0 == StatusCode::CONFLICT)
            || (two.0 == StatusCode::CREATED && one.0 == StatusCode::CONFLICT)
    );
    let actors: i64 = sqlx::query_scalar("SELECT count(*) FROM platform_actors")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(actors, 1);
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn conflicting_exact_actor_bindings_are_never_silently_merged() {
    let pool = pool().await;
    for (protocol, provider, issuer) in [
        ("saml", "authentik-saml", "https://id.example.test/saml"),
        ("oidc", "authentik-oidc", "https://id.example.test/oidc"),
    ] {
        let actor:i64=sqlx::query_scalar("INSERT INTO platform_actors(name,kind,role,credential_hash) VALUES('Existing','human','reader',$1) RETURNING id").bind(Uuid::new_v4().to_string()).fetch_one(&pool).await.unwrap();
        let _=sqlx::query("INSERT INTO sso_identities(protocol,provider_id,issuer,subject,actor_id) VALUES($1,$2,$3,'ambiguous',$4)").bind(protocol).bind(provider).bind(issuer).bind(actor).execute(&pool).await.unwrap();
    }
    let app = ready_router(pool.clone(), &config()).await;
    let _ = expect_scim(
        &app,
        "POST",
        "/scim/v2/authentik/Users",
        Some(json!({"schemas":[USER],"externalId":"ambiguous","userName":"Ambiguous"})),
        StatusCode::CONFLICT,
    )
    .await;
    let resources: i64 =
        sqlx::query_scalar("SELECT count(*) FROM scim_users WHERE external_id='ambiguous'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(resources, 0);
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn pinned_group_resource_id_policy_reconciles_without_display_name_grants() {
    let (pool, app) = setup().await;
    let user = new_user(&app, "person", "Person").await;
    let a = actor(&pool, "person").await;
    let document =
        json!({"schemas":[GROUP],"displayName":"Administrators","members":[{"value":user["id"]}]});
    let group = expect_scim(
        &app,
        "POST",
        "/scim/v2/authentik/Groups",
        Some(document),
        StatusCode::CREATED,
    )
    .await;
    assert_eq!(actor_role(&pool, a).await, "reader");
    sessions(&pool, a).await;
    let mut value = config();
    value["connections"][0]["group_id_role_mappings"] =
        json!({group["id"].as_str().unwrap():"publisher"});
    scim(&value).reconcile(&pool).await.unwrap();
    assert_eq!(session_count(&pool, a).await, 0);
    assert_eq!(actor_role(&pool, a).await, "publisher");
    let _ = sqlx::query("UPDATE platform_actors SET role='administrator' WHERE id=$1")
        .bind(a)
        .execute(&pool)
        .await
        .unwrap();
    let role: String = sqlx::query_scalar("SELECT role FROM platform_actors WHERE id=$1")
        .bind(a)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        role, "publisher",
        "old binaries must not replace SCIM role authority"
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn cancellation_rolls_back_deactivation_and_releases_provisioning_locks() {
    let (pool, app) = setup().await;
    let user = new_user(&app, "person", "Person").await;
    let a = actor(&pool, "person").await;
    sessions(&pool, a).await;
    let mut blocker = pool.begin().await.unwrap();
    let _ = sqlx::query("SELECT id FROM platform_actors WHERE id=$1 FOR UPDATE")
        .bind(a)
        .fetch_one(&mut *blocker)
        .await
        .unwrap();
    let path = format!("/scim/v2/authentik/Users/{}", user["id"].as_str().unwrap());
    let pending =
        tokio::spawn(
            async move { send(&app, "PATCH", &path, Some(SECRET), Some(deactivate())).await },
        );
    tokio::time::timeout(Duration::from_secs(2),async {loop{let waiting:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE datname=current_database() AND wait_event_type='Lock' AND query LIKE 'SELECT revoked_at IS NOT NULL,revocation_version%')").fetch_one(&pool).await.unwrap();if waiting{break;}tokio::time::sleep(Duration::from_millis(20)).await;}}).await.unwrap();
    pending.abort();
    assert!(pending.await.unwrap_err().is_cancelled());
    blocker.rollback().await.unwrap();
    let active: bool = sqlx::query_scalar("SELECT active FROM scim_users WHERE actor_id=$1")
        .bind(a)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(active);
    assert_eq!(session_count(&pool, a).await, 2);
    let mut tx = pool.begin().await.unwrap();
    let _ = tokio::time::timeout(
        Duration::from_secs(1),
        sqlx::query(
            "SELECT pg_advisory_xact_lock(hashtextextended('costtorch-scim-connection:authentik',0))",
        )
        .execute(&mut *tx),
    )
    .await
    .unwrap()
    .unwrap();
    tx.rollback().await.unwrap();
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn enabling_provisioning_revokes_unassigned_legacy_actors_and_blocks_legacy_jit() {
    let pool = pool().await;
    let legacy: i64 = sqlx::query_scalar("INSERT INTO platform_actors(name,kind,role,credential_hash) VALUES('Legacy','human','publisher',$1) RETURNING id")
        .bind(Uuid::new_v4().to_string()).fetch_one(&pool).await.unwrap();
    let _ = sqlx::query("INSERT INTO sso_identities(provider_id,issuer,subject,actor_id) VALUES('authentik-saml','https://id.example.test/saml','legacy',$1)").bind(legacy).execute(&pool).await.unwrap();
    sessions(&pool, legacy).await;
    scim(&config()).reconcile(&pool).await.unwrap();
    let revoked: bool =
        sqlx::query_scalar("SELECT revoked_at IS NOT NULL FROM platform_actors WHERE id=$1")
            .bind(legacy)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(
        revoked,
        "enabling required provisioning must quarantine existing unassigned identities"
    );
    assert_eq!(session_count(&pool, legacy).await, 0);
    let mut tx = pool.begin().await.unwrap();
    let fresh:i64=sqlx::query_scalar("INSERT INTO platform_actors(name,kind,role,credential_hash) VALUES('Old binary JIT','human','publisher',$1) RETURNING id").bind(Uuid::new_v4().to_string()).fetch_one(&mut *tx).await.unwrap();
    let rejected=sqlx::query("INSERT INTO sso_identities(provider_id,issuer,subject,actor_id) VALUES('authentik-saml','https://id.example.test/saml','unassigned',$1)").bind(fresh).execute(&mut *tx).await;
    assert!(
        rejected.is_err(),
        "old SAML binary must not create an unassigned identity"
    );
    tx.rollback().await.unwrap();
    let app = ready_router(pool.clone(), &config()).await;
    let user = new_user(&app, "legacy", "assigned-legacy").await;
    assert_eq!(actor(&pool, "legacy").await, legacy);
    assert_eq!(user["active"], true);
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn removed_configuration_is_physically_enforced_and_restore_preserves_manual_revocation() {
    let pool = pool().await;
    let provisioner = scim(&config());
    provisioner.reconcile(&pool).await.unwrap();
    let app = ready_router(pool.clone(), &config()).await;
    let user = new_user(&app, "person", "Person").await;
    let a = actor(&pool, "person").await;
    sessions(&pool, a).await;
    Scim::reconcile_disabled(&pool).await.unwrap();
    assert_eq!(session_count(&pool, a).await, 0);
    let (active,suspended,revoked):(bool,bool,bool)=sqlx::query_as("SELECT u.active,u.configuration_suspended,a.revoked_at IS NOT NULL FROM scim_users u JOIN platform_actors a ON a.id=u.actor_id WHERE u.actor_id=$1 AND u.deleted_at IS NULL").bind(a).fetch_one(&pool).await.unwrap();
    assert!(active && suspended && revoked);
    let path = format!("/scim/v2/authentik/Users/{}", user["id"].as_str().unwrap());
    let (status, _, _) = send(&app, "PATCH", &path, Some(SECRET), Some(reactivate())).await;
    assert!(
        status.is_client_error(),
        "a stale process must not undo configuration quarantine"
    );
    provisioner.reconcile(&pool).await.unwrap();
    let revoked: bool =
        sqlx::query_scalar("SELECT revoked_at IS NOT NULL FROM platform_actors WHERE id=$1")
            .bind(a)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(!revoked);
    Scim::reconcile_disabled(&pool).await.unwrap();
    let _ = sqlx::query("UPDATE platform_actors SET revoked_at=now() WHERE id=$1")
        .bind(a)
        .execute(&pool)
        .await
        .unwrap();
    provisioner.reconcile(&pool).await.unwrap();
    let revoked: bool =
        sqlx::query_scalar("SELECT revoked_at IS NOT NULL FROM platform_actors WHERE id=$1")
            .bind(a)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(revoked);
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn rotated_provisioning_policy_rejects_stale_instances() {
    let pool = pool().await;
    scim(&config()).reconcile(&pool).await.unwrap();
    let old = router(pool.clone(), &config());
    let user = new_user(&old, "person", "Person").await;
    let new_secret = "new-dedicated-scim-bearer-secret-32-characters";
    let mut changed = config();
    changed["connections"][0]["token_hash"] =
        json!(hex::encode(Sha256::digest(new_secret.as_bytes())));
    scim(&changed).reconcile(&pool).await.unwrap();
    let document =
        json!({"schemas":[USER],"userName":"stale-mutation","externalId":"person","active":true});
    let _ = expect_scim(
        &old,
        "PUT",
        &format!("/scim/v2/authentik/Users/{}", user["id"].as_str().unwrap()),
        Some(document),
        StatusCode::UNAUTHORIZED,
    )
    .await;
    for path in [
        "/scim/v2/authentik/ServiceProviderConfig",
        "/scim/v2/authentik/Schemas",
        "/scim/v2/authentik/Bulk",
    ] {
        let method = if path.ends_with("Bulk") {
            "POST"
        } else {
            "GET"
        };
        let _ = expect_scim(&old, method, path, None, StatusCode::UNAUTHORIZED).await;
    }
    let fresh = router(pool.clone(), &changed);
    let (status, _, body) = send(
        &fresh,
        "GET",
        "/scim/v2/authentik/Users",
        Some(new_secret),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["Resources"][0]["userName"], "Person");
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn provisioning_enable_rescans_inflight_legacy_identity_without_lock_inversion() {
    let pool = pool().await;
    let key = json!(["authentik-saml", "https://id.example.test/saml", "inflight"]).to_string();
    let scope = "focura-scim-binding:authentik-saml\nhttps://id.example.test/saml";
    let mut legacy = pool.begin().await.unwrap();
    let _ = sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
        .bind(&key)
        .execute(&mut *legacy)
        .await
        .unwrap();
    let actor:i64=sqlx::query_scalar("INSERT INTO platform_actors(name,kind,role,credential_hash) VALUES('Inflight legacy','human','publisher',$1) RETURNING id").bind(Uuid::new_v4().to_string()).fetch_one(&mut *legacy).await.unwrap();
    let _=sqlx::query("INSERT INTO sso_identities(provider_id,issuer,subject,actor_id) VALUES('authentik-saml','https://id.example.test/saml','inflight',$1)").bind(actor).execute(&mut *legacy).await.unwrap();
    assert_inflight_quarantined(&pool, legacy, key, scope, &config(), actor).await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn projection_and_idempotent_membership_preserve_resource_metadata() {
    let pool = pool().await;
    let app = ready_router(pool, &config()).await;
    let document = json!({"schemas":[USER],"userName":"one","externalId":"one","name":{"givenName":"Given","familyName":"Family"}});
    let user = expect_scim(
        &app,
        "POST",
        "/scim/v2/authentik/Users?attributes=userName,name.givenName",
        Some(document),
        StatusCode::CREATED,
    )
    .await;
    assert_eq!(user["name"], json!({"givenName":"Given"}));
    assert!(user.get("externalId").is_none());
    let user_id = user["id"].as_str().unwrap();
    let before = get_ok(&app, &format!("/scim/v2/authentik/Users/{user_id}")).await;
    let after = patch_ok(
        &app,
        &format!("/scim/v2/authentik/Users/{user_id}?excludedAttributes=name.familyName"),
        json!({"op":"replace","path":"name.givenName","value":"Given"}),
    )
    .await;
    assert_eq!(
        after["meta"]["lastModified"],
        before["meta"]["lastModified"]
    );
    assert!(after["name"].get("familyName").is_none());
    let group = expect_scim(
        &app,
        "POST",
        "/scim/v2/authentik/Groups",
        Some(json!({"schemas":[GROUP],"displayName":"Group","members":[{"value":user_id}]})),
        StatusCode::CREATED,
    )
    .await;
    let group_id = group["id"].as_str().unwrap();
    let path = format!("/scim/v2/authentik/Groups/{group_id}");
    let same = patch_ok(
        &app,
        &path,
        json!({"op":"add","path":"members","value":[{"value":user_id}]}),
    )
    .await;
    assert_eq!(same["meta"]["lastModified"], group["meta"]["lastModified"]);
    let assigned = patch_ok(
        &app,
        &path,
        json!({"op":"add","path":"externalId","value":"stable-group"}),
    )
    .await;
    assert_eq!(assigned["externalId"], "stable-group");
    let removed = patch_ok(
        &app,
        &path,
        json!({"op":"remove","path":"members[type eq \"User\" and display eq \"one\"]"}),
    )
    .await;
    assert_eq!(removed["members"], json!([]));
    let filtered = get_ok(
        &app,
        "/scim/v2/authentik/Groups?filter=displayName%20eq%20%22group%22",
    )
    .await;
    assert_eq!(filtered["totalResults"], 1);
    let by_id = get_ok(
        &app,
        &format!("/scim/v2/authentik/Users?filter=id%20eq%20%22{user_id}%22"),
    )
    .await;
    assert_eq!(by_id["totalResults"], 1);
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn provisioning_enable_does_not_reacquire_late_existing_actor_identity_after_scope() {
    let (pool, app) = setup().await;
    let _ = new_user(&app, "assigned", "assigned").await;
    let actor = actor(&pool, "assigned").await;
    let mut changed = config();
    changed["connections"].as_array_mut().unwrap().push(json!({"id":"new-scope","bindings":[{"protocol":"saml","provider_id":"new-saml","issuer":"https://new.example.test/saml"}],"token_hash":"b".repeat(64)}));
    assert_late_identity(&pool, &changed, actor).await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn unknown_resource_mutations_return_not_found_without_database_details() {
    let pool = pool().await;
    let app = ready_router(pool, &config()).await;
    for kind in ["Users", "Groups"] {
        for method in ["PUT", "PATCH", "DELETE"] {
            let document = if method == "PATCH" {
                json!({"schemas":[PATCH],"Operations":[{"op":"replace","path":"displayName","value":"changed"}]})
            } else if kind == "Users" {
                json!({"schemas":[USER],"userName":"one","externalId":"one"})
            } else {
                json!({"schemas":[GROUP],"displayName":"one"})
            };
            let _ = expect_scim(
                &app,
                method,
                &format!("/scim/v2/authentik/{kind}/{}", Uuid::new_v4()),
                Some(document),
                StatusCode::NOT_FOUND,
            )
            .await;
        }
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn provisioning_removal_does_not_reacquire_late_existing_actor_identity_after_scope() {
    let (pool, app) = setup().await;
    let _ = new_user(&app, "assigned", "assigned").await;
    let actor = actor(&pool, "assigned").await;
    let mut changed = config();
    changed["connections"] = json!([{ "id":"new-scope","bindings":[{"protocol":"saml","provider_id":"new-saml","issuer":"https://new.example.test/saml"}],"token_hash":"b".repeat(64)}]);
    assert_late_identity(&pool, &changed, actor).await;
}
