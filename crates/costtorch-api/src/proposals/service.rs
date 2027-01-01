//! Transactional persistence, background validation orchestration, and publication services.

use std::sync::Arc;

use costtorch_core::dimension::{DimensionType, QuerySpec};
use costtorch_query::{QuerySession, calculate_in_session};
use serde_json::{Value, json};
use sqlx::{PgConnection, Row};

use crate::AppState;
use crate::error::ApiError;
use crate::identities::Actor;

use super::types::{Commit, ENGINE, Edit, Model, Proposal, decode, invalid, value};
use super::validation::{
    ValidatedProposal, overlay, rollback_proposal, validate, validate_snapshot,
};

pub(super) async fn model(connection: &mut PgConnection) -> Result<Model, ApiError> {
    let rows: Vec<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object('name',name,'label',label,'type',type,'expression',expression,'rules',COALESCE(rules,'[]'::jsonb),'fallback',COALESCE(fallback,'Unallocated'),'allocation',allocation,'revision',revision,'definition_hash',definition_hash) FROM dimensions ORDER BY name",
    )
    .fetch_all(&mut *connection)
    .await?;
    let dimensions = rows
        .into_iter()
        .map(decode)
        .collect::<Result<Vec<_>, _>>()?;
    let charts: Vec<Value> =
        sqlx::query_scalar("SELECT definition FROM published_charts ORDER BY name")
            .fetch_all(connection)
            .await?;
    Ok(Model {
        dimensions,
        charts: charts
            .into_iter()
            .map(decode)
            .collect::<Result<Vec<_>, _>>()?,
    })
}

async fn event(
    conn: &mut PgConnection,
    id: i64,
    actor: &Actor,
    kind: &str,
    detail: Value,
) -> Result<(), ApiError> {
    let _ = sqlx::query(
        "INSERT INTO proposal_events(change_set_id,actor,event,detail) VALUES($1,$2,$3,$4)",
    )
    .bind(id)
    .bind(&actor.name)
    .bind(kind)
    .bind(detail)
    .execute(conn)
    .await?;
    Ok(())
}

async fn insert_draft(
    connection: &mut PgConnection,
    actor: &Actor,
    changes: &ValidatedProposal,
    base: &Model,
) -> Result<i64, ApiError> {
    let _ = overlay(base.clone(), changes)?;
    let p = &changes.proposal;
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO change_sets(title,author,updated_by,base_model,proposal) VALUES($1,$2,$2,$3,$4) RETURNING id",
    )
    .bind(&p.title)
    .bind(&actor.name)
    .bind(value(base)?)
    .bind(value(p)?)
    .fetch_one(&mut *connection)
    .await?;
    event(connection, id, actor, "created", json!({})).await?;
    Ok(id)
}

pub(super) async fn expire_validations(
    connection: &mut PgConnection,
    timeout: std::time::Duration,
    change_set: Option<i64>,
    run: Option<i64>,
) -> Result<(), ApiError> {
    let _ = sqlx::query(
        "UPDATE validation_runs SET status='failed',error='Validation was interrupted or exceeded its deadline; validate again',completed_at=now() WHERE ($1::bigint IS NULL OR change_set_id=$1) AND ($2::bigint IS NULL OR id=$2) AND status='running' AND created_at < now()-($3::bigint * interval '1 second')",
    )
    .bind(change_set)
    .bind(run)
    .bind(i64::try_from(timeout.as_secs().saturating_add(5)).unwrap_or(125))
    .execute(connection)
    .await?;
    Ok(())
}

pub async fn create_service(
    state: &AppState,
    actor: &Actor,
    p: Proposal,
) -> Result<Value, ApiError> {
    actor.edit()?;
    let changes = validate(p)?;
    let mut tx = state.pool.begin().await?;
    let _ = sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *tx)
        .await?;
    let base = model(&mut tx).await?;
    let id = insert_draft(&mut tx, actor, &changes, &base).await?;
    tx.commit().await?;
    get_service(state, id).await
}

pub async fn get_service(state: &AppState, id: i64) -> Result<Value, ApiError> {
    let mut conn = state.pool.acquire().await?;
    expire_validations(&mut conn, state.query_timeout, Some(id), None).await?;
    sqlx::query_scalar(
        "SELECT to_jsonb(c) || jsonb_build_object('validation_engine_version',$2::text,'events',COALESCE((SELECT jsonb_agg(to_jsonb(e) ORDER BY e.id) FROM proposal_events e WHERE e.change_set_id=c.id),'[]'::jsonb),'validation', (SELECT to_jsonb(v) FROM validation_runs v WHERE v.change_set_id=c.id ORDER BY id DESC LIMIT 1),'last_successful_validation',(SELECT to_jsonb(v) FROM validation_runs v WHERE v.change_set_id=c.id AND v.status='passed' ORDER BY id DESC LIMIT 1),'data_revision',(SELECT revision FROM publication_epoch WHERE singleton)) FROM change_sets c WHERE id=$1",
    )
    .bind(id)
    .bind(ENGINE)
    .fetch_optional(&mut *conn)
    .await?
    .ok_or_else(|| ApiError::NotFound("Proposal not found".into()))
}

pub async fn get_validation_run(state: &AppState, id: i64) -> Result<Value, ApiError> {
    let mut connection = state.pool.acquire().await?;
    expire_validations(&mut connection, state.query_timeout, None, Some(id)).await?;
    let run: Option<Value> =
        sqlx::query_scalar("SELECT to_jsonb(v) FROM validation_runs v WHERE id=$1")
            .bind(id)
            .fetch_optional(&mut *connection)
            .await?;
    run.ok_or_else(|| ApiError::NotFound("Validation not found".into()))
}

pub async fn edit_service(
    state: &AppState,
    actor: &Actor,
    id: i64,
    req: Edit,
) -> Result<Value, ApiError> {
    actor.edit()?;
    let changes = validate(req.proposal)?;
    let mut tx = state.pool.begin().await?;
    let base: Value = sqlx::query_scalar(
        "SELECT base_model FROM change_sets WHERE id=$1 AND revision=$2 AND status='draft' FOR UPDATE",
    )
    .bind(id)
    .bind(req.expected_revision)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| ApiError::Conflict("Proposal changed; reload and merge your edits".into()))?;
    let _ = overlay(decode(base)?, &changes)?;
    let _ = sqlx::query(
        "UPDATE change_sets SET proposal=$2,title=$3,revision=revision+1,updated_by=$4,updated_at=now() WHERE id=$1",
    )
    .bind(id)
    .bind(value(&changes.proposal)?)
    .bind(&changes.proposal.title)
    .bind(&actor.name)
    .execute(&mut *tx)
    .await?;
    event(
        &mut tx,
        id,
        actor,
        "edited",
        json!({"previous_revision":req.expected_revision}),
    )
    .await?;
    tx.commit().await?;
    get_service(state, id).await
}

pub(super) async fn rebase_service(
    state: &AppState,
    actor: &Actor,
    id: i64,
    revision: i64,
) -> Result<Value, ApiError> {
    actor.edit()?;
    let mut tx = state.pool.begin().await?;
    let _ = sqlx::query("SELECT revision FROM publication_epoch WHERE singleton FOR UPDATE")
        .fetch_one(&mut *tx)
        .await?;
    let base = model(&mut tx).await?;
    let updated = sqlx::query(
        "UPDATE change_sets SET base_model=$3,revision=revision+1,updated_by=$4,updated_at=now() WHERE id=$1 AND revision=$2 AND status='draft'",
    )
    .bind(id)
    .bind(revision)
    .bind(value(&base)?)
    .bind(&actor.name)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() != 1 {
        return Err(ApiError::Conflict("Proposal changed; reload first".into()));
    }
    event(&mut tx, id, actor, "rebased", json!({})).await?;
    tx.commit().await?;
    get_service(state, id).await
}

pub async fn start_validation(
    state: Arc<AppState>,
    actor: &Actor,
    id: i64,
    revision: i64,
) -> Result<Value, ApiError> {
    actor.edit()?;
    let permit = state
        .validation_admission
        .clone()
        .try_acquire_owned()
        .map_err(|_| ApiError::Conflict("Validation capacity is busy; retry shortly".into()))?;
    let proposal = get_service(&state, id).await?;
    if proposal["revision"] != revision || proposal["status"] != "draft" {
        return Err(ApiError::Conflict(
            "Proposal changed; reload before validating".into(),
        ));
    }
    let job: i64 = sqlx::query_scalar(
        "INSERT INTO validation_runs(change_set_id,revision,actor,engine_version) VALUES($1,$2,$3,$4) RETURNING id",
    )
    .bind(id)
    .bind(revision)
    .bind(&actor.name)
    .bind(ENGINE)
    .fetch_one(&state.pool)
    .await?;
    let worker = state.clone();
    let task = tokio::spawn(async move {
        let _permit = permit;
        let started = std::time::Instant::now();
        let result =
            tokio::time::timeout(worker.query_timeout, validate_snapshot(&worker, &proposal)).await;
        let (status, epoch, evidence, error) = match result {
            Ok(Ok((epoch, evidence))) => ("passed", Some(epoch), Some(evidence), None),
            Ok(Err(e)) => ("failed", None, None, Some(e.to_string())),
            Err(_) => (
                "failed",
                None,
                None,
                Some("Validation exceeded its execution deadline".to_string()),
            ),
        };
        tracing::info!(
            job,
            status,
            elapsed_ms = started.elapsed().as_millis(),
            "Proposal validation completed"
        );
        if let Err(e) = sqlx::query(
            "UPDATE validation_runs SET status=$2,data_revision=$3,evidence=$4,error=$5,completed_at=now() WHERE id=$1 AND status='running'",
        )
        .bind(job)
        .bind(status)
        .bind(epoch)
        .bind(evidence)
        .bind(error)
        .execute(&worker.pool)
        .await
        {
            tracing::error!(%e, job, "Unable to persist validation result");
        }
    });
    let mut tasks = state.validation_tasks.lock().await;
    tasks.retain(|_, handle| !handle.is_finished());
    let _ = tasks.insert(job, task.abort_handle());
    drop(tasks);
    Ok(json!({"id":job,"status":"running","change_set_id":id,"revision":revision}))
}

pub(super) async fn cancel_validation_service(
    state: &AppState,
    actor: &Actor,
    id: i64,
) -> Result<Value, ApiError> {
    actor.edit()?;
    let task = state.validation_tasks.lock().await.remove(&id);
    if let Some(task) = task {
        task.abort();
    }
    let mut connection = state.pool.acquire().await?;
    let _ = sqlx::query(
        "UPDATE validation_runs SET status='cancelled',completed_at=now() WHERE id=$1 AND status='running'",
    )
    .bind(id)
    .execute(&mut *connection)
    .await?;
    let status: Option<String> =
        sqlx::query_scalar("SELECT status FROM validation_runs WHERE id=$1")
            .bind(id)
            .fetch_optional(&mut *connection)
            .await?;
    Ok(json!({
        "id": id,
        "status": status.ok_or_else(|| ApiError::NotFound("Validation not found".into()))?
    }))
}

pub async fn commit_service(
    state: &AppState,
    actor: &Actor,
    id: i64,
    req: Commit,
) -> Result<Value, ApiError> {
    actor.publish()?;
    if req.idempotency_key.is_empty() || req.idempotency_key.len() > 128 {
        return Err(invalid("Provide an idempotency key of 1–128 characters"));
    }
    let mut tx = state.pool.begin().await?;
    let epoch: i64 =
        sqlx::query_scalar("SELECT revision FROM publication_epoch WHERE singleton FOR UPDATE")
            .fetch_one(&mut *tx)
            .await?;
    if let Some(actor_id) = actor.id {
        let role: Option<String> = sqlx::query_scalar(
            "SELECT role FROM platform_actors WHERE id=$1 AND revoked_at IS NULL FOR SHARE",
        )
        .bind(actor_id)
        .fetch_optional(&mut *tx)
        .await?;
        if !role
            .as_deref()
            .is_some_and(|role| matches!(role, "publisher" | "administrator"))
        {
            return Err(ApiError::Forbidden(
                "Publication authority was revoked".into(),
            ));
        }
    }
    let existing: Option<Value> =
        sqlx::query_scalar("SELECT to_jsonb(r) FROM model_releases r WHERE change_set_id=$1")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
    if let Some(existing) = existing {
        if existing["idempotency_key"] == req.idempotency_key
            && existing["validation_id"] == req.validation_id
        {
            return Ok(existing);
        }
        return Err(ApiError::Conflict("Proposal was already committed".into()));
    }
    let row = sqlx::query(
        "SELECT proposal,base_model FROM change_sets WHERE id=$1 AND revision=$2 AND status='draft' FOR UPDATE",
    )
    .bind(id)
    .bind(req.expected_revision)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| ApiError::Conflict("Proposal changed; reload and validate again".into()))?;
    let valid: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM validation_runs WHERE id=$1 AND change_set_id=$2 AND revision=$3 AND status='passed' AND data_revision=$4 AND engine_version=$5)",
    )
    .bind(req.validation_id)
    .bind(id)
    .bind(req.expected_revision)
    .bind(epoch)
    .bind(ENGINE)
    .fetch_one(&mut *tx)
    .await?;
    if !valid {
        return Err(ApiError::Conflict(
            "Successful validation is missing or outdated; validate the current proposal again"
                .into(),
        ));
    }
    let before = model(&mut tx).await?;
    if value(&before)? != row.get::<Value, _>("base_model") {
        return Err(ApiError::Conflict(
            "Published dependencies changed; rebase and validate".into(),
        ));
    }
    let changes = validate(decode(row.get("proposal"))?)?;
    let _ = overlay(before.clone(), &changes)?;
    let p = changes.proposal;
    for d in changes.dimensions {
        let kind = match d.dim_type {
            DimensionType::Custom => "custom",
            DimensionType::Tag => "tag",
            DimensionType::Allocation => "allocation",
            DimensionType::Builtin => return Err(invalid("Cannot publish built-in dimension")),
        };
        let _ = sqlx::query(
            "INSERT INTO dimensions(name,label,type,expression,rules,fallback,allocation,definition_hash) VALUES($1,$2,$3,$4,$5,$6,$7,$8) ON CONFLICT(name) DO UPDATE SET label=EXCLUDED.label,type=EXCLUDED.type,expression=EXCLUDED.expression,rules=EXCLUDED.rules,fallback=EXCLUDED.fallback,allocation=EXCLUDED.allocation,definition_hash=EXCLUDED.definition_hash,revision=dimensions.revision+1,updated_at=now()",
        )
        .bind(&d.name)
        .bind(&d.label)
        .bind(kind)
        .bind(&d.expression)
        .bind(value(&d.rules)?)
        .bind(&d.fallback)
        .bind(d.allocation.as_ref().map(value).transpose()?)
        .bind(crate::routes::dimensions::dimension_definition_hash(&d)?)
        .execute(&mut *tx)
        .await?;
    }
    for name in &p.delete_dimensions {
        let _ = sqlx::query("DELETE FROM dimensions WHERE name=$1 AND type<>'builtin'")
            .bind(name)
            .execute(&mut *tx)
            .await?;
    }
    for c in &p.charts {
        let _ = sqlx::query(
            "INSERT INTO published_charts(name,definition) VALUES($1,$2) ON CONFLICT(name) DO UPDATE SET definition=EXCLUDED.definition,revision=published_charts.revision+1,updated_at=now()",
        )
        .bind(&c.name)
        .bind(value(c)?)
        .execute(&mut *tx)
        .await?;
    }
    for name in &p.delete_charts {
        let _ = sqlx::query("DELETE FROM published_charts WHERE name=$1")
            .bind(name)
            .execute(&mut *tx)
            .await?;
    }
    let after = model(&mut tx).await?;
    let release: Value = sqlx::query_scalar(
        "INSERT INTO model_releases(change_set_id,validation_id,actor,idempotency_key,model,previous_model) VALUES($1,$2,$3,$4,$5,$6) RETURNING to_jsonb(model_releases)",
    )
    .bind(id)
    .bind(req.validation_id)
    .bind(&actor.name)
    .bind(req.idempotency_key)
    .bind(value(&after)?)
    .bind(value(&before)?)
    .fetch_one(&mut *tx)
    .await?;
    let _ = sqlx::query(
        "UPDATE change_sets SET status='committed',updated_by=$2,updated_at=now() WHERE id=$1",
    )
    .bind(id)
    .bind(&actor.name)
    .execute(&mut *tx)
    .await?;
    event(
        &mut tx,
        id,
        actor,
        "committed",
        json!({"release_id":release["id"]}),
    )
    .await?;
    tx.commit().await?;
    Ok(release)
}

pub(super) async fn rollback_service(
    state: &AppState,
    actor: &Actor,
    id: i64,
) -> Result<Value, ApiError> {
    actor.edit()?;
    let mut tx = state.pool.begin().await?;
    let _ = sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *tx)
        .await?;
    let release = sqlx::query(
        "SELECT r.previous_model,v.evidence->'scope' AS scope FROM model_releases r JOIN validation_runs v ON v.id=r.validation_id WHERE r.id=$1",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| ApiError::NotFound("Release not found".into()))?;
    let target: Model = decode(release.get("previous_model"))?;
    let current = model(&mut tx).await?;
    let mut p = rollback_proposal(id, &current, &target)?;
    if p.validation_scope.is_none() {
        p.validation_scope = release
            .get::<Option<Value>, _>("scope")
            .map(decode)
            .transpose()?;
    }
    let proposal_id = insert_draft(&mut tx, actor, &validate(p)?, &current).await?;
    event(
        &mut tx,
        proposal_id,
        actor,
        "rollback_proposed",
        json!({"release_id":id}),
    )
    .await?;
    tx.commit().await?;
    get_service(state, proposal_id).await
}

pub async fn staged_query(
    state: &AppState,
    id: i64,
    spec: QuerySpec,
) -> Result<costtorch_query::CalculationResult, ApiError> {
    let record = get_service(state, id).await?;
    let p: Proposal = decode(record["proposal"].clone())?;
    let mut session = QuerySession::begin(&state.pool, state.query_timeout).await?;
    let definitions = overlay(model(session.connection()).await?, &validate(p)?)?;
    let result =
        calculate_in_session(&mut session, spec, &definitions.dimensions, "cost_lines").await?;
    session.finish().await?;
    Ok(result)
}

pub(super) async fn chart_result_service(state: &AppState, name: &str) -> Result<Value, ApiError> {
    let mut session = QuerySession::begin(&state.pool, state.query_timeout).await?;
    let epoch: i64 = sqlx::query_scalar("SELECT revision FROM publication_epoch WHERE singleton")
        .fetch_one(session.connection())
        .await?;
    let model = model(session.connection()).await?;
    let chart = model
        .charts
        .iter()
        .find(|c| c.name == name)
        .ok_or_else(|| ApiError::NotFound("Chart not found".into()))?;
    let result = calculate_in_session(
        &mut session,
        chart.spec.clone(),
        &model.dimensions,
        "cost_lines",
    )
    .await?;
    let versions: std::collections::BTreeMap<_, _> = model
        .dimensions
        .iter()
        .map(|d| (d.name.clone(), d.revision))
        .collect();
    session.finish().await?;
    Ok(json!({
        "chart": chart,
        "result": result,
        "data_revision": epoch,
        "dimension_revisions": versions,
    }))
}
