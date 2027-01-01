//! Individually revocable principals for human and agent collaboration.
use crate::{
    AppState,
    browser_sessions::{hash, random_token},
    error::{ApiError, ApiResult, success},
    security::{AccessPolicy, Role},
};
use axum::{
    Extension, Json,
    extract::{Path, State},
    http::{HeaderMap, header},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;

#[derive(Debug, Clone, Serialize)]
pub struct Actor {
    pub id: Option<i64>,
    pub name: String,
    pub role: Role,
}

/// The protocol that verified an exact enterprise identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IdentityProtocol {
    Oidc,
    Saml,
}
impl IdentityProtocol {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Oidc => "oidc",
            Self::Saml => "saml",
        }
    }
}

/// A cryptographically verified subject, never inferred from email or user name.
pub struct SsoIdentity {
    pub protocol: IdentityProtocol,
    pub provider_id: String,
    pub issuer: String,
    pub subject: String,
    pub role: Role,
    pub name: Option<String>,
}

pub struct ResolvedSsoIdentity {
    pub actor_id: i64,
    pub identity_id: i64,
}

pub async fn resolve_sso_identity(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    identity: &SsoIdentity,
    scim: Option<&crate::scim::Scim>,
) -> Result<ResolvedSsoIdentity, ApiError> {
    if !crate::auth_primitives::is_valid_provider_id(&identity.provider_id)
        || identity.issuer.is_empty()
        || identity.issuer.len() > 1024
        || identity.subject.trim().is_empty()
        || identity.subject.len() > 1024
        || identity.role == Role::Writer
    {
        return Err(ApiError::Forbidden(
            "Invalid verified enterprise identity".into(),
        ));
    }
    let key =
        serde_json::json!([identity.provider_id, identity.issuer, identity.subject]).to_string();
    let _ = sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
        .bind(key)
        .execute(&mut **tx)
        .await?;
    let managed = if let Some(scim) = scim {
        scim.resolve_login(tx, identity).await?
    } else {
        if crate::scim::Scim::binding_requires_provisioning(tx, identity).await? {
            return Err(ApiError::Forbidden(
                "Provisioning configuration is required for this identity".into(),
            ));
        }
        None
    };
    let existing: Option<(i64, i64, String, bool)> = sqlx::query_as("SELECT i.id,a.id,i.protocol,a.revoked_at IS NOT NULL FROM sso_identities i JOIN platform_actors a ON a.id=i.actor_id WHERE i.provider_id=$1 AND i.issuer=$2 AND i.subject=$3 FOR UPDATE OF a")
        .bind(&identity.provider_id).bind(&identity.issuer).bind(&identity.subject).fetch_optional(&mut **tx).await?;
    if let Some((identity_id, actor_id, protocol, revoked)) = existing {
        if revoked
            || protocol != identity.protocol.as_str()
            || managed.is_some_and(|id| id != actor_id)
        {
            return Err(ApiError::Forbidden(
                "Enterprise identity is revoked or conflicts with provisioning".into(),
            ));
        }
        if managed.is_none() {
            let provisioned: bool =
                sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM scim_users WHERE actor_id=$1)")
                    .bind(actor_id)
                    .fetch_one(&mut **tx)
                    .await?;
            if provisioned {
                return Err(ApiError::Forbidden(
                    "Provisioning configuration is required for this identity".into(),
                ));
            }
            let changed: Option<i64> = sqlx::query_scalar("UPDATE platform_actors SET role=$1 WHERE id=$2 AND role IS DISTINCT FROM $1 RETURNING id")
                .bind(identity.role.enterprise_name())
                .bind(actor_id)
                .fetch_optional(&mut **tx)
                .await?;
            if changed.is_some() {
                revoke_sessions(tx, actor_id).await?;
            }
        }
        return Ok(ResolvedSsoIdentity {
            actor_id,
            identity_id,
        });
    }
    let actor_id = if let Some(actor_id) = managed {
        actor_id
    } else {
        let name = identity
            .name
            .as_ref()
            .filter(|name| !name.trim().is_empty())
            .map_or_else(
                || format!("{}:{}", identity.provider_id, identity.subject),
                Clone::clone,
            )
            .chars()
            .take(128)
            .collect::<String>();
        sqlx::query_scalar("INSERT INTO platform_actors(name,kind,role,credential_hash) VALUES($1,'human',$2,$3) RETURNING id")
                .bind(name).bind(identity.role.enterprise_name()).bind(hash(&random_token()))
                .fetch_one(&mut **tx).await?
    };
    let identity_id = sqlx::query_scalar("INSERT INTO sso_identities(provider_id,issuer,subject,actor_id,protocol) VALUES($1,$2,$3,$4,$5) RETURNING id")
        .bind(&identity.provider_id).bind(&identity.issuer).bind(&identity.subject).bind(actor_id).bind(identity.protocol.as_str())
        .fetch_one(&mut **tx).await?;
    Ok(ResolvedSsoIdentity {
        actor_id,
        identity_id,
    })
}

pub async fn revoke_sessions(
    tx: &mut sqlx::PgTransaction<'_>,
    actor: i64,
) -> Result<(), sqlx::Error> {
    let _ = sqlx::query("DELETE FROM sso_sessions WHERE actor_id=$1")
        .bind(actor)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

impl Actor {
    pub fn edit(&self) -> Result<(), ApiError> {
        Self::require(self.role.can_edit(), "Editor")
    }
    pub fn publish(&self) -> Result<(), ApiError> {
        Self::require(self.role.can_publish(), "Publisher")
    }
    pub fn administer(&self) -> Result<(), ApiError> {
        Self::require(self.role.can_administer(), "Administrator")
    }

    fn require(allowed: bool, role: &str) -> Result<(), ApiError> {
        if !allowed {
            return Err(ApiError::Forbidden(format!("{role} access is required")));
        }
        Ok(())
    }
}
pub async fn authenticate(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<Option<Actor>, ApiError> {
    if !headers.contains_key(header::AUTHORIZATION)
        && crate::browser_sessions::has_cookie(state, headers)
    {
        if let Some(actor) = crate::browser_sessions::authenticate(state, headers).await? {
            return Ok(Some(actor));
        }
        if !matches!(state.access_policy, AccessPolicy::PublicRead(_)) {
            return Ok(None);
        }
    }
    if let Some(role) = state.access_policy.role(headers) {
        return Ok(Some(Actor {
            id: None,
            name: match role {
                Role::Writer => "bootstrap-administrator",
                _ => "reader",
            }
            .into(),
            role,
        }));
    }
    if !matches!(
        state.access_policy,
        AccessPolicy::Private(_) | AccessPolicy::PublicRead(_)
    ) {
        return Ok(None);
    }
    let Some(token) = headers
        .get(header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .filter(|s| (32..=512).contains(&s.len()))
    else {
        return Ok(None);
    };
    let row: Option<(i64, String, String)> = sqlx::query_as(
        "SELECT id,name,role FROM platform_actors WHERE credential_hash=$1 AND revoked_at IS NULL",
    )
    .bind(hash(token))
    .fetch_optional(&state.pool)
    .await?;
    let Some((id, name, role)) = row else {
        return Ok(None);
    };
    if !crate::browser_sessions::permits_actor(&state.pool, state.scim.as_deref(), id).await? {
        return Ok(None);
    }
    Ok(Some(actor_from_row(id, &name, &role)?))
}

pub fn actor_from_row(id: i64, name: &str, role: &str) -> Result<Actor, ApiError> {
    let role = match role {
        "reader" => Role::Reader,
        "editor" => Role::Editor,
        "publisher" => Role::Publisher,
        "administrator" => Role::Administrator,
        _ => return Err(ApiError::Forbidden("Unknown actor role".into())),
    };
    Ok(Actor {
        id: Some(id),
        name: format!("{id}:{name}"),
        role,
    })
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewActor {
    name: String,
    kind: String,
    role: Role,
}
pub async fn create(
    State(s): State<Arc<AppState>>,
    Extension(a): Extension<Actor>,
    Json(req): Json<NewActor>,
) -> ApiResult<Value> {
    a.administer()?;
    if req.name.trim().is_empty()
        || req.name.len() > 128
        || !matches!(req.kind.as_str(), "human" | "agent")
        || req.role == Role::Writer
    {
        return Err(ApiError::UnprocessableEntity(
            "Provide a name, human/agent kind, and reader/editor/publisher/administrator role"
                .into(),
        ));
    }
    let token = format!("costtorch_{}", random_token());
    let role = req.role.enterprise_name();
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO platform_actors(name,kind,role,credential_hash) VALUES($1,$2,$3,$4) RETURNING id",
    )
    .bind(req.name)
    .bind(req.kind)
    .bind(role)
    .bind(hash(&token))
    .fetch_one(&s.pool)
    .await?;
    Ok(success(json!({"id":id,"credential":token,"role":role})))
}
pub async fn list(
    State(s): State<Arc<AppState>>,
    Extension(a): Extension<Actor>,
) -> ApiResult<Vec<Value>> {
    a.administer()?;
    Ok(success(
        sqlx::query_scalar(
            "SELECT to_jsonb(a)-'credential_hash' FROM platform_actors a ORDER BY id",
        )
        .fetch_all(&s.pool)
        .await?,
    ))
}
pub async fn revoke(
    State(s): State<Arc<AppState>>,
    Extension(a): Extension<Actor>,
    Path(id): Path<i64>,
) -> ApiResult<Value> {
    a.administer()?;
    revoke_actor(&s.pool, id).await?;
    Ok(success(json!({"revoked":id})))
}

async fn revoke_actor(pool: &sqlx::PgPool, id: i64) -> Result<(), ApiError> {
    let mut transaction = pool.begin().await?;
    let _ = sqlx::query("UPDATE platform_actors SET revoked_at=now() WHERE id=$1")
        .bind(id)
        .execute(&mut *transaction)
        .await?;
    revoke_sessions(&mut transaction, id).await?;
    transaction.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Router,
        body::Body,
        http::{Request, StatusCode},
    };
    use http_body_util::BodyExt as _;
    use tower::ServiceExt as _;

    const SCIM_TOKEN: &str = "dedicated-provisioning-token-for-shared-tests";
    const USER_SCHEMA: &str = "urn:ietf:params:scim:schemas:core:2.0:User";

    async fn provisioned_scope(pool: &sqlx::PgPool) -> (Arc<crate::scim::Scim>, Router) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("scim.json");
        let config = json!({"public_url":"https://costtorch.example.test","connections":[{"id":"company","bindings":[{"protocol":"oidc","provider_id":"company-oidc","issuer":"https://id.example.test"},{"protocol":"saml","provider_id":"company-saml","issuer":"https://id.example.test"}],"token_hash":hash(SCIM_TOKEN),"default_role":"editor"}]});
        std::fs::write(&path, config.to_string()).unwrap();
        let scim = crate::scim::Scim::load(&path).unwrap();
        scim.reconcile(pool).await.unwrap();
        let mut state = (*AppState::with_access_policy(
            pool.clone(),
            AccessPolicy::authenticated(&"r".repeat(32), &"w".repeat(32)).unwrap(),
        ))
        .clone();
        state.scim = Some(scim.clone());
        let app = Router::new().nest("/scim/v2", crate::scim::router(Arc::new(state)));
        (scim, app)
    }

    async fn scim_request(
        app: Router,
        method: &str,
        path: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        let response = app
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(path)
                    .header(header::AUTHORIZATION, format!("Bearer {SCIM_TOKEN}"))
                    .header(header::CONTENT_TYPE, "application/scim+json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    fn identity(protocol: IdentityProtocol, subject: &str) -> SsoIdentity {
        SsoIdentity {
            protocol,
            provider_id: match protocol {
                IdentityProtocol::Oidc => "company-oidc",
                IdentityProtocol::Saml => "company-saml",
            }
            .into(),
            issuer: "https://id.example.test".into(),
            subject: subject.into(),
            role: Role::Reader,
            name: Some("same-email@example.test".into()),
        }
    }

    #[tokio::test]
    #[ignore = "requires PostgreSQL"]
    async fn verified_identity_resolution_preserves_exact_protocol_subject_scope() {
        let pool = costtorch_test_utils::setup_pool("shared_identity_scope").await;
        let mut transaction = pool.begin().await.unwrap();
        let first = resolve_sso_identity(
            &mut transaction,
            &identity(IdentityProtocol::Oidc, "Subject"),
            None,
        )
        .await
        .unwrap();
        let again = resolve_sso_identity(
            &mut transaction,
            &identity(IdentityProtocol::Oidc, "Subject"),
            None,
        )
        .await
        .unwrap();
        assert_eq!(first.actor_id, again.actor_id);
        assert_eq!(first.identity_id, again.identity_id);
        let other_protocol = resolve_sso_identity(
            &mut transaction,
            &identity(IdentityProtocol::Saml, "Subject"),
            None,
        )
        .await
        .unwrap();
        let other_case = resolve_sso_identity(
            &mut transaction,
            &identity(IdentityProtocol::Oidc, "subject"),
            None,
        )
        .await
        .unwrap();
        assert_ne!(
            first.actor_id, other_protocol.actor_id,
            "matching display names never link identities"
        );
        assert_ne!(
            first.actor_id, other_case.actor_id,
            "immutable subjects are case exact"
        );
        let actors: i64 = sqlx::query_scalar("SELECT count(*) FROM platform_actors")
            .fetch_one(&mut *transaction)
            .await
            .unwrap();
        assert_eq!(actors, 3);
        transaction.rollback().await.unwrap();
    }

    #[tokio::test]
    #[ignore = "requires PostgreSQL"]
    async fn disabled_provisioning_does_not_restore_managed_scope_or_actor_access() {
        let pool = costtorch_test_utils::setup_pool("shared_disabled_provisioning").await;
        let trusted = identity(IdentityProtocol::Oidc, "Assigned");
        let mut transaction = pool.begin().await.unwrap();
        let resolved = resolve_sso_identity(&mut transaction, &trusted, None)
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        let _ = sqlx::query("INSERT INTO scim_bindings(connection_id,protocol,provider_id,issuer,enabled,config_hash) VALUES('company','oidc',$1,$2,false,$3)")
            .bind(&trusted.provider_id).bind(&trusted.issuer).bind("a".repeat(64)).execute(&pool).await.unwrap();
        // Even an unrevoked actor without a SCIM User row remains in its managed scope.
        assert!(
            !crate::browser_sessions::permits_actor(&pool, None, resolved.actor_id)
                .await
                .unwrap()
        );
        for subject in ["Assigned", "NeverAssigned"] {
            let mut transaction = pool.begin().await.unwrap();
            assert!(
                resolve_sso_identity(
                    &mut transaction,
                    &identity(IdentityProtocol::Oidc, subject),
                    None
                )
                .await
                .is_err()
            );
            transaction.rollback().await.unwrap();
        }
        let actors: i64 = sqlx::query_scalar("SELECT count(*) FROM platform_actors")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(actors, 1, "disabling SCIM cannot restore JIT provisioning");
    }

    #[tokio::test]
    #[ignore = "requires PostgreSQL"]
    async fn concurrent_first_verified_login_and_scim_assignment_share_one_actor() {
        let pool = costtorch_test_utils::setup_pool("shared_login_assignment").await;
        let (scim, app) = provisioned_scope(&pool).await;
        let trusted = identity(IdentityProtocol::Oidc, "Subject");
        let login = async {
            let mut transaction = pool.begin().await.unwrap();
            let result = resolve_sso_identity(&mut transaction, &trusted, Some(&scim)).await;
            if result.is_ok() {
                transaction.commit().await.unwrap();
            } else {
                transaction.rollback().await.unwrap();
            }
            result.ok().map(|resolved| resolved.actor_id)
        };
        let provision = scim_request(
            app,
            "POST",
            "/scim/v2/company/Users",
            json!({"schemas":[USER_SCHEMA],"externalId":"Subject","userName":"employee"}),
        );
        let (login_actor, (status, resource)) =
            tokio::time::timeout(std::time::Duration::from_secs(10), async {
                tokio::join!(login, provision)
            })
            .await
            .unwrap();
        assert_eq!(status, StatusCode::CREATED, "{resource}");
        let mut transaction = pool.begin().await.unwrap();
        let assigned = resolve_sso_identity(&mut transaction, &trusted, Some(&scim))
            .await
            .unwrap();
        assert!(login_actor.is_none_or(|actor| actor == assigned.actor_id));
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM platform_actors")
            .fetch_one(&mut *transaction)
            .await
            .unwrap();
        assert_eq!(count, 1);
        let identities: i64 =
            sqlx::query_scalar("SELECT count(*) FROM sso_identities WHERE actor_id=$1")
                .bind(assigned.actor_id)
                .fetch_one(&mut *transaction)
                .await
                .unwrap();
        assert_eq!(identities, 2, "only explicit provisioning joins protocols");
        transaction.rollback().await.unwrap();
    }

    #[tokio::test]
    #[ignore = "requires PostgreSQL"]
    async fn scim_offboarding_waits_for_inflight_login_and_deletes_its_new_session() {
        let pool = costtorch_test_utils::setup_pool("shared_login_offboarding").await;
        let (scim, app) = provisioned_scope(&pool).await;
        let (status, resource) = scim_request(
            app.clone(),
            "POST",
            "/scim/v2/company/Users",
            json!({"schemas":[USER_SCHEMA],"externalId":"Subject","userName":"employee"}),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let trusted = identity(IdentityProtocol::Oidc, "Subject");
        let mut transaction = pool.begin().await.unwrap();
        let resolved = resolve_sso_identity(&mut transaction, &trusted, Some(&scim))
            .await
            .unwrap();
        let login_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *transaction)
            .await
            .unwrap();
        let user_path = format!(
            "/scim/v2/company/Users/{}",
            resource["id"].as_str().unwrap()
        );
        let offboard = tokio::spawn(async move {
            scim_request(app, "PATCH", &user_path, json!({"schemas":["urn:ietf:params:scim:api:messages:2.0:PatchOp"],"Operations":[{"op":"replace","path":"active","value":false}]})).await
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let waiting: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE datname=current_database() AND $1=ANY(pg_blocking_pids(pid)))").bind(login_pid).fetch_one(&pool).await.unwrap();
                if waiting { break; }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        }).await.unwrap();
        let _ = sqlx::query("INSERT INTO sso_sessions(token_hash,actor_id,identity_id,provider_id,protocol,config_hash,assertion_id,expires_at) VALUES($1,$2,$3,'company-oidc','oidc',$4,'inflight-login',now()+interval '1 hour')")
            .bind(hash("inflight-session"))
            .bind(resolved.actor_id).bind(resolved.identity_id).bind("a".repeat(64)).execute(&mut *transaction).await.unwrap();
        transaction.commit().await.unwrap();
        let (status, resource) = offboard.await.unwrap();
        assert_eq!(status, StatusCode::OK, "{resource}");
        let sessions: i64 =
            sqlx::query_scalar("SELECT count(*) FROM sso_sessions WHERE actor_id=$1")
                .bind(resolved.actor_id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(sessions, 0);
        for protocol in [IdentityProtocol::Oidc, IdentityProtocol::Saml] {
            let mut transaction = pool.begin().await.unwrap();
            assert!(
                resolve_sso_identity(
                    &mut transaction,
                    &identity(protocol, "Subject"),
                    Some(&scim)
                )
                .await
                .is_err()
            );
            transaction.rollback().await.unwrap();
        }
    }
}
