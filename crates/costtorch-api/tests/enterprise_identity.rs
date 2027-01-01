//! Shared enterprise actor administration and session revocation boundaries.
use axum::{
    body::Body,
    http::{Request, StatusCode, header},
};
use costtorch_api::{AppState, security::AccessPolicy};
use sha2::{Digest, Sha256};
use tower::ServiceExt;

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn administrative_revocation_deletes_all_protocol_sessions_atomically() {
    let pool = costtorch_test_utils::setup_pool("enterprise_revocation").await;
    let actor: i64 = sqlx::query_scalar("INSERT INTO platform_actors(name,kind,role,credential_hash) VALUES('managed-user','human','publisher',$1) RETURNING id")
        .bind(hex::encode(Sha256::digest(b"unused-owned-actor-credential")))
        .fetch_one(&pool).await.unwrap();
    for (protocol, provider) in [("saml", "company-saml"), ("oidc", "company-oidc")] {
        let identity: i64 = sqlx::query_scalar("INSERT INTO sso_identities(provider_id,issuer,subject,actor_id,protocol) VALUES($1,'https://id.example.test','immutable-subject',$2,$3) RETURNING id")
            .bind(provider).bind(actor).bind(protocol).fetch_one(&pool).await.unwrap();
        let _ = sqlx::query("INSERT INTO sso_sessions(token_hash,actor_id,provider_id,protocol,identity_id,config_hash,assertion_id,expires_at) VALUES($1,$2,$3,$4,$5,$6,$7,now()+interval '1 hour')")
            .bind(hex::encode(Sha256::digest(provider.as_bytes())))
            .bind(actor).bind(provider).bind(protocol).bind(identity).bind("a".repeat(64))
            .bind(format!("assertion-{provider}")).execute(&pool).await.unwrap();
    }
    let writer = "w".repeat(32);
    let state = AppState::with_access_policy(
        pool.clone(),
        AccessPolicy::authenticated(&"r".repeat(32), &writer).unwrap(),
    );
    let app = costtorch_api::routes::api_router(state);
    for expected_generation in [1_i64, 2] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/api/v1/actors/{actor}/revoke"))
                    .header(header::AUTHORIZATION, format!("Bearer {writer}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let (revoked, generation): (bool, i64) = sqlx::query_as(
            "SELECT revoked_at IS NOT NULL,revocation_version FROM platform_actors WHERE id=$1",
        )
        .bind(actor)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(revoked);
        assert_eq!(generation, expected_generation);
        let sessions: i64 =
            sqlx::query_scalar("SELECT count(*) FROM sso_sessions WHERE actor_id=$1")
                .bind(actor)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(
            sessions, 0,
            "revoked sessions must never return after reactivation"
        );
    }
}
