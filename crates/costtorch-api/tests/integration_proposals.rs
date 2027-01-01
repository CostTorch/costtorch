//! Persistent proposal publication and stale-evidence regressions.
mod support;

use axum::http::StatusCode;
use costtorch_api::AppState;
use costtorch_test_utils::setup_pool;
use serde_json::{Value, json};

async fn request(app: &axum::Router, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
    support::request(app, method, &format!("/api/v1{path}"), body).await
}

async fn expect_status(
    app: &axum::Router,
    method: &str,
    path: &str,
    body: Value,
    expected: StatusCode,
) -> Value {
    support::expect_status(app, method, &format!("/api/v1{path}"), body, expected).await
}

async fn get(app: &axum::Router, path: &str, expected: StatusCode) -> Value {
    expect_status(app, "GET", path, Value::Null, expected).await
}

async fn commit_change(app: &axum::Router, id: i64, body: Value, expected: StatusCode) -> Value {
    expect_status(
        app,
        "POST",
        &format!("/change-sets/{id}/commit"),
        body,
        expected,
    )
    .await
}

fn proposal() -> Value {
    json!({"title":"Product costs", "dimensions":[{"name":"product","label":"Product","type":"custom","rules":[{"conditions":[{"column":"provider_name","op":"eq","value":"AWS"}],"value":"Shop"}],"fallback":"Unassigned"}], "charts":[{"name":"product-cost","title":"Product costs","kind":"bar","spec":{"dimensions":["product"],"metrics":["effective_cost"],"time_range":{"start":"2024-09-01","end":"2024-10-01","granularity":"weekly"},"limit":100}}]})
}

fn commit_body(validation_id: &Value, key: &str) -> Value {
    json!({"expected_revision":1,"validation_id":validation_id,"idempotency_key":key})
}

async fn validated(app: &axum::Router, id: i64) -> Value {
    let job = expect_status(
        app,
        "POST",
        &format!("/change-sets/{id}/validate"),
        json!({"expected_revision":1}),
        StatusCode::OK,
    )
    .await;
    // Real database-backed validation can outlast two seconds under CI load.
    // Bound the entire poll, including requests, without weakening the outcome checks.
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        loop {
            let run = get(
                app,
                &format!("/validation-runs/{}", job["data"]["id"]),
                StatusCode::OK,
            )
            .await;
            if run["data"]["status"] != "running" {
                return run["data"].clone();
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("validation did not finish within 30 seconds")
}
#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn proposal_atomic_publication_and_stale_evidence() {
    let pool = setup_pool("proposals").await;
    let app = support::trusted_app(pool.clone());
    let created = expect_status(&app, "POST", "/change-sets", proposal(), StatusCode::OK).await;
    let id = created["data"]["id"].as_i64().unwrap();
    let _ = get(&app, "/dimensions/product", StatusCode::NOT_FOUND).await;
    let old: i64 = sqlx::query_scalar("INSERT INTO validation_runs(change_set_id,revision,actor,status,data_revision,engine_version)
        VALUES ($1,1,'Publisher','passed',(SELECT revision FROM publication_epoch WHERE singleton),'proposal-v2') RETURNING id")
        .bind(id).fetch_one(&pool).await.unwrap();
    let draft = get(&app, &format!("/change-sets/{id}"), StatusCode::OK).await;
    assert_eq!(draft["data"]["validation_engine_version"], "proposal-v3");
    assert_eq!(draft["data"]["validation"]["engine_version"], "proposal-v2");
    let _ = commit_change(
        &app,
        id,
        json!({"expected_revision":1,"validation_id":old,"idempotency_key":"first"}),
        StatusCode::CONFLICT,
    )
    .await;
    let run = validated(&app, id).await;
    assert_eq!(run["status"], "passed", "{run}");
    let _ = sqlx::query("UPDATE dimensions SET label=label WHERE name='service'")
        .execute(&pool)
        .await
        .unwrap();
    let commit = commit_body(&run["id"], "publish");
    let _ = commit_change(&app, id, commit, StatusCode::CONFLICT).await;
    // Refresh the base release explicitly after a conflict, preserving the draft.
    let (_, rebased) = request(
        &app,
        "POST",
        &format!("/change-sets/{id}/rebase"),
        json!({"expected_revision":1}),
    )
    .await;
    assert_eq!(rebased["data"]["revision"], 2);
}
#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn proposal_commits_chart_and_dimension_once() {
    let app = support::trusted_app(setup_pool("proposal_commit").await);
    let (_, created) = request(&app, "POST", "/change-sets", proposal()).await;
    let id = created["data"]["id"].as_i64().unwrap();
    let run = validated(&app, id).await;
    assert_eq!(run["status"], "passed", "{run}");
    let commit = commit_body(&run["id"], "same-request");
    let release = commit_change(&app, id, commit.clone(), StatusCode::OK).await;
    assert_eq!(
        request(&app, "POST", &format!("/change-sets/{id}/commit"), commit)
            .await
            .1,
        release
    );
    let _ = get(&app, "/dimensions/product", StatusCode::OK).await;
    let (_, charts) = request(&app, "GET", "/charts", json!(null)).await;
    assert_eq!(charts["data"][0]["name"], "product-cost");
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn proposal_status_filter_precedes_publication_history_limit() {
    let pool = setup_pool("proposal_list_status").await;
    let app = support::trusted_app(pool.clone());
    let created = expect_status(&app, "POST", "/change-sets", proposal(), StatusCode::OK).await;
    let draft_id = created["data"]["id"].as_i64().unwrap();

    // Seed complete publication history; publication itself is covered separately.
    // Every newer release must be excluded before applying the active-draft limit.
    let _ = sqlx::query(
        "WITH history AS ( \
            INSERT INTO change_sets(title,author,updated_by,base_model,proposal,status,updated_at) \
            SELECT 'Published analysis ' || sequence, 'Publisher', 'Publisher', old.base_model, \
                jsonb_build_object('title','Published analysis ' || sequence), 'committed', \
                now() + sequence * interval '1 second' \
            FROM change_sets old CROSS JOIN generate_series(1,201) sequence WHERE old.id=$1 \
            RETURNING id,base_model \
        ), validations AS ( \
            INSERT INTO validation_runs(change_set_id,revision,actor,status,data_revision,engine_version) \
            SELECT id,1,'Publisher','passed',(SELECT revision FROM publication_epoch WHERE singleton),'proposal-v2' \
            FROM history RETURNING id,change_set_id \
        ) \
        INSERT INTO model_releases(change_set_id,validation_id,actor,idempotency_key,model,previous_model) \
        SELECT h.id,v.id,'Publisher','history-' || h.id,h.base_model,h.base_model \
        FROM history h JOIN validations v ON v.change_set_id=h.id",
    )
    .bind(draft_id)
    .execute(&pool)
    .await
    .unwrap();

    let active = get(&app, "/change-sets?status=draft", StatusCode::OK).await;
    assert_eq!(active["data"].as_array().unwrap().len(), 1);
    assert_eq!(active["data"][0]["id"], draft_id);
    assert_eq!(active["data"][0]["status"], "draft");
    assert!(active["data"][0].get("proposal").is_none());
    assert!(active["data"][0].get("base_model").is_none());

    let all = get(&app, "/change-sets", StatusCode::OK).await;
    assert_eq!(all["data"].as_array().unwrap().len(), 200);
    assert_eq!(all["data"][0]["title"], "Published analysis 201");
    assert_eq!(all["data"][199]["title"], "Published analysis 2");
    assert!(
        all["data"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["id"] != draft_id)
    );
    let committed = get(&app, "/change-sets?status=committed", StatusCode::OK).await;
    assert_eq!(committed, all);

    for unsupported in ["published", "pending", ""] {
        let _ = get(
            &app,
            &format!("/change-sets?status={unsupported}"),
            StatusCode::BAD_REQUEST,
        )
        .await;
    }
}

async fn authenticated(
    app: &axum::Router,
    method: &str,
    path: &str,
    body: Value,
    token: &str,
) -> (StatusCode, Value) {
    support::request_as(app, method, &format!("/api/v1{path}"), body, Some(token)).await
}

async fn expect_authenticated(
    app: &axum::Router,
    method: &str,
    path: &str,
    body: Value,
    token: &str,
    expected: StatusCode,
) {
    let (status, json) = authenticated(app, method, path, body, token).await;
    assert_eq!(status, expected, "{method} {path}: {json}");
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn agent_roles_revocation_and_legacy_publication_boundary() {
    let pool = setup_pool("proposal_roles").await;
    let reader = "r".repeat(40);
    let admin = "a".repeat(40);
    let policy = costtorch_api::security::AccessPolicy::authenticated(&reader, &admin).unwrap();
    let app = costtorch_api::routes::api_router(AppState::with_access_policy(pool, policy));
    let (_, editor) = authenticated(
        &app,
        "POST",
        "/actors",
        json!({"name":"Author","kind":"agent","role":"editor"}),
        &admin,
    )
    .await;
    let token = editor["data"]["credential"].as_str().unwrap();
    let (status, created) = authenticated(&app, "POST", "/change-sets", proposal(), token).await;
    assert_eq!(status, StatusCode::OK, "{created}");
    let id = created["data"]["id"].as_i64().unwrap();
    expect_authenticated(
        &app,
        "POST",
        &format!("/change-sets/{id}/commit"),
        json!({"expected_revision":1,"validation_id":1,"idempotency_key":"deny"}),
        token,
        StatusCode::FORBIDDEN,
    )
    .await;
    expect_authenticated(
        &app,
        "POST",
        "/actors",
        json!({"name":"Escalation","kind":"agent","role":"administrator"}),
        token,
        StatusCode::FORBIDDEN,
    )
    .await;
    expect_authenticated(
        &app,
        "POST",
        "/dimensions",
        json!({"dimension":proposal()["dimensions"][0]}),
        &admin,
        StatusCode::CONFLICT,
    )
    .await;
    expect_authenticated(
        &app,
        "POST",
        "/change-sets",
        proposal(),
        &reader,
        StatusCode::FORBIDDEN,
    )
    .await;
    let (_, publisher) = authenticated(
        &app,
        "POST",
        "/actors",
        json!({"name":"Publisher","kind":"agent","role":"publisher"}),
        &admin,
    )
    .await;
    let publisher_token = publisher["data"]["credential"].as_str().unwrap();
    let (status, job) = authenticated(
        &app,
        "POST",
        &format!("/change-sets/{id}/validate"),
        json!({"expected_revision":1}),
        publisher_token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{job}");
    for _ in 0..100 {
        let (_, run) = authenticated(
            &app,
            "GET",
            &format!("/validation-runs/{}", job["data"]["id"]),
            json!(null),
            publisher_token,
        )
        .await;
        if run["data"]["status"] != "running" {
            assert_eq!(run["data"]["status"], "passed", "{run}");
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let (status,release)=authenticated(&app,"POST",&format!("/change-sets/{id}/commit"),json!({"expected_revision":1,"validation_id":job["data"]["id"],"idempotency_key":"agent-publish"}),publisher_token).await;
    assert_eq!(status, StatusCode::OK, "{release}");
    assert!(
        release["data"]["actor"]
            .as_str()
            .unwrap()
            .contains("Publisher")
    );
    expect_authenticated(
        &app,
        "POST",
        &format!("/actors/{}/revoke", publisher["data"]["id"]),
        json!({}),
        &admin,
        StatusCode::OK,
    )
    .await;
    expect_authenticated(
        &app,
        "GET",
        "/change-sets",
        json!(null),
        publisher_token,
        StatusCode::UNAUTHORIZED,
    )
    .await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn bucket_assertions_require_observations_and_ignore_chart_presentation_limits() {
    let pool = setup_pool("proposal_buckets").await;
    let _ = sqlx::query("INSERT INTO cost_lines(fingerprint,provider_name,billing_account_id,billing_currency,billing_period_start,billing_period_end,charge_period_start,effective_cost) VALUES(decode('01','hex'),'AWS','a','USD','2024-09-01','2024-10-01','2024-09-02',5),(decode('02','hex'),'AWS','a','USD','2024-09-01','2024-10-01','2024-09-16',-5)")
        .execute(&pool).await.unwrap();
    let app = support::trusted_app(pool);
    let mut p = proposal();
    p["assertions"] = json!([{"type":"bucket_cost","chart":"product-cost","dimension":"product","value":"Shop","metric":"effective_cost","expected":"0.00"}]);
    p["charts"][0]["spec"]["limit"] = json!(1);
    p["charts"][0]["spec"]["include_time_series"] = json!(true);
    let (_, created) = request(&app, "POST", "/change-sets", p.clone()).await;
    let run = validated(&app, created["data"]["id"].as_i64().unwrap()).await;
    assert_eq!(run["status"], "passed", "{run}");
    let shown = &run["evidence"]["charts"][0]["after"];
    assert_eq!(shown["row_count"], 1);
    assert_eq!(shown["rows"].as_array().unwrap().len(), 1);
    assert_eq!(shown["query"]["limit"], 1);

    // A period really is a grouped column even though not in query.dimensions.
    p["assertions"][0]["expected"] = shown["rows"][0]["effective_cost"].clone();
    p["assertions"][0]["dimension"] = json!("period");
    p["assertions"][0]["value"] = shown["rows"][0]["period"].clone();
    let (_, by_period) = request(&app, "POST", "/change-sets", p.clone()).await;
    let run = validated(&app, by_period["data"]["id"].as_i64().unwrap()).await;
    assert_eq!(run["status"], "passed", "{run}");

    // A total matching only one of the displayed periods is not a valid proof.
    p["assertions"][0]["dimension"] = json!("product");
    p["assertions"][0]["value"] = json!("Shop");
    let (_, partial) = request(&app, "POST", "/change-sets", p.clone()).await;
    let run = validated(&app, partial["data"]["id"].as_i64().unwrap()).await;
    assert_eq!(run["status"], "failed", "{run}");
    assert!(
        run["error"].as_str().unwrap().contains("observed 0"),
        "{run}"
    );
    p["assertions"][0]["expected"] = json!("0");
    p["charts"][0]["spec"]["include_time_series"] = json!(false);
    p["charts"][0]["spec"]["distinct"] = json!(true);
    let (_, created) = request(&app, "POST", "/change-sets", p.clone()).await;
    let run = validated(&app, created["data"]["id"].as_i64().unwrap()).await;
    assert_eq!(run["status"], "failed", "{run}");
    assert!(
        run["error"]
            .as_str()
            .unwrap()
            .contains("observed chart metric"),
        "{run}"
    );

    for value in ["1_000", "1e131072", "NaN"] {
        p["assertions"][0]["expected"] = json!(value);
        let response = expect_status(
            &app,
            "POST",
            "/change-sets",
            p.clone(),
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await;
        assert!(
            response["error"]["message"]
                .as_str()
                .unwrap()
                .contains("exact decimal")
        );
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn exact_impact_assertions_data_invalidation_and_rollback() {
    let pool = setup_pool("proposal_impact").await;
    let _=sqlx::query("INSERT INTO cost_lines(fingerprint,provider_name,billing_account_id,billing_currency,billing_period_start,billing_period_end,charge_period_start,effective_cost,billed_cost) VALUES(decode(md5('proposal-credit'),'hex'),'AWS','a','USD','2024-09-01','2024-10-01','2024-09-02',-2.01,-2.01),(decode(md5('proposal-charge'),'hex'),'AWS','a','USD','2024-09-01','2024-10-01','2024-09-02',9007199254740993.03,9007199254740993.03)").execute(&pool).await.unwrap();
    let app = support::trusted_app(pool.clone());
    let mut p = proposal();
    p["assertions"] = json!([{"type":"bucket_cost","chart":"product-cost","dimension":"product","value":"Shop","metric":"effective_cost","expected":"9007199254740991.02"}]);
    let (_, created) = request(&app, "POST", "/change-sets", p).await;
    let id = created["data"]["id"].as_i64().unwrap();
    let run = validated(&app, id).await;
    assert_eq!(run["status"], "passed", "{run}");
    assert_eq!(
        run["evidence"]["impact"][0]["after"]["rows"][0]["effective_cost"],
        "9007199254740991.02"
    );
    let _ = sqlx::query("UPDATE cost_lines SET effective_cost=effective_cost+1")
        .execute(&pool)
        .await
        .unwrap();
    let _ = commit_change(
        &app,
        id,
        commit_body(&run["id"], "stale-data"),
        StatusCode::CONFLICT,
    )
    .await;
    let failed = validated(&app, id).await;
    assert_eq!(failed["status"], "failed");
    assert!(
        failed["error"]
            .as_str()
            .unwrap()
            .contains("Assertion failed")
    );
    let (_, fresh) = request(&app, "POST", "/change-sets", proposal()).await;
    let fresh_id = fresh["data"]["id"].as_i64().unwrap();
    let run = validated(&app, fresh_id).await;
    assert_eq!(run["status"], "passed", "{run}");
    let (_, release) = request(
        &app,
        "POST",
        &format!("/change-sets/{fresh_id}/commit"),
        commit_body(&run["id"], "fresh"),
    )
    .await;
    let rollback = expect_status(
        &app,
        "POST",
        &format!("/releases/{}/rollback", release["data"]["id"]),
        json!({}),
        StatusCode::OK,
    )
    .await;
    let rollback_id = rollback["data"]["id"].as_i64().unwrap();
    let run = validated(&app, rollback_id).await;
    assert_eq!(run["status"], "passed", "{run}");
    let _ = commit_change(
        &app,
        rollback_id,
        commit_body(&run["id"], "rollback"),
        StatusCode::OK,
    )
    .await;
    let _ = get(&app, "/dimensions/product", StatusCode::NOT_FOUND).await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn proposal_edits_invalidate_evidence_and_deleted_dependencies_fail() {
    let app = support::trusted_app(setup_pool("proposal_conflict").await);
    let (_, created) = request(&app, "POST", "/change-sets", proposal()).await;
    let id = created["data"]["id"].as_i64().unwrap();
    let run = validated(&app, id).await;
    let edit = json!({"expected_revision":1,"proposal":proposal()});
    let _ = expect_status(
        &app,
        "POST",
        &format!("/change-sets/{id}"),
        edit.clone(),
        StatusCode::OK,
    )
    .await;
    let _ = expect_status(
        &app,
        "POST",
        &format!("/change-sets/{id}"),
        edit,
        StatusCode::CONFLICT,
    )
    .await;
    let _ = commit_change(
        &app,
        id,
        json!({"expected_revision":2,"validation_id":run["id"],"idempotency_key":"old-evidence"}),
        StatusCode::CONFLICT,
    )
    .await;
    let mut bad = proposal();
    bad["dimensions"] = json!([]);
    let (_, created) = request(&app, "POST", "/change-sets", bad).await;
    let bad_id = created["data"]["id"].as_i64().unwrap();
    let run = validated(&app, bad_id).await;
    assert_eq!(run["status"], "failed", "{run}");
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn competing_publishers_cannot_overwrite_a_validated_baseline() {
    let pool = setup_pool("competing_publishers").await;
    let app = support::trusted_app(pool.clone());
    let other_app = support::trusted_app(pool.clone());
    let (_, first) = request(&app, "POST", "/change-sets", proposal()).await;
    let (_, second) = request(&app, "POST", "/change-sets", proposal()).await;
    let first_id = first["data"]["id"].as_i64().unwrap();
    let second_id = second["data"]["id"].as_i64().unwrap();
    let first_run = validated(&app, first_id).await;
    let second_run = validated(&app, second_id).await;
    let first_path = format!("/change-sets/{first_id}/commit");
    let second_path = format!("/change-sets/{second_id}/commit");
    let (a, b) = tokio::join!(
        request(
            &app,
            "POST",
            &first_path,
            commit_body(&first_run["id"], "first")
        ),
        request(
            &other_app,
            "POST",
            &second_path,
            commit_body(&second_run["id"], "second")
        )
    );
    assert!(
        matches!(
            (a.0, b.0),
            (StatusCode::OK, StatusCode::CONFLICT) | (StatusCode::CONFLICT, StatusCode::OK)
        ),
        "{a:?} {b:?}"
    );
    let releases: i64 = sqlx::query_scalar("SELECT count(*) FROM model_releases")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(releases, 1);
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn cancelled_validation_never_becomes_publishable() {
    let pool = setup_pool("cancel_proposal").await;
    let state = AppState::for_trusted_embedding(pool.clone());
    let validation = state.validation_admission.clone();
    let capacity = validation.available_permits();
    let deadline = state.query_timeout;
    let app = costtorch_api::routes::api_router(state);
    let (_, created) = request(&app, "POST", "/change-sets", proposal()).await;
    let id = created["data"]["id"].as_i64().unwrap();
    let mut lock = pool.begin().await.unwrap();
    let _ = sqlx::query("LOCK TABLE cost_lines IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *lock)
        .await
        .unwrap();
    let (_, job) = request(
        &app,
        "POST",
        &format!("/change-sets/{id}/validate"),
        json!({"expected_revision":1}),
    )
    .await;
    let run_id = job["data"]["id"].as_i64().unwrap();
    assert_eq!(validation.available_permits() + 1, capacity);
    let _ = expect_status(
        &app,
        "POST",
        &format!("/validation-runs/{run_id}/cancel"),
        json!({}),
        StatusCode::OK,
    )
    .await;
    lock.rollback().await.unwrap();
    // Cancellation requests an abort; the permit returns once the worker actually exits.
    let _ = tokio::time::timeout(
        deadline,
        validation.acquire_many(capacity.try_into().unwrap()),
    )
    .await
    .expect("cancelled validation did not release its permit")
    .unwrap();
    let (_, run) = request(
        &app,
        "GET",
        &format!("/validation-runs/{run_id}"),
        json!(null),
    )
    .await;
    assert_eq!(run["data"]["status"], "cancelled");
    let _ = commit_change(
        &app,
        id,
        json!({"expected_revision":1,"validation_id":run_id,"idempotency_key":"cancelled"}),
        StatusCode::CONFLICT,
    )
    .await;
}

async fn published(app: &axum::Router, p: Value, key: &str) -> Value {
    let created = expect_status(app, "POST", "/change-sets", p, StatusCode::OK).await;
    let id = created["data"]["id"].as_i64().unwrap();
    let run = validated(app, id).await;
    assert_eq!(run["status"], "passed", "{run}");
    let release = commit_change(app, id, commit_body(&run["id"], key), StatusCode::OK).await;
    release["data"].clone()
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn rollback_restores_typed_definitions_without_rewriting_unchanged_assets() {
    let pool = setup_pool("rollback_existing").await;
    // Existing organizations may have more definitions than a single inline query permits.
    let _ = sqlx::query("INSERT INTO dimensions(name,label,type,rules,fallback) SELECT 'existing_' || i, 'Existing ' || i, 'custom', '[]'::jsonb, 'Existing' FROM generate_series(1,20) i")
        .execute(&pool).await.unwrap();
    let app = support::trusted_app(pool.clone());
    let allocation = json!({"name":"allocated_product","label":"Allocated product","type":"allocation","fallback":"Shared","allocation":{"base_dimension":"product","rules":[{"name":"shared","spend_filter":{"type":"condition","column":"provider_name","op":"eq","value":"AWS"},"method":{"type":"even"}}]}});
    let mut first = proposal();
    first["dimensions"].as_array_mut().unwrap().extend([
        json!({"name":"tag:Environment","type":"tag"}),
        json!({"name":"environment_alias","type":"tag","key":"Environment"}),
        allocation,
    ]);
    let _ = published(&app, first.clone(), "initial-definitions").await;
    let mut second = first;
    second["dimensions"][0]["fallback"] = json!("Other product");
    second["dimensions"][2]["key"] = json!("UpdatedEnvironment");
    second["dimensions"][3]["fallback"] = json!("Other shared");
    second["dimensions"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name":"tag:ephemeral","type":"tag"}));
    let release = published(&app, second, "updated-definitions").await;
    let rollback = expect_status(
        &app,
        "POST",
        &format!("/releases/{}/rollback", release["id"]),
        json!({}),
        StatusCode::OK,
    )
    .await;
    let restored = rollback["data"]["proposal"]["dimensions"]
        .as_array()
        .unwrap();
    assert_eq!(
        restored.len(),
        3,
        "unchanged definitions must not be restaged"
    );
    assert!(restored.iter().all(|d| d.get("expression").is_none()));
    assert_eq!(
        restored
            .iter()
            .find(|d| d["name"] == "environment_alias")
            .unwrap()["key"],
        "Environment"
    );
    assert_eq!(
        rollback["data"]["proposal"]["delete_dimensions"],
        json!(["tag:ephemeral"])
    );
    let id = rollback["data"]["id"].as_i64().unwrap();
    let run = validated(&app, id).await;
    assert_eq!(run["status"], "passed", "{run}");
    let _ = commit_change(
        &app,
        id,
        commit_body(&run["id"], "restore-existing"),
        StatusCode::OK,
    )
    .await;
    let (_, product) = request(&app, "GET", "/dimensions/product", json!(null)).await;
    assert_eq!(product["data"]["fallback"], "Unassigned");
    let (_, tag) = request(&app, "GET", "/dimensions/environment_alias", json!(null)).await;
    assert_eq!(tag["data"]["expression"], "tags->>'Environment'");
    let (_, allocated) = request(&app, "GET", "/dimensions/allocated_product", json!(null)).await;
    assert_eq!(allocated["data"]["fallback"], "Shared");
    let untouched: i64 =
        sqlx::query_scalar("SELECT revision FROM dimensions WHERE name='existing_1'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(untouched, 1);
    let removed: i64 =
        sqlx::query_scalar("SELECT count(*) FROM dimensions WHERE name='tag:ephemeral'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(removed, 0);
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn proposal_reads_expire_interrupted_validation_and_cancel_reports_actual_status() {
    let pool = setup_pool("expired_proposal_validation").await;
    let app = support::trusted_app(pool.clone());
    let (_, created) = request(&app, "POST", "/change-sets", proposal()).await;
    let id = created["data"]["id"].as_i64().unwrap();
    let run: i64 = sqlx::query_scalar("INSERT INTO validation_runs(change_set_id,revision,actor,engine_version,created_at) VALUES($1,1,'interrupted','proposal-v1',now()-interval '1 hour') RETURNING id")
        .bind(id).fetch_one(&pool).await.unwrap();
    let (_, record) = request(&app, "GET", &format!("/change-sets/{id}"), json!(null)).await;
    assert_eq!(record["data"]["validation"]["status"], "failed");
    assert!(
        record["data"]["validation"]["error"]
            .as_str()
            .unwrap()
            .contains("interrupted")
    );
    let (_, cancellation) = request(
        &app,
        "POST",
        &format!("/validation-runs/{run}/cancel"),
        json!({}),
    )
    .await;
    assert_eq!(cancellation["data"]["status"], "failed");
    let passed = validated(&app, id).await;
    let (_, cancellation) = request(
        &app,
        "POST",
        &format!("/validation-runs/{}/cancel", passed["id"]),
        json!({}),
    )
    .await;
    assert_eq!(cancellation["data"]["status"], "passed");
    let _ = expect_status(
        &app,
        "POST",
        "/validation-runs/9223372036854775807/cancel",
        json!({}),
        StatusCode::NOT_FOUND,
    )
    .await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn impact_separates_exact_charges_credits_and_actual_unmatched_rules() {
    let pool = setup_pool("proposal_signed_coverage").await;
    let _ = sqlx::query("INSERT INTO cost_lines(fingerprint,provider_name,billing_account_id,billing_currency,billing_period_start,billing_period_end,charge_period_start,effective_cost,billed_cost) VALUES(decode(md5('coverage-assigned-charge'),'hex'),'AWS','a','USD','2024-09-01','2024-10-01','2024-09-02',9007199254740993.03,9007199254740993.03),(decode(md5('coverage-assigned-credit'),'hex'),'AWS','a','USD','2024-09-01','2024-10-01','2024-09-02',-2.01,-2.01),(decode(md5('coverage-unassigned-charge'),'hex'),'GCP','a','USD','2024-09-01','2024-10-01','2024-09-02',10.01,10.01),(decode(md5('coverage-unassigned-credit'),'hex'),'GCP','a','USD','2024-09-01','2024-10-01','2024-09-02',-3.02,-3.02)")
        .execute(&pool).await.unwrap();
    let app = support::trusted_app(pool);
    let mut p = proposal();
    // A matching rule sharing the fallback label remains assigned.
    p["dimensions"][0]["rules"][0]["value"] = json!("Unassigned");
    p["charts"][0]["spec"]["metrics"] = json!(["Effective_Cost"]);
    p["dimensions"].as_array_mut().unwrap().push(json!({"name":"product_from_tag","type":"custom","rules":[{"conditions":[{"column":"provider_name","op":"eq","value":"AWS"}],"value_from":"tag:product"}],"fallback":"Unassigned"}));
    let (_, created) = request(&app, "POST", "/change-sets", p).await;
    let run = validated(&app, created["data"]["id"].as_i64().unwrap()).await;
    assert_eq!(run["status"], "passed", "{run}");
    let coverage = &run["evidence"]["impact"][0]["coverage"];
    assert_eq!(coverage["positive_amount"], "9007199254741003.04");
    assert_eq!(coverage["credit_amount"], "-5.03");
    assert_eq!(coverage["net_amount"], "9007199254740998.01");
    assert_eq!(coverage["records"], "4");
    assert_eq!(coverage["unassigned_positive_amount"], "10.01");
    assert_eq!(coverage["unassigned_credit_amount"], "-3.02");
    assert_eq!(coverage["unassigned_net_amount"], "6.99");
    assert_eq!(coverage["unassigned_records"], "2");
    assert_eq!(coverage["fallback_records"], "2");
    assert_eq!(coverage["missing_value_records"], "0");
    assert_eq!(coverage["metric"], "effective_cost");
    let missing = &run["evidence"]["impact"][1]["coverage"];
    assert_eq!(missing["unassigned_records"], "4");
    assert_eq!(missing["fallback_records"], "2");
    assert_eq!(missing["missing_value_records"], "2");
    assert_eq!(missing["unassigned_net_amount"], "9007199254740998.01");
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn unassigned_zero_needs_observed_money_but_not_positive_spend() {
    let pool = setup_pool("proposal_unassigned_zero").await;
    let app = support::trusted_app(pool.clone());
    let mut p = proposal();
    p["assertions"] = json!([{"type":"max_unassigned_positive_cost","dimension":"product","metric":"effective_cost","maximum":"0"}]);
    let draft = expect_status(&app, "POST", "/change-sets", p, StatusCode::OK).await;
    let id = draft["data"]["id"].as_i64().unwrap();
    let empty = validated(&app, id).await;
    assert_eq!(empty["status"], "failed", "{empty}");
    assert!(
        empty["error"]
            .as_str()
            .unwrap()
            .contains("observed records"),
        "{empty}"
    );

    for (index, cost, status) in [
        (1_i32, Some(0_i32), "passed"),
        (2, Some(-5), "passed"),
        (3, None, "failed"),
    ] {
        let _ = sqlx::query("INSERT INTO cost_lines(fingerprint,provider_name,billing_account_id,billing_currency,billing_period_start,billing_period_end,charge_period_start,effective_cost)
            VALUES (decode(md5($1::int::text),'hex'),'GCP','a','USD','2024-09-01','2024-10-01','2024-09-02',$2::int)")
            .bind(index).bind(cost).execute(&pool).await.unwrap();
        let run = validated(&app, id).await;
        assert_eq!(run["status"], status, "{cost:?}: {run}");
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn unassigned_positive_cost_assertions_do_not_net_credits_or_require_rewriting_dimensions() {
    let pool = setup_pool("proposal_unassigned_assertion").await;
    let _ = sqlx::query("INSERT INTO cost_lines(fingerprint,provider_name,billing_account_id,billing_currency,billing_period_start,billing_period_end,charge_period_start,effective_cost,billed_cost) VALUES(decode(md5('assertion-charge'),'hex'),'GCP','a','USD','2024-09-01','2024-10-01','2024-09-02',10.01,10.01),(decode(md5('assertion-credit'),'hex'),'GCP','a','USD','2024-09-01','2024-10-01','2024-09-02',-3.02,-3.02)")
        .execute(&pool).await.unwrap();
    let app = support::trusted_app(pool.clone());
    let _ = published(&app, proposal(), "existing-product").await;
    let assertion = json!({"type":"max_unassigned_positive_cost","dimension":"product","metric":"Effective_Cost","maximum":"7.00"});
    let mut p = proposal();
    // Reusing a published dimension must still permit asserting its observed coverage.
    p["dimensions"] = json!([]);
    p["charts"][0]["name"] = json!("reused-product");
    p["assertions"] = json!([assertion]);
    let created = expect_status(&app, "POST", "/change-sets", p.clone(), StatusCode::OK).await;
    let failed = validated(&app, created["data"]["id"].as_i64().unwrap()).await;
    assert_eq!(failed["status"], "failed");
    assert!(failed["error"].as_str().unwrap().contains("10.01"));
    p["assertions"][0]["maximum"] = json!("10.01");
    let release = published(&app, p.clone(), "unassigned-threshold").await;
    assert!(release["id"].is_i64());
    let revision: i64 = sqlx::query_scalar("SELECT revision FROM dimensions WHERE name='product'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(revision, 1);
    p["assertions"][0]["maximum"] = json!("-1");
    let _ = expect_status(
        &app,
        "POST",
        "/change-sets",
        p,
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn deleting_a_registered_tag_cannot_silently_change_a_referencing_chart_to_the_tag_shortcut()
{
    let app = support::trusted_app(setup_pool("tag_deletion_dependencies").await);
    let mut initial = proposal();
    initial["dimensions"] =
        json!([{"name":"tag:Environment","type":"tag","key":"ActualEnvironment"}]);
    initial["charts"][0]["spec"]["dimensions"] = json!(["tag:Environment"]);
    let scope = initial["charts"][0]["spec"].clone();
    let _ = published(&app, initial, "registered-tag").await;
    let deletion = json!({"title":"Remove environment","delete_dimensions":["tag:Environment"]});
    let blocked = expect_status(
        &app,
        "POST",
        "/change-sets",
        deletion.clone(),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    assert!(
        blocked["error"]["message"]
            .as_str()
            .unwrap()
            .contains("product-cost")
    );
    let mut resolved = deletion;
    resolved["delete_charts"] = json!(["product-cost"]);
    resolved["validation_scope"] = scope;
    let _ = published(&app, resolved, "resolved-tag-deletion").await;
}
