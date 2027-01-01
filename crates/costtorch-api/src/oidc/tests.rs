use super::*;
use rsa::{
    PrivateKey,
    pkcs1v15::SigningKey,
    signature::{SignatureEncoding, Signer},
    traits::PublicKeyParts,
};
use serde_json::json;
use sha2::Sha256;
use std::sync::OnceLock;

fn signing_key() -> &'static PrivateKey {
    static KEY: OnceLock<PrivateKey> = OnceLock::new();
    KEY.get_or_init(|| PrivateKey::new(&mut rand::rngs::SysRng, 2048).unwrap())
}
fn rotated_signing_key() -> &'static PrivateKey {
    static KEY: OnceLock<PrivateKey> = OnceLock::new();
    KEY.get_or_init(|| PrivateKey::new(&mut rand::rngs::SysRng, 2048).unwrap())
}
fn jwks(kid: &str) -> Value {
    jwks_for(signing_key(), kid)
}
fn jwks_for(key: &PrivateKey, kid: &str) -> Value {
    json!({"keys":[{"kty":"RSA","alg":"RS256","use":"sig","kid":kid,"n":URL_SAFE_NO_PAD.encode(key.n_bytes()),"e":URL_SAFE_NO_PAD.encode(key.e_bytes())}]})
}
fn signed(claims: &Value, algorithm: &str, kid: &str) -> String {
    signed_with(signing_key(), claims, algorithm, kid)
}
fn signed_with(key: &PrivateKey, claims: &Value, algorithm: &str, kid: &str) -> String {
    let header =
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(&json!({"alg":algorithm,"kid":kid})).unwrap());
    let payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(claims).unwrap());
    let input = format!("{header}.{payload}");
    let signature = SigningKey::<Sha256>::new(key.clone()).sign(input.as_bytes());
    format!("{input}.{}", URL_SAFE_NO_PAD.encode(signature.to_bytes()))
}
fn provider(kid: &str) -> Arc<Provider> {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("oidc.json");
    std::fs::write(&path, serde_json::to_vec(&json!({"public_url":"https://costtorch.example","providers":[{"id":"company","label":"Company","issuer":"https://idp.example","client_id":"costtorch","role_claim":"groups","role_mappings":{"Admins":"administrator"},"trusted_audiences":["other-client"]}]})).unwrap()).unwrap();
    let config = config::load(&path).unwrap().providers.remove(0);
    let (keys, kids) = parse_keys(&serde_json::to_vec(&jwks(kid)).unwrap()).unwrap();
    Arc::new(Provider {
        config,
        config_hash: browser_sessions::hash("fixture-policy"),
        authorization_url: Url::parse("https://idp.example/authorize").unwrap(),
        token_url: Url::parse("https://idp.example/token").unwrap(),
        jwks_url: Url::parse("https://idp.example/jwks").unwrap(),
        redirect_url: Url::parse("https://costtorch.example/callback").unwrap(),
        algorithms: vec![CoreJwsSigningAlgorithm::RsaSsaPkcs1V15Sha256],
        keys: Mutex::new(KeyCache {
            keys,
            kids,
            last_refresh: None,
            generation: 0,
        }),
        verification: Arc::new(Semaphore::new(8)),
    })
}

// Signing, key generation and local HTTP scheduling must not age tokens or
// reopen the refresh window. The boundary test below advances both explicitly.
static KEY_TIME: std::sync::LazyLock<Instant> = std::sync::LazyLock::new(Instant::now);

fn claim_time() -> DateTime<Utc> {
    use chrono::TimeZone as _;
    Utc.with_ymd_and_hms(2026, 6, 15, 12, 0, 0).unwrap()
}

async fn verify_token(
    provider: &Arc<Provider>,
    http: &reqwest::Client,
    token: &str,
    access: &openidconnect::AccessToken,
) -> Result<SsoIdentity, ApiError> {
    provider
        .verify_at(
            http,
            token,
            "bound-nonce",
            claim_time(),
            access,
            claim_time,
            || *KEY_TIME,
        )
        .await
}

fn claims() -> Value {
    let now = claim_time().timestamp();
    json!({"iss":"https://idp.example","aud":"costtorch","sub":"immutable-subject","exp":now+300,"iat":now,"nonce":"bound-nonce","name":"Test Person","groups":["Admins"]})
}
async fn verified(provider: &Arc<Provider>, claims: &Value) -> Result<SsoIdentity, ApiError> {
    verify_token(
        provider,
        &crate::http_client_builder().build().unwrap(),
        &signed(claims, "RS256", "initial"),
        &openidconnect::AccessToken::new("discarded-access-token".into()),
    )
    .await
}

#[tokio::test]
async fn signed_identity_uses_exact_subject_and_signed_role() {
    let provider = provider("initial");
    let identity = verified(&provider, &claims()).await.unwrap();
    assert_eq!(identity.issuer, "https://idp.example");
    assert_eq!(identity.subject, "immutable-subject");
    assert_eq!(identity.role, Role::Administrator);
    assert_eq!(identity.name.as_deref(), Some("Test Person"));
}
#[tokio::test]
async fn valid_signatures_do_not_bypass_issuer_audience_nonce_expiry_or_iat() {
    let provider = provider("initial");
    let now = claim_time().timestamp();
    for (field, value) in [
        ("iss", json!("https://attacker.example")),
        ("aud", json!("another-client")),
        ("nonce", json!("another-browser")),
        ("exp", json!(now - 1)),
        ("iat", json!(now + 120)),
        ("iat", json!(now - 120)),
        ("sub", json!("")),
        ("groups", json!({"Admins":true})),
    ] {
        let mut bad = claims();
        bad[field] = value;
        assert!(verified(&provider, &bad).await.is_err(), "{field}");
    }
    let mut bad = claims();
    bad["iat"] = bad["exp"].clone();
    assert!(verified(&provider, &bad).await.is_err());
}
#[tokio::test]
async fn optional_access_token_hash_must_match_the_discarded_token() {
    use sha2::Digest as _;
    let provider = provider("initial");
    let mut token = claims();
    token["at_hash"] =
        json!(URL_SAFE_NO_PAD.encode(&Sha256::digest(b"discarded-access-token")[..16]));
    assert!(verified(&provider, &token).await.is_ok());
    token["at_hash"] = json!("incorrect-hash");
    assert!(verified(&provider, &token).await.is_err());
}
#[tokio::test]
async fn multiple_audiences_require_exact_authorized_party() {
    let provider = provider("initial");
    let mut token = claims();
    token["aud"] = json!(["costtorch", "other-client"]);
    assert!(verified(&provider, &token).await.is_err());
    token["azp"] = json!("other-client");
    assert!(verified(&provider, &token).await.is_err());
    token["azp"] = json!("costtorch");
    assert!(verified(&provider, &token).await.is_ok());
    token["aud"] = json!("costtorch");
    token["azp"] = json!("other-client");
    assert!(verified(&provider, &token).await.is_err());
    token["aud"] = json!(["costtorch", "untrusted-audience"]);
    token["azp"] = json!("costtorch");
    assert!(verified(&provider, &token).await.is_err());
}
#[tokio::test]
async fn forbidden_algorithms_and_tampered_payloads_are_rejected() {
    let provider = provider("initial");
    provider.keys.lock().await.last_refresh = Some(*KEY_TIME);
    let http = crate::http_client_builder().build().unwrap();
    let access = openidconnect::AccessToken::new("temporary".into());
    for algorithm in ["none", "HS256", "HS384", "HS512", "RS1", "ES512", "RS384"] {
        assert!(
            verify_token(
                &provider,
                &http,
                &signed(&claims(), algorithm, "initial"),
                &access
            )
            .await
            .is_err(),
            "{algorithm}"
        );
    }
    let original = signed(&claims(), "RS256", "initial");
    let mut pieces: Vec<_> = original.split('.').map(str::to_string).collect();
    let mut changed = claims();
    changed["sub"] = json!("attacker");
    pieces[1] = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&changed).unwrap());
    assert!(
        verify_token(&provider, &http, &pieces.join("."), &access)
            .await
            .is_err()
    );
}
#[test]
fn jwks_rejects_private_symmetric_small_and_ambiguous_keys() {
    for field in ["d", "p", "q", "dp", "dq", "qi", "k"] {
        let mut keys = jwks("initial");
        keys["keys"][0][field] = json!("secret");
        assert!(parse_keys(&serde_json::to_vec(&keys).unwrap()).is_err());
    }
    let mut keys = jwks("initial");
    keys["keys"] = json!([keys["keys"][0].clone(), keys["keys"][0].clone()]);
    assert!(parse_keys(&serde_json::to_vec(&keys).unwrap()).is_err());
    let mut keys = jwks("initial");
    keys["keys"][0]["n"] = json!(URL_SAFE_NO_PAD.encode([0xff; 128]));
    assert!(parse_keys(&serde_json::to_vec(&keys).unwrap()).is_err());
    assert!(parse_keys(br#"{"keys":[{"kty":"oct","k":"c2VjcmV0"}]}"#).is_err());
}
fn tracker_fixture() -> Oidc {
    Oidc {
        origin: "https://costtorch.example".into(),
        secure: true,
        session_ttl: 300,
        cipher: Aes256Gcm::new((&[7; 32]).into()),
        providers: BTreeMap::new(),
        admission: Arc::new(Semaphore::new(1)),
        http: crate::http_client_builder().build().unwrap(),
    }
}

#[test]
fn decrypts_existing_tracker_format() {
    // Synthetic AES-256-GCM vector with the persisted format: nonce, ciphertext, tag.
    let ciphertext = concat!(
        "AAECAwQFBgcICQoLY6OfFW9gvyASwMemwD4FgpVJxOs1FBJDf6gK3_z1QSewACiB8u0L35KMu8Ip",
        "hdAeml8yGrH3yLQYPMf5xaRErjltOY2oYCztJeBdlGN5rUfEzlNQyhqPAQ",
    );
    let tracker = tracker_fixture()
        .decrypt(ciphertext, b"tracker-format")
        .unwrap();
    assert_eq!(tracker.verifier, "fixture-verifier");
    assert_eq!(tracker.nonce, "fixture-nonce");
    assert_eq!(tracker.issued_at, 1234);
}

#[test]
fn encryption_binds_state_browser_provider_and_policy() {
    let oidc = tracker_fixture();
    let tracker = Tracker {
        verifier: "private-pkce".into(),
        nonce: "private-nonce".into(),
        issued_at: claim_time().timestamp(),
    };
    let provider = provider("initial");
    let binding = aad(&provider, "state", "browser");
    let ciphertext = oidc.encrypt(&tracker, &binding).unwrap();
    assert!(!ciphertext.contains("private"));
    assert_eq!(
        oidc.decrypt(&ciphertext, &binding).unwrap().verifier,
        tracker.verifier
    );
    for binding in [
        aad(&provider, "other-state", "browser"),
        aad(&provider, "state", "other-browser"),
        b"another-provider-and-policy".to_vec(),
    ] {
        assert!(oidc.decrypt(&ciphertext, &binding).is_err());
    }
    let mut changed = URL_SAFE_NO_PAD.decode(ciphertext).unwrap();
    changed[15] ^= 1;
    assert!(
        oidc.decrypt(&URL_SAFE_NO_PAD.encode(changed), &binding)
            .is_err()
    );
}
#[test]
fn rejected_secrets_never_appear_in_startup_errors() {
    let secret = "private-secret-value";
    assert!(!format!("{:?}", parse_key(secret).unwrap_err()).contains(secret));
    assert_eq!(parse_key(&"ab".repeat(32)).unwrap(), [0xab; 32]);
}

#[tokio::test]
async fn rotated_signing_keys_refresh_once_and_unknown_ids_are_throttled() {
    use axum::{Json, Router, routing::get};
    use std::sync::atomic::{AtomicUsize, Ordering};
    let calls = Arc::new(AtomicUsize::new(0));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = Url::parse(&format!("http://{}/jwks", listener.local_addr().unwrap())).unwrap();
    let recorded = calls.clone();
    let rotated_key = rotated_signing_key();
    let rotated_jwks = jwks_for(rotated_key, "rotated");
    let app = Router::new().route(
        "/jwks",
        get(move || {
            let recorded = recorded.clone();
            let rotated_jwks = rotated_jwks.clone();
            async move {
                let _ = recorded.fetch_add(1, Ordering::Relaxed);
                Json(rotated_jwks)
            }
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut provider = provider("initial");
    Arc::get_mut(&mut provider).unwrap().jwks_url = url;
    let http = crate::http_client_builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(2))
        .build()
        .unwrap();
    let token = signed_with(rotated_key, &claims(), "RS256", "rotated");
    let access = openidconnect::AccessToken::new("discarded".into());
    let (one, two) = tokio::join!(
        verify_token(&provider, &http, &token, &access),
        verify_token(&provider, &http, &token, &access)
    );
    assert!(one.is_ok());
    assert!(two.is_ok());
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    for kid in ["attacker-1", "attacker-2", "attacker-3"] {
        assert!(
            verify_token(&provider, &http, &signed(&claims(), "RS256", kid), &access)
                .await
                .is_err()
        );
    }
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn http_adapter_rejects_redirects_and_oversized_bodies_without_leaking_errors() {
    use axum::{Router, routing::get};
    use std::sync::atomic::{AtomicUsize, Ordering};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let received = Arc::new(AtomicUsize::new(0));
    let counter = received.clone();
    let app = Router::new()
        .route(
            "/redirect",
            get(|| async { Redirect::temporary("/secret-target") }),
        )
        .route(
            "/secret-target",
            get(move || {
                let counter = counter.clone();
                async move {
                    let _ = counter.fetch_add(1, Ordering::Relaxed);
                    "sensitive-response"
                }
            }),
        )
        .route("/large", get(|| async { vec![b'x'; HTTP_LIMIT + 1] }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let http = crate::http_client_builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    for path in ["/redirect", "/large"] {
        let error = get_json(&http, &Url::parse(&format!("{origin}{path}")).unwrap())
            .await
            .unwrap_err();
        assert!(!format!("{error:?} {error}").contains("sensitive-response"));
    }
    assert_eq!(received.load(Ordering::Relaxed), 0);
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn discovery_rejects_untrusted_endpoints_before_contacting_them() {
    use axum::{Json, Router, routing::get};
    use std::sync::atomic::{AtomicUsize, Ordering};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let issuer = origin.clone();
    let metadata = json!({"issuer":issuer,"authorization_endpoint":format!("{origin}/authorize"),"token_endpoint":format!("{origin}/token"),"jwks_uri":"https://untrusted.example/jwks","response_types_supported":["code"],"subject_types_supported":["public"],"id_token_signing_alg_values_supported":["RS256"],"code_challenge_methods_supported":["S256"],"token_endpoint_auth_methods_supported":["none"]});
    let app = Router::new()
        .route(
            "/.well-known/openid-configuration",
            get(move || {
                let metadata = metadata.clone();
                async move { Json(metadata) }
            }),
        )
        .route(
            "/jwks",
            get(move || {
                let counter = counter.clone();
                async move {
                    let _ = counter.fetch_add(1, Ordering::Relaxed);
                    Json(jwks("initial"))
                }
            }),
        );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("config.json");
    std::fs::write(&path,serde_json::to_vec(&json!({"public_url":"https://costtorch.example","providers":[{"id":"company","label":"Company","issuer":origin,"client_id":"costtorch"}]})).unwrap()).unwrap();
    assert!(Oidc::load(&path, [7; 32]).await.is_err());
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn same_id_and_missing_id_material_rotation_refresh_only_signature_failures() {
    use axum::{Json, Router, routing::get};
    use std::sync::atomic::{AtomicUsize, Ordering};
    for include_kid in [true, false] {
        let calls = Arc::new(AtomicUsize::new(0));
        let recorded = calls.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = Url::parse(&format!("http://{}/jwks", listener.local_addr().unwrap())).unwrap();
        let rotated = rotated_signing_key();
        assert_ne!(rotated.n(), signing_key().n());
        let mut published = jwks_for(rotated, "initial");
        if !include_kid {
            let _ = published["keys"][0].as_object_mut().unwrap().remove("kid");
        }
        let app = Router::new().route(
            "/jwks",
            get(move || {
                let recorded = recorded.clone();
                let published = published.clone();
                async move {
                    let _ = recorded.fetch_add(1, Ordering::Relaxed);
                    Json(published)
                }
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let mut provider = provider("initial");
        Arc::get_mut(&mut provider).unwrap().jwks_url = url;
        let http = crate::http_client_builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(2))
            .build()
            .unwrap();
        let access = openidconnect::AccessToken::new("discarded-access-token".into());
        for (field, value) in [
            ("nonce", json!("other-nonce")),
            ("aud", json!("other-audience")),
            ("iss", json!("https://other.example")),
            ("exp", json!(claim_time().timestamp() - 1)),
            ("azp", json!("other-client")),
        ] {
            let mut invalid = claims();
            invalid[field] = value;
            assert!(
                verify_token(
                    &provider,
                    &http,
                    &signed(&invalid, "RS256", "initial"),
                    &access
                )
                .await
                .is_err()
            );
        }
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        let token = if include_kid {
            signed_with(rotated, &claims(), "RS256", "initial")
        } else {
            let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"RS256"}"#);
            let payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims()).unwrap());
            let input = format!("{header}.{payload}");
            let signature = SigningKey::<Sha256>::new(rotated.clone()).sign(input.as_bytes());
            format!("{input}.{}", URL_SAFE_NO_PAD.encode(signature.to_bytes()))
        };
        let (one, two) = tokio::join!(
            verify_token(&provider, &http, &token, &access),
            verify_token(&provider, &http, &token, &access)
        );
        assert!(one.is_ok());
        assert!(two.is_ok());
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        let original = signed_with(signing_key(), &claims(), "RS256", "initial");
        assert!(
            verify_token(&provider, &http, &original, &access)
                .await
                .is_err()
        );
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        server.abort();
        let _ = server.await;
    }
}

#[tokio::test]
async fn signed_optional_not_before_is_enforced() {
    let provider = provider("initial");
    let mut token = claims();
    token["nbf"] = json!(claim_time().timestamp() + 120);
    assert!(verified(&provider, &token).await.is_err());
    token["nbf"] = json!("invalid-time");
    assert!(verified(&provider, &token).await.is_err());
    token["nbf"] = json!(claim_time().timestamp() - 1);
    assert!(verified(&provider, &token).await.is_ok());
    token["nbf"] = serde_json::from_str(&format!("{}.25", claim_time().timestamp() - 1)).unwrap();
    assert!(verified(&provider, &token).await.is_ok());
}

#[tokio::test]
async fn verify_at_and_key_cache_enforce_exact_time_boundaries() {
    let provider = provider("initial");
    let fixed_now = claim_time();
    let ts = fixed_now.timestamp();
    let http = crate::http_client_builder().build().unwrap();
    let access = openidconnect::AccessToken::new("discarded-access-token".into());

    let verify = async |iat, exp, nbf: Option<i64>| {
        let mut claims = json!({
            "iss": "https://idp.example",
            "aud": "costtorch",
            "sub": "immutable-subject",
            "exp": exp,
            "iat": iat,
            "nonce": "bound-nonce",
        });
        if let Some(nbf) = nbf {
            claims["nbf"] = json!(nbf);
        }
        provider
            .verify_at(
                &http,
                &signed(&claims, "RS256", "initial"),
                "bound-nonce",
                fixed_now,
                &access,
                move || fixed_now,
                Instant::now,
            )
            .await
    };

    // Exact 60-second clock-skew boundary on iat and nbf, plus exp boundary.
    assert!(verify(ts + 60, ts + 120, Some(ts + 60)).await.is_ok());
    assert!(verify(ts + 61, ts + 120, None).await.is_err());
    assert!(verify(ts - 61, ts + 120, None).await.is_err());
    assert!(verify(ts - 10, ts, None).await.is_err());
    assert!(verify(ts - 10, ts - 1, None).await.is_err());

    // KeyCache refresh throttling tested deterministically without sleeping.
    let t0 = Instant::now();
    let cache = KeyCache {
        keys: CoreJsonWebKeySet::default(),
        kids: BTreeSet::new(),
        last_refresh: Some(t0),
        generation: 1,
    };
    assert!(!cache.can_refresh_at(t0));
    let just_before_refresh = t0
        .checked_add(REFRESH_INTERVAL.saturating_sub(Duration::from_secs(1)))
        .unwrap();
    assert!(!cache.can_refresh_at(just_before_refresh));
    assert!(cache.can_refresh_at(t0 + REFRESH_INTERVAL));
}
