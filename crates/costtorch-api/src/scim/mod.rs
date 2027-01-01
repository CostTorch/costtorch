//! SCIM 2.0 provisioning with exact provider identity bindings and revocation.
mod config;
mod error;
mod filter;
mod http;
mod protocol;
mod store;

use crate::{
    error::ApiError,
    identities::{IdentityProtocol, SsoIdentity},
};
pub use config::ConfigError;
use config::{Config, Connection};
pub use error::ScimError;
use sqlx::{PgPool, Postgres, Transaction};
use std::{path::Path, sync::Arc};

/// Independently authenticated operator-configured provisioning connections.
#[derive(Debug)]
pub struct Scim {
    config: Config,
    admission: Arc<tokio::sync::Semaphore>,
}
impl Scim {
    /// Load provisioning only when the operator sets `COSTTORCH_SCIM_CONFIG` to a file.
    ///
    /// # Errors
    /// Rejects malformed, ambiguous, or insecure connection configuration.
    pub fn from_environment() -> Result<Option<Arc<Self>>, ConfigError> {
        match std::env::var("COSTTORCH_SCIM_CONFIG") {
            Err(std::env::VarError::NotPresent) => Ok(None),
            Ok(path) if !path.is_empty() => Self::load(Path::new(&path)).map(Some),
            _ => Err(ConfigError::Environment),
        }
    }
    /// Load a strict SCIM configuration file without changing global environment.
    ///
    /// # Errors
    /// Rejects unreadable files or invalid provisioning scopes and credentials.
    pub fn load(path: &Path) -> Result<Arc<Self>, ConfigError> {
        Ok(Arc::new(Self {
            config: Config::load(path)?,
            admission: Arc::new(tokio::sync::Semaphore::new(4)),
        }))
    }
    /// Canonical operator-configured origin used by SCIM resource locations.
    pub fn origin(&self) -> String {
        self.config.public_url.origin().ascii_serialization()
    }
    fn location(&self, connection: &str, kind: protocol::ResourceKind, id: uuid::Uuid) -> String {
        format!(
            "{}/scim/v2/{}/{}s/{}",
            self.origin(),
            connection,
            match kind {
                protocol::ResourceKind::User => "User",
                protocol::ResourceKind::Group => "Group",
            },
            id
        )
    }
    /// Configured dedicated bearer hashes, for rejecting credential-domain reuse.
    pub fn token_hashes(&self) -> Vec<String> {
        self.config
            .connections
            .iter()
            .map(|connection| encode_hash(&connection.token_hash))
            .collect()
    }
    /// Explicitly configured login scopes; no email or username is a binding key.
    pub fn bindings(&self) -> Vec<(String, String, String)> {
        self.typed_bindings()
            .into_iter()
            .map(|(protocol, provider_id, issuer)| {
                (protocol.as_str().to_owned(), provider_id, issuer)
            })
            .collect()
    }
    /// Typed login scopes for internal cross-provider identity validation.
    pub(crate) fn typed_bindings(&self) -> Vec<(IdentityProtocol, String, String)> {
        self.config
            .connections
            .iter()
            .flat_map(|connection| {
                connection.bindings.iter().map(|binding| {
                    (
                        binding.protocol,
                        binding.provider_id.clone(),
                        binding.issuer.clone(),
                    )
                })
            })
            .collect()
    }
    fn connection_for(&self, identity: &SsoIdentity) -> Option<&Connection> {
        self.config.connections.iter().find(|connection| {
            connection.bindings.iter().any(|binding| {
                binding.protocol == identity.protocol
                    && binding.provider_id == identity.provider_id
                    && binding.issuer == identity.issuer
            })
        })
    }
    /// Whether durable provisioning ownership applies to an exact login scope.
    pub(crate) async fn binding_requires_provisioning(
        tx: &mut Transaction<'_, Postgres>,
        identity: &SsoIdentity,
    ) -> Result<bool, ApiError> {
        let exists: bool = sqlx::query_scalar("SELECT to_regclass('scim_bindings') IS NOT NULL")
            .fetch_one(&mut **tx)
            .await?;
        if !exists {
            return Ok(false);
        }
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM scim_bindings WHERE protocol=$1 AND provider_id=$2 AND issuer=$3)").bind(identity.protocol.as_str()).bind(&identity.provider_id).bind(&identity.issuer).fetch_one(&mut **tx).await.map_err(ApiError::from)
    }
    /// Whether actor credentials are governed by retained provisioning history.
    pub(crate) async fn actor_requires_provisioning(
        pool: &PgPool,
        actor_id: i64,
    ) -> Result<bool, ApiError> {
        let exists: bool = sqlx::query_scalar("SELECT to_regclass('scim_bindings') IS NOT NULL")
            .fetch_one(pool)
            .await?;
        if !exists {
            return Ok(false);
        }
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM scim_users WHERE actor_id=$1) OR EXISTS(SELECT 1 FROM sso_identities i JOIN scim_bindings b ON b.protocol=i.protocol AND b.provider_id=i.provider_id AND b.issuer=i.issuer WHERE i.actor_id=$1)").bind(actor_id).fetch_one(pool).await.map_err(ApiError::from)
    }
    /// Resolve an exact verified login while preserving SCIM provisioning authority.
    pub(crate) async fn resolve_login(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        identity: &SsoIdentity,
    ) -> Result<Option<i64>, ApiError> {
        let Some(connection) = self.connection_for(identity) else {
            let managed:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM scim_bindings WHERE protocol=$1 AND provider_id=$2 AND issuer=$3)").bind(identity.protocol.as_str()).bind(&identity.provider_id).bind(&identity.issuer).fetch_one(&mut **tx).await?;
            if managed {
                return Err(forbidden());
            }
            let owned:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM sso_identities i JOIN scim_users u ON u.actor_id=i.actor_id WHERE i.protocol=$1 AND i.provider_id=$2 AND i.issuer=$3 AND i.subject=$4)").bind(identity.protocol.as_str()).bind(&identity.provider_id).bind(&identity.issuer).bind(&identity.subject).fetch_one(&mut **tx).await?;
            if owned {
                return Err(forbidden());
            }
            return Ok(None);
        };
        store::validate_policy(&mut **tx, connection, &self.policy_hash(connection))
            .await
            .map_err(|_| forbidden())?;
        let user:Option<(i64,bool)>=sqlx::query_as("SELECT actor_id,active FROM scim_users WHERE connection_id=$1 AND external_id=$2 AND deleted_at IS NULL AND NOT configuration_suspended FOR UPDATE").bind(&connection.id).bind(&identity.subject).fetch_optional(&mut **tx).await?;
        let Some((actor_id, true)) = user else {
            return Err(forbidden());
        };
        let allowed: bool = sqlx::query_scalar(
            "SELECT revoked_at IS NULL FROM platform_actors WHERE id=$1 FOR UPDATE",
        )
        .bind(actor_id)
        .fetch_one(&mut **tx)
        .await?;
        if !allowed {
            return Err(forbidden());
        }
        Ok(Some(actor_id))
    }
    /// Enforce current provisioning ownership for an actor API credential.
    pub(crate) async fn authorize_actor(
        &self,
        pool: &PgPool,
        actor_id: i64,
    ) -> Result<bool, ApiError> {
        let owner:Option<(String,bool,bool)>=sqlx::query_as("SELECT connection_id,active AND NOT configuration_suspended,deleted_at IS NOT NULL FROM scim_users WHERE actor_id=$1 ORDER BY (deleted_at IS NULL) DESC,id DESC LIMIT 1").bind(actor_id).fetch_optional(pool).await?;
        let Some((id, true, false)) = owner else {
            return if owner.is_none() {
                Ok(!Self::actor_requires_provisioning(pool, actor_id).await?)
            } else {
                Ok(false)
            };
        };
        let Some(connection) = self
            .config
            .connections
            .iter()
            .find(|connection| connection.id == id)
        else {
            return Ok(false);
        };
        if store::validate_policy(pool, connection, &self.policy_hash(connection))
            .await
            .is_err()
        {
            return Ok(false);
        }
        for binding in &connection.bindings {
            let exists:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM sso_identities i JOIN scim_users u ON u.actor_id=i.actor_id WHERE i.actor_id=$1 AND i.protocol=$2 AND i.provider_id=$3 AND i.issuer=$4 AND i.subject=u.external_id AND u.deleted_at IS NULL AND u.active)").bind(actor_id).bind(binding.protocol.as_str()).bind(&binding.provider_id).bind(&binding.issuer).fetch_one(pool).await?;
            if !exists {
                return Ok(false);
            }
        }
        Ok(true)
    }
    /// Enforce current provisioning scope for a verified browser identity.
    pub(crate) async fn authorize_identity(
        &self,
        pool: &PgPool,
        actor_id: i64,
        identity: &SsoIdentity,
    ) -> Result<bool, ApiError> {
        let owner:Option<(String,bool,bool,String)>=sqlx::query_as("SELECT connection_id,active AND NOT configuration_suspended,deleted_at IS NOT NULL,external_id FROM scim_users WHERE actor_id=$1 ORDER BY (deleted_at IS NULL) DESC,id DESC LIMIT 1").bind(actor_id).fetch_optional(pool).await?;
        match (owner, self.connection_for(identity)) {
            (None, None) => {
                let managed:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM scim_bindings WHERE protocol=$1 AND provider_id=$2 AND issuer=$3)").bind(identity.protocol.as_str()).bind(&identity.provider_id).bind(&identity.issuer).fetch_one(pool).await?;
                Ok(!managed)
            }
            (Some((id, true, false, subject)), Some(connection)) => {
                if id != connection.id || subject != identity.subject {
                    return Ok(false);
                }
                Ok(
                    store::validate_policy(pool, connection, &self.policy_hash(connection))
                        .await
                        .is_ok(),
                )
            }
            _ => Ok(false),
        }
    }
    /// Physically suspend managed actors when provisioning configuration is disabled.
    ///
    /// # Errors
    /// Returns a storage failure without weakening recorded revocation authority.
    pub async fn reconcile_disabled(pool: &PgPool) -> Result<(), ApiError> {
        let exists: bool = sqlx::query_scalar("SELECT to_regclass('scim_users') IS NOT NULL")
            .fetch_one(pool)
            .await?;
        if !exists {
            return Ok(());
        }
        Self::reconcile_policy(pool, None).await
    }
    /// Reconcile durable provisioning policy before accepting startup requests.
    ///
    /// # Errors
    /// Rejects credential-domain collisions, scope reassignment, or storage failures.
    pub async fn reconcile(&self, pool: &PgPool) -> Result<(), ApiError> {
        let collision: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM platform_actors WHERE credential_hash=ANY($1))",
        )
        .bind(self.token_hashes())
        .fetch_one(pool)
        .await?;
        if collision {
            return Err(ApiError::Forbidden(
                "SCIM credentials must be separate from actor API credentials".into(),
            ));
        }
        Self::reconcile_policy(pool, Some(self)).await
    }
    async fn reconcile_policy(pool: &PgPool, scim: Option<&Self>) -> Result<(), ApiError> {
        let mut tx = pool.begin().await?;
        store::reconcile_policy(&mut tx, scim).await.map_err(|_| {
            ApiError::InternalServerError("SCIM policy reconciliation failed".into())
        })?;
        tx.commit().await?;
        Ok(())
    }
    fn policy_hash(&self, connection: &Connection) -> String {
        let mut bindings = connection
            .bindings
            .iter()
            .map(|binding| {
                (
                    binding.protocol.as_str(),
                    binding.provider_id.as_str(),
                    binding.issuer.as_str(),
                )
            })
            .collect::<Vec<_>>();
        bindings.sort_unstable();
        crate::browser_sessions::hash(&serde_json::json!({"origin":self.origin(),"connection":connection.id,"bindings":bindings,"credential":encode_hash(&connection.token_hash),"default_role":connection.default_role,"groups":connection.group_role_mappings,"group_ids":connection.group_id_role_mappings}).to_string())
    }
}
fn forbidden() -> ApiError {
    ApiError::Forbidden("This enterprise identity is not actively provisioned".into())
}

/// Build the dedicated SCIM API without ordinary API key or cookie authentication.
pub fn router(state: Arc<crate::AppState>) -> axum::Router {
    http::router(state)
}

fn encode_hash(hash: &[u8; 32]) -> String {
    use std::fmt::Write;
    let mut encoded = String::with_capacity(64);
    for byte in hash {
        let _ = write!(&mut encoded, "{byte:02x}");
    }
    encoded
}
