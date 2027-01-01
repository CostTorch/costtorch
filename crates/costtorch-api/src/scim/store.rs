//! Transactional provisioning state and authorization changes.
use super::{
    Scim,
    config::Connection,
    error::ScimError,
    protocol::{GROUP_SCHEMA, GroupInput, ResourceKind, USER_SCHEMA, UserInput},
};
use crate::{
    browser_sessions::{hash, random_token},
    identities::revoke_sessions,
    security::Role,
};
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{Value, json};
use sqlx::{FromRow, PgExecutor, Postgres, Transaction};
use std::collections::BTreeSet;
use uuid::Uuid;

#[derive(Debug, FromRow)]
pub(super) struct UserRow {
    pub(super) id: i64,
    pub(super) public_id: Uuid,
    pub(super) connection_id: String,
    pub(super) external_id: String,
    pub(super) user_name: String,
    pub(super) actor_id: i64,
    pub(super) active: bool,
    pub(super) configuration_suspended: bool,
    pub(super) profile: Value,
    pub(super) revocation_version: Option<i64>,
    pub(super) created_at: DateTime<Utc>,
    pub(super) updated_at: DateTime<Utc>,
}
impl UserRow {
    pub(super) fn attributes(&self) -> Value {
        let mut value = self.profile.clone();
        value["schemas"] = json!([USER_SCHEMA]);
        value["externalId"] = json!(self.external_id);
        value["userName"] = json!(self.user_name);
        value["active"] = json!(self.active);
        value
    }
}

#[derive(Debug, FromRow)]
pub(super) struct GroupRow {
    pub(super) id: i64,
    pub(super) public_id: Uuid,
    pub(super) external_id: Option<String>,
    pub(super) display_name: String,
    pub(super) created_at: DateTime<Utc>,
    pub(super) updated_at: DateTime<Utc>,
}

pub(super) async fn user(
    executor: impl PgExecutor<'_>,
    connection: &str,
    id: Uuid,
) -> Result<UserRow, ScimError> {
    sqlx::query_as(
        "SELECT * FROM scim_users WHERE connection_id=$1 AND public_id=$2 AND deleted_at IS NULL",
    )
    .bind(connection)
    .bind(id)
    .fetch_optional(executor)
    .await?
    .ok_or_else(ScimError::not_found)
}
pub(super) async fn group(
    executor: impl PgExecutor<'_>,
    connection: &str,
    id: Uuid,
) -> Result<GroupRow, ScimError> {
    sqlx::query_as(
        "SELECT * FROM scim_groups WHERE connection_id=$1 AND public_id=$2 AND deleted_at IS NULL",
    )
    .bind(connection)
    .bind(id)
    .fetch_optional(executor)
    .await?
    .ok_or_else(ScimError::not_found)
}
pub(super) async fn user_document(
    scim: &Scim,
    executor: impl PgExecutor<'_>,
    user: &UserRow,
) -> Result<Value, ScimError> {
    let groups:Vec<(Uuid,String)>=sqlx::query_as("SELECT g.public_id,g.display_name FROM scim_group_members m JOIN scim_groups g ON g.id=m.group_id WHERE m.user_id=$1 AND g.deleted_at IS NULL ORDER BY g.id").bind(user.id).fetch_all(executor).await?;
    Ok(render_user(scim, user, groups))
}
fn render_user(scim: &Scim, user: &UserRow, groups: Vec<(Uuid, String)>) -> Value {
    let mut value = user.attributes();
    value["id"] = json!(user.public_id);
    value["groups"]=json!(groups.into_iter().map(|(id,name)|json!({"value":id,"display":name,"$ref":scim.location(&user.connection_id,ResourceKind::Group,id)})).collect::<Vec<_>>());
    value["meta"] = json!({"resourceType":"User","created":user.created_at.to_rfc3339_opts(SecondsFormat::Micros,true),"lastModified":user.updated_at.to_rfc3339_opts(SecondsFormat::Micros,true),"location":scim.location(&user.connection_id,ResourceKind::User,user.public_id)});
    value
}
pub(super) async fn group_document(
    scim: &Scim,
    executor: impl PgExecutor<'_>,
    connection: &str,
    group: &GroupRow,
) -> Result<Value, ScimError> {
    let members:Vec<(Uuid,String)>=sqlx::query_as("SELECT u.public_id,u.user_name FROM scim_group_members m JOIN scim_users u ON u.id=m.user_id WHERE m.group_id=$1 AND u.deleted_at IS NULL ORDER BY u.id").bind(group.id).fetch_all(executor).await?;
    Ok(render_group(scim, connection, group, members))
}
fn render_group(
    scim: &Scim,
    connection: &str,
    group: &GroupRow,
    members: Vec<(Uuid, String)>,
) -> Value {
    let mut value = json!({"schemas":[GROUP_SCHEMA],"id":group.public_id,"displayName":group.display_name,"members":members.into_iter().map(|(id,name)|json!({"value":id,"display":name,"type":"User","$ref":scim.location(connection,ResourceKind::User,id)})).collect::<Vec<_>>(),"meta":{"resourceType":"Group","created":group.created_at.to_rfc3339_opts(SecondsFormat::Micros,true),"lastModified":group.updated_at.to_rfc3339_opts(SecondsFormat::Micros,true),"location":scim.location(connection,ResourceKind::Group,group.public_id)}});
    if let Some(external_id) = &group.external_id {
        value["externalId"] = json!(external_id);
    }
    value
}
pub(super) async fn document_transaction(
    scim: &Scim,
    tx: &mut Transaction<'_, Postgres>,
    connection: &str,
    kind: ResourceKind,
    id: Uuid,
) -> Result<Value, ScimError> {
    match kind {
        ResourceKind::User => {
            let user = user(&mut **tx, connection, id).await?;
            user_document(scim, &mut **tx, &user).await
        }
        ResourceKind::Group => {
            let group = group(&mut **tx, connection, id).await?;
            group_document(scim, &mut **tx, connection, &group).await
        }
    }
}
pub(super) async fn connection_lock(
    tx: &mut Transaction<'_, Postgres>,
    connection: &str,
) -> Result<(), ScimError> {
    let _ = sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
        .bind(format!("costtorch-scim-connection:{connection}"))
        .execute(&mut **tx)
        .await?;
    Ok(())
}
async fn identity_locks(
    tx: &mut Transaction<'_, Postgres>,
    connection: Option<&Connection>,
    subjects: &[(String, Option<i64>)],
) -> Result<(), ScimError> {
    let mut keys = BTreeSet::new();
    for (subject, actor) in subjects {
        if let Some(connection) = connection {
            for binding in &connection.bindings {
                let _ =
                    keys.insert(json!([binding.provider_id, binding.issuer, subject]).to_string());
            }
        }
        if let Some(actor) = actor {
            let identities: Vec<(String, String, String)> = sqlx::query_as(
                "SELECT provider_id,issuer,subject FROM sso_identities WHERE actor_id=$1",
            )
            .bind(actor)
            .fetch_all(&mut **tx)
            .await?;
            for (provider, issuer, subject) in identities {
                let _ = keys.insert(json!([provider, issuer, subject]).to_string());
            }
        }
    }
    advisory_locks(tx, keys).await
}

async fn advisory_locks(
    tx: &mut Transaction<'_, Postgres>,
    keys: BTreeSet<String>,
) -> Result<(), ScimError> {
    for key in keys {
        let _ = sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
            .bind(key)
            .execute(&mut **tx)
            .await?;
    }
    Ok(())
}
async fn link_bindings(
    tx: &mut Transaction<'_, Postgres>,
    connection: &Connection,
    subject: &str,
    actor: i64,
) -> Result<(), ScimError> {
    for binding in &connection.bindings {
        let existing:Option<(i64,String)>=sqlx::query_as("SELECT actor_id,protocol FROM sso_identities WHERE provider_id=$1 AND issuer=$2 AND subject=$3").bind(&binding.provider_id).bind(&binding.issuer).bind(subject).fetch_optional(&mut **tx).await?;
        if let Some((id, protocol)) = existing {
            if id != actor || protocol != binding.protocol.as_str() {
                return Err(ScimError::conflict());
            }
        } else {
            let _=sqlx::query("INSERT INTO sso_identities(protocol,provider_id,issuer,subject,actor_id) VALUES($1,$2,$3,$4,$5)").bind(binding.protocol.as_str()).bind(&binding.provider_id).bind(&binding.issuer).bind(subject).bind(actor).execute(&mut **tx).await?;
        }
    }
    Ok(())
}
async fn activation(
    tx: &mut Transaction<'_, Postgres>,
    actor: i64,
    active: bool,
    owned_version: Option<i64>,
) -> Result<Option<i64>, ScimError> {
    let (revoked,version):(bool,i64)=sqlx::query_as("SELECT revoked_at IS NOT NULL,revocation_version FROM platform_actors WHERE id=$1 FOR UPDATE").bind(actor).fetch_one(&mut **tx).await?;
    if active {
        if revoked {
            if owned_version != Some(version) {
                return Err(ScimError::new(
                    axum::http::StatusCode::CONFLICT,
                    None,
                    "An administrator revoked this actor; provisioning cannot reactivate it",
                ));
            }
            let _ = sqlx::query("UPDATE platform_actors SET revoked_at=NULL WHERE id=$1")
                .bind(actor)
                .execute(&mut **tx)
                .await?;
        }
        Ok(None)
    } else {
        revoke_sessions(tx, actor).await?;
        if revoked {
            Ok(owned_version.filter(|owned| *owned == version))
        } else {
            let version:i64=sqlx::query_scalar("UPDATE platform_actors SET revoked_at=now() WHERE id=$1 RETURNING revocation_version").bind(actor).fetch_one(&mut **tx).await?;
            Ok(Some(version))
        }
    }
}
pub(super) async fn create_user(
    tx: &mut Transaction<'_, Postgres>,
    connection: &Connection,
    input: UserInput,
) -> Result<Uuid, ScimError> {
    connection_lock(tx, &connection.id).await?;
    let old:Option<(i64,i64,Option<i64>,bool)>=sqlx::query_as("SELECT id,actor_id,revocation_version,deleted_at IS NOT NULL FROM scim_users WHERE connection_id=$1 AND external_id=$2 ORDER BY id DESC LIMIT 1").bind(&connection.id).bind(&input.external_id).fetch_optional(&mut **tx).await?;
    identity_locks(
        tx,
        Some(connection),
        &[(input.external_id.clone(), old.as_ref().map(|row| row.1))],
    )
    .await?;
    if old.as_ref().is_some_and(|row| !row.3) {
        return Err(ScimError::conflict());
    }
    if let Some(row) = &old {
        let _ = sqlx::query("SELECT id FROM scim_users WHERE id=$1 FOR UPDATE")
            .bind(row.0)
            .fetch_one(&mut **tx)
            .await?;
    }
    let mut actors = BTreeSet::new();
    if let Some(row) = &old {
        let _ = actors.insert(row.1);
    }
    for binding in &connection.bindings {
        let actor:Option<i64>=sqlx::query_scalar("SELECT actor_id FROM sso_identities WHERE protocol=$1 AND provider_id=$2 AND issuer=$3 AND subject=$4").bind(binding.protocol.as_str()).bind(&binding.provider_id).bind(&binding.issuer).bind(&input.external_id).fetch_optional(&mut **tx).await?;
        if let Some(actor) = actor {
            let _ = actors.insert(actor);
        }
    }
    if actors.len() > 1 {
        return Err(ScimError::conflict());
    }
    let actor = if let Some(actor) = actors.first() {
        *actor
    } else {
        sqlx::query_scalar("INSERT INTO platform_actors(name,kind,role,credential_hash) VALUES($1,'human',$2,$3) RETURNING id").bind(actor_name(connection,&input.user_name)).bind(connection.default_role.enterprise_name()).bind(hash(&random_token())).fetch_one(&mut **tx).await?
    };
    let human: bool =
        sqlx::query_scalar("SELECT kind='human' FROM platform_actors WHERE id=$1 FOR UPDATE")
            .bind(actor)
            .fetch_one(&mut **tx)
            .await?;
    if !human {
        return Err(ScimError::conflict());
    }
    if !binding_history_valid(tx, connection, actor, &input.external_id).await? {
        return Err(ScimError::new(
            axum::http::StatusCode::CONFLICT,
            None,
            "Restore the complete provisioning identity binding configuration",
        ));
    }
    let owned = match old {
        Some(row) => row.2,
        None => sqlx::query_scalar::<_, Option<i64>>(
            "SELECT revocation_version FROM scim_actor_quarantines WHERE actor_id=$1",
        )
        .bind(actor)
        .fetch_optional(&mut **tx)
        .await?
        .flatten(),
    };
    let version = activation(tx, actor, input.active, owned).await?;
    let id = Uuid::new_v4();
    let _=sqlx::query("INSERT INTO scim_users(public_id,connection_id,external_id,user_name,user_name_key,actor_id,active,effective_role,profile,revocation_version) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)").bind(id).bind(&connection.id).bind(&input.external_id).bind(&input.user_name).bind(input.user_name_key).bind(actor).bind(input.active).bind(connection.default_role.enterprise_name()).bind(input.profile).bind(version).execute(&mut **tx).await?;
    link_bindings(tx, connection, &input.external_id, actor).await?;
    let _ = sqlx::query("UPDATE platform_actors SET name=$1,role=$2 WHERE id=$3")
        .bind(actor_name(connection, &input.user_name))
        .bind(connection.default_role.enterprise_name())
        .bind(actor)
        .execute(&mut **tx)
        .await?;
    revoke_sessions(tx, actor).await?;
    let _ = sqlx::query("DELETE FROM scim_actor_quarantines WHERE actor_id=$1")
        .bind(actor)
        .execute(&mut **tx)
        .await?;
    Ok(id)
}
fn actor_name(connection: &Connection, name: &str) -> String {
    format!(
        "{}:{}",
        connection.id,
        name.chars()
            .take(127 - connection.id.len())
            .collect::<String>()
    )
}
pub(super) async fn lock_user(
    tx: &mut Transaction<'_, Postgres>,
    connection: &Connection,
    id: Uuid,
) -> Result<UserRow, ScimError> {
    connection_lock(tx, &connection.id).await?;
    let user = user(&mut **tx, &connection.id, id).await?;
    identity_locks(
        tx,
        Some(connection),
        &[(user.external_id.clone(), Some(user.actor_id))],
    )
    .await?;
    let user = sqlx::query_as("SELECT * FROM scim_users WHERE id=$1 FOR UPDATE")
        .bind(user.id)
        .fetch_one(&mut **tx)
        .await?;
    Ok(user)
}
pub(super) async fn update_user(
    tx: &mut Transaction<'_, Postgres>,
    connection: &Connection,
    user: UserRow,
    input: UserInput,
) -> Result<(), ScimError> {
    if input.external_id != user.external_id {
        return Err(ScimError::mutation());
    }
    if input.active && user.configuration_suspended {
        return Err(ScimError::new(
            axum::http::StatusCode::CONFLICT,
            None,
            "Restore the complete provisioning identity binding configuration",
        ));
    }
    let version = activation(tx, user.actor_id, input.active, user.revocation_version).await?;
    if user.user_name == input.user_name
        && user.active == input.active
        && user.profile == input.profile
    {
        return Ok(());
    }
    let name_changed = user.user_name != input.user_name;
    let _=sqlx::query("UPDATE scim_users SET user_name=$1,user_name_key=$2,active=$3,profile=$4,revocation_version=$5,updated_at=now() WHERE id=$6").bind(&input.user_name).bind(input.user_name_key).bind(input.active).bind(input.profile).bind(version).bind(user.id).execute(&mut **tx).await?;
    let _ = sqlx::query("UPDATE platform_actors SET name=$1 WHERE id=$2")
        .bind(actor_name(connection, &input.user_name))
        .bind(user.actor_id)
        .execute(&mut **tx)
        .await?;
    if name_changed {
        let _=sqlx::query("UPDATE scim_groups SET updated_at=now() WHERE id IN (SELECT group_id FROM scim_group_members WHERE user_id=$1)").bind(user.id).execute(&mut **tx).await?;
    }
    recompute_user(tx, connection, user.id).await?;
    Ok(())
}
pub(super) async fn delete_user(
    tx: &mut Transaction<'_, Postgres>,
    user: UserRow,
) -> Result<(), ScimError> {
    let version = activation(tx, user.actor_id, false, user.revocation_version).await?;
    let _=sqlx::query("UPDATE scim_groups SET updated_at=now() WHERE id IN (SELECT group_id FROM scim_group_members WHERE user_id=$1)").bind(user.id).execute(&mut **tx).await?;
    let _ = sqlx::query("DELETE FROM scim_group_members WHERE user_id=$1")
        .bind(user.id)
        .execute(&mut **tx)
        .await?;
    let _=sqlx::query("UPDATE scim_users SET active=false,deleted_at=now(),updated_at=now(),effective_role='reader',revocation_version=$1 WHERE id=$2").bind(version).bind(user.id).execute(&mut **tx).await?;
    Ok(())
}
pub(super) async fn recompute_user(
    tx: &mut Transaction<'_, Postgres>,
    connection: &Connection,
    user_id: i64,
) -> Result<(), ScimError> {
    let (actor, old, active): (i64, String, bool) = sqlx::query_as(
        "SELECT actor_id,effective_role,active FROM scim_users WHERE id=$1 FOR UPDATE",
    )
    .bind(user_id)
    .fetch_one(&mut **tx)
    .await?;
    let groups:Vec<(Uuid,Option<String>)>=sqlx::query_as("SELECT g.public_id,g.external_id FROM scim_group_members m JOIN scim_groups g ON g.id=m.group_id WHERE m.user_id=$1 AND g.deleted_at IS NULL").bind(user_id).fetch_all(&mut **tx).await?;
    let mut role = connection.default_role;
    for (id, external) in groups {
        for candidate in external
            .as_ref()
            .and_then(|external| connection.group_role_mappings.get(external))
            .into_iter()
            .chain(connection.group_id_role_mappings.get(&id))
        {
            if candidate.rank() > role.rank() {
                role = *candidate;
            }
        }
    }
    if !active {
        role = Role::Reader;
    }
    let role = role.enterprise_name();
    let _=sqlx::query("UPDATE scim_users SET effective_role=$1,updated_at=CASE WHEN effective_role<>$1 THEN now() ELSE updated_at END WHERE id=$2").bind(role).bind(user_id).execute(&mut **tx).await?;
    let _ = sqlx::query("UPDATE platform_actors SET role=$1 WHERE id=$2")
        .bind(role)
        .bind(actor)
        .execute(&mut **tx)
        .await?;
    if old != role {
        revoke_sessions(tx, actor).await?;
    }
    Ok(())
}
// Both callers select users in id order. Always lock users before their actors.
async fn lock_users_and_actors(
    tx: &mut Transaction<'_, Postgres>,
    users: &[UserRow],
) -> Result<(), ScimError> {
    for user in users {
        let _ = sqlx::query("SELECT id FROM scim_users WHERE id=$1 FOR UPDATE")
            .bind(user.id)
            .fetch_one(&mut **tx)
            .await?;
    }
    let mut actors = users.iter().map(|user| user.actor_id).collect::<Vec<_>>();
    actors.sort_unstable();
    actors.dedup();
    for actor in actors {
        let _ = sqlx::query("SELECT id FROM platform_actors WHERE id=$1 FOR UPDATE")
            .bind(actor)
            .fetch_one(&mut **tx)
            .await?;
    }
    Ok(())
}

async fn group_users(
    tx: &mut Transaction<'_, Postgres>,
    connection: &Connection,
    group: Option<i64>,
    incoming: &[Uuid],
) -> Result<Vec<UserRow>, ScimError> {
    let users:Vec<UserRow>=sqlx::query_as("SELECT * FROM scim_users WHERE connection_id=$1 AND deleted_at IS NULL AND (public_id=ANY($2) OR id IN (SELECT user_id FROM scim_group_members WHERE group_id=$3)) ORDER BY id").bind(&connection.id).bind(incoming).bind(group).fetch_all(&mut **tx).await?;
    if incoming
        .iter()
        .any(|id| !users.iter().any(|user| user.public_id == *id))
    {
        return Err(ScimError::invalid(
            "Every member must be a live User in this provisioning connection",
        ));
    }
    identity_locks(
        tx,
        Some(connection),
        &users
            .iter()
            .map(|user| (user.external_id.clone(), Some(user.actor_id)))
            .collect::<Vec<_>>(),
    )
    .await?;
    lock_users_and_actors(tx, &users).await?;
    Ok(users)
}
pub(super) async fn mutate_group(
    tx: &mut Transaction<'_, Postgres>,
    connection: &Connection,
    id: Option<Uuid>,
    input: Option<GroupInput>,
) -> Result<Uuid, ScimError> {
    connection_lock(tx, &connection.id).await?;
    let prior: Option<GroupRow> = if let Some(id) = id {
        Some(group(&mut **tx, &connection.id, id).await?)
    } else {
        None
    };
    if let (Some(prior), Some(input)) = (&prior, &input) {
        if prior.external_id.is_some() && prior.external_id != input.external_id {
            return Err(ScimError::mutation());
        }
        let mut members:Vec<Uuid>=sqlx::query_scalar("SELECT u.public_id FROM scim_group_members m JOIN scim_users u ON u.id=m.user_id WHERE m.group_id=$1 AND u.deleted_at IS NULL").bind(prior.id).fetch_all(&mut **tx).await?;
        members.sort_unstable();
        if prior.display_name == input.display_name
            && prior.external_id == input.external_id
            && members == input.members
        {
            return Ok(prior.public_id);
        }
    }
    let users = group_users(
        tx,
        connection,
        prior.as_ref().map(|group| group.id),
        input.as_ref().map_or(&[], |input| input.members.as_slice()),
    )
    .await?;
    let id = prior
        .as_ref()
        .map_or_else(Uuid::new_v4, |group| group.public_id);
    let group_id=match (&prior,&input) {
        (None,Some(input))=>sqlx::query_scalar("INSERT INTO scim_groups(public_id,connection_id,external_id,display_name,display_name_key) VALUES($1,$2,$3,$4,$5) RETURNING id").bind(id).bind(&connection.id).bind(&input.external_id).bind(&input.display_name).bind(&input.display_name_key).fetch_one(&mut **tx).await?,
        (Some(group),Some(input))=>{let _=sqlx::query("UPDATE scim_groups SET display_name=$1,display_name_key=$2,external_id=$4,updated_at=now() WHERE id=$3").bind(&input.display_name).bind(&input.display_name_key).bind(group.id).bind(&input.external_id).execute(&mut **tx).await?;group.id},
        (Some(group),None)=>{let _=sqlx::query("UPDATE scim_groups SET deleted_at=now(),updated_at=now() WHERE id=$1").bind(group.id).execute(&mut **tx).await?;group.id},
        (None,None)=>return Err(ScimError::not_found()),
    };
    let _ = sqlx::query("DELETE FROM scim_group_members WHERE group_id=$1")
        .bind(group_id)
        .execute(&mut **tx)
        .await?;
    if let Some(input) = input {
        for id in input.members {
            let Some(user) = users.iter().find(|user| user.public_id == id) else {
                return Err(ScimError::invalid("Invalid group member"));
            };
            let _ = sqlx::query(
                "INSERT INTO scim_group_members(connection_id,group_id,user_id) VALUES($1,$2,$3)",
            )
            .bind(&connection.id)
            .bind(group_id)
            .bind(user.id)
            .execute(&mut **tx)
            .await?;
        }
    }
    for user in users {
        let _ = sqlx::query("UPDATE scim_users SET updated_at=now() WHERE id=$1")
            .bind(user.id)
            .execute(&mut **tx)
            .await?;
        recompute_user(tx, connection, user.id).await?;
    }
    Ok(id)
}
async fn connection_users(
    tx: &mut Transaction<'_, Postgres>,
    connection: &str,
) -> Result<Vec<UserRow>, ScimError> {
    connection_lock(tx, connection).await?;
    let users: Vec<UserRow> = sqlx::query_as(
        "SELECT * FROM scim_users WHERE connection_id=$1 AND deleted_at IS NULL ORDER BY id",
    )
    .bind(connection)
    .fetch_all(&mut **tx)
    .await?;
    // Policy reconciliation acquired every known identity and configured user key
    // before the scope locks. Do not discover and re-acquire late keys here.
    // Actor locks safely include late commits without acquiring fresh identity keys.
    lock_users_and_actors(tx, &users).await?;
    Ok(users)
}

pub(super) async fn reconcile_connection(
    tx: &mut Transaction<'_, Postgres>,
    connection: &Connection,
) -> Result<(), ScimError> {
    for user in connection_users(tx, &connection.id).await? {
        if !binding_history_valid(tx, connection, user.actor_id, &user.external_id).await? {
            quarantine_user(tx, &user).await?;
            continue;
        }
        link_bindings(tx, connection, &user.external_id, user.actor_id).await?;
        restore_configuration(tx, &user).await?;
        recompute_user(tx, connection, user.id).await?;
    }
    Ok(())
}

async fn binding_history_valid(
    tx: &mut Transaction<'_, Postgres>,
    connection: &Connection,
    actor: i64,
    subject: &str,
) -> Result<bool, ScimError> {
    let bindings: Vec<(String, String, String, String)> = sqlx::query_as(
        "SELECT protocol,provider_id,issuer,subject FROM sso_identities WHERE actor_id=$1",
    )
    .bind(actor)
    .fetch_all(&mut **tx)
    .await?;
    Ok(bindings
        .iter()
        .all(|(protocol, provider, issuer, prior_subject)| {
            prior_subject == subject
                && connection.bindings.iter().any(|binding| {
                    binding.protocol.as_str() == protocol
                        && binding.provider_id == *provider
                        && binding.issuer == *issuer
                })
        }))
}
async fn quarantine_user(
    tx: &mut Transaction<'_, Postgres>,
    user: &UserRow,
) -> Result<(), ScimError> {
    let version = activation(tx, user.actor_id, false, user.revocation_version).await?;
    let _=sqlx::query("UPDATE scim_users SET configuration_suspended=true,revocation_version=$1,updated_at=CASE WHEN configuration_suspended THEN updated_at ELSE now() END WHERE id=$2").bind(version).bind(user.id).execute(&mut **tx).await?;
    Ok(())
}
async fn restore_configuration(
    tx: &mut Transaction<'_, Postgres>,
    user: &UserRow,
) -> Result<(), ScimError> {
    if !user.configuration_suspended {
        return Ok(());
    }
    let (revoked,version):(bool,i64)=sqlx::query_as("SELECT revoked_at IS NOT NULL,revocation_version FROM platform_actors WHERE id=$1 FOR UPDATE").bind(user.actor_id).fetch_one(&mut **tx).await?;
    let mut owned = user.revocation_version.filter(|owned| *owned == version);
    if user.active && revoked && owned.is_some() {
        let _ = sqlx::query("UPDATE platform_actors SET revoked_at=NULL WHERE id=$1")
            .bind(user.actor_id)
            .execute(&mut **tx)
            .await?;
        owned = None;
    }
    let _=sqlx::query("UPDATE scim_users SET configuration_suspended=false,revocation_version=$1,updated_at=now() WHERE id=$2").bind(owned).bind(user.id).execute(&mut **tx).await?;
    Ok(())
}
pub(super) async fn quarantine_connection(
    tx: &mut Transaction<'_, Postgres>,
    connection: &str,
) -> Result<(), ScimError> {
    for user in connection_users(tx, connection).await? {
        quarantine_user(tx, &user).await?;
    }
    Ok(())
}

#[derive(FromRow)]
struct StoredBinding {
    connection_id: String,
    protocol: String,
    provider_id: String,
    issuer: String,
    enabled: bool,
    config_hash: String,
}
fn policy_matches(rows: &[StoredBinding], connection: &Connection, hash: &str) -> bool {
    rows.len() == connection.bindings.len()
        && rows.iter().all(|row| {
            row.enabled
                && row.config_hash == hash
                && connection.bindings.iter().any(|binding| {
                    binding.protocol.as_str() == row.protocol
                        && binding.provider_id == row.provider_id
                        && binding.issuer == row.issuer
                })
        })
}
pub(super) async fn validate_policy(
    executor: impl PgExecutor<'_>,
    connection: &Connection,
    hash: &str,
) -> Result<(), ScimError> {
    let rows: Vec<StoredBinding> =
        sqlx::query_as("SELECT * FROM scim_bindings WHERE connection_id=$1 AND enabled")
            .bind(&connection.id)
            .fetch_all(executor)
            .await?;
    if !policy_matches(&rows, connection, hash) {
        return Err(ScimError::unauthorized());
    }
    Ok(())
}
pub(super) async fn reconcile_policy(
    tx: &mut Transaction<'_, Postgres>,
    scim: Option<&Scim>,
) -> Result<(), ScimError> {
    let _ =
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('costtorch-scim-policy',0))")
            .execute(&mut **tx)
            .await?;
    let stored: Vec<StoredBinding> = sqlx::query_as(
        "SELECT * FROM scim_bindings ORDER BY connection_id,protocol,provider_id,issuer",
    )
    .fetch_all(&mut **tx)
    .await?;
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT connection_id FROM scim_users WHERE deleted_at IS NULL",
    )
    .fetch_all(&mut **tx)
    .await?;
    let mut connections = ids.into_iter().collect::<BTreeSet<_>>();
    for binding in &stored {
        let _ = connections.insert(binding.connection_id.clone());
    }
    if let Some(scim) = scim {
        for connection in &scim.config.connections {
            let _ = connections.insert(connection.id.clone());
        }
    }
    for connection in &connections {
        connection_lock(tx, connection).await?;
    }
    let users: Vec<UserRow> =
        sqlx::query_as("SELECT * FROM scim_users WHERE deleted_at IS NULL ORDER BY id")
            .fetch_all(&mut **tx)
            .await?;
    let known: Vec<(String, String, String)> =
        sqlx::query_as("SELECT provider_id,issuer,subject FROM sso_identities")
            .fetch_all(&mut **tx)
            .await?;
    let mut keys = known
        .into_iter()
        .map(|(provider, issuer, subject)| json!([provider, issuer, subject]).to_string())
        .collect::<BTreeSet<_>>();
    if let Some(scim) = scim {
        for user in &users {
            if let Some(connection) = scim
                .config
                .connections
                .iter()
                .find(|connection| connection.id == user.connection_id)
            {
                for binding in &connection.bindings {
                    let _ = keys.insert(
                        json!([binding.provider_id, binding.issuer, user.external_id]).to_string(),
                    );
                }
            }
        }
    }
    advisory_locks(tx, keys).await?;
    let mut scopes = stored
        .iter()
        .map(|binding| {
            format!(
                "focura-scim-binding:{}\n{}",
                binding.provider_id, binding.issuer
            )
        })
        .collect::<BTreeSet<_>>();
    if let Some(scim) = scim {
        for connection in &scim.config.connections {
            for binding in &connection.bindings {
                let _ = scopes.insert(format!(
                    "focura-scim-binding:{}\n{}",
                    binding.provider_id, binding.issuer
                ));
            }
        }
    }
    advisory_locks(tx, scopes).await?;
    let _ = sqlx::query("UPDATE scim_bindings SET enabled=false")
        .execute(&mut **tx)
        .await?;
    if let Some(scim) = scim {
        for connection in &scim.config.connections {
            for binding in &connection.bindings {
                let published:Option<i64>=sqlx::query_scalar("INSERT INTO scim_bindings(connection_id,protocol,provider_id,issuer,enabled,config_hash) VALUES($1,$2,$3,$4,true,$5) ON CONFLICT(protocol,provider_id,issuer) DO UPDATE SET enabled=true,config_hash=EXCLUDED.config_hash WHERE scim_bindings.connection_id=EXCLUDED.connection_id RETURNING id").bind(&connection.id).bind(binding.protocol.as_str()).bind(&binding.provider_id).bind(&binding.issuer).bind(scim.policy_hash(connection)).fetch_optional(&mut **tx).await?;
                if published.is_none() {
                    return Err(ScimError::conflict());
                }
            }
        }
    }
    // Scope locks publish policy against new identities. Never acquire newly
    // observed identity keys here: login takes identity before scope. The later
    // actor rescan observes prior commits and revocation locks serialize sessions.
    for connection in &connections {
        if let Some(config) = scim.and_then(|scim| {
            scim.config
                .connections
                .iter()
                .find(|candidate| candidate.id == *connection)
        }) {
            reconcile_connection(tx, config).await?;
        } else {
            quarantine_connection(tx, connection).await?;
        }
    }
    let bindings: Vec<StoredBinding> = sqlx::query_as("SELECT * FROM scim_bindings")
        .fetch_all(&mut **tx)
        .await?;
    let identities:Vec<(i64,String,String,String,String)>=sqlx::query_as("SELECT actor_id,protocol,provider_id,issuer,subject FROM sso_identities ORDER BY actor_id,id").fetch_all(&mut **tx).await?;
    let users: Vec<UserRow> = sqlx::query_as("SELECT * FROM scim_users WHERE deleted_at IS NULL")
        .fetch_all(&mut **tx)
        .await?;
    let mut quarantines = std::collections::BTreeMap::new();
    for (actor, protocol, provider, issuer, subject) in identities {
        if let Some(binding) = bindings.iter().find(|binding| {
            binding.protocol == protocol
                && binding.provider_id == provider
                && binding.issuer == issuer
        }) {
            let assigned = users.iter().any(|user| {
                user.actor_id == actor
                    && user.connection_id == binding.connection_id
                    && user.external_id == subject
                    && !user.configuration_suspended
            });
            if !binding.enabled || !assigned {
                let _ = quarantines.insert(
                    actor,
                    if binding.enabled {
                        "unassigned"
                    } else {
                        "configuration"
                    },
                );
            }
        }
    }
    for (actor, reason) in quarantines {
        if let Some(user) = users.iter().find(|user| user.actor_id == actor) {
            quarantine_user(tx, user).await?;
        } else {
            let owned: Option<Option<i64>> = sqlx::query_scalar(
                "SELECT revocation_version FROM scim_actor_quarantines WHERE actor_id=$1",
            )
            .bind(actor)
            .fetch_optional(&mut **tx)
            .await?;
            let version = activation(tx, actor, false, owned.flatten()).await?;
            let _=sqlx::query("INSERT INTO scim_actor_quarantines(actor_id,revocation_version,reason) VALUES($1,$2,$3) ON CONFLICT(actor_id) DO UPDATE SET revocation_version=EXCLUDED.revocation_version,reason=EXCLUDED.reason").bind(actor).bind(version).bind(reason).execute(&mut **tx).await?;
        }
    }
    Ok(())
}
