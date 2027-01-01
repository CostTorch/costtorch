//! Source inventory and per-import operational metadata remain exact and sanitized.

#[path = "support/http.rs"]
mod http;

use axum::http::StatusCode;
use costtorch_api::{AppState, routes::api_router, security::AccessPolicy};
use costtorch_test_utils::setup_pool;
use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgPoolOptions};
use std::time::Duration;

const READER: &str = "ingestion-reader-credential-32-characters";
const WRITER: &str = "ingestion-writer-credential-32-characters";

async fn get(app: &axum::Router, path: &str, token: Option<&str>) -> (StatusCode, Value) {
    let response = http::send(app, "GET", path, token, None).await;
    json_or_null(response).await
}

async fn json_or_null(response: axum::response::Response) -> (StatusCode, Value) {
    let (status, _, bytes) = http::read(response).await;
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

fn private_app(pool: PgPool) -> axum::Router {
    api_router(AppState::with_access_policy(
        pool,
        AccessPolicy::authenticated(READER, WRITER).unwrap(),
    ))
}

async fn ingest(app: &axum::Router, body: Value) -> (StatusCode, Value) {
    let response = http::send(app, "POST", "/api/v1/ingest", Some(WRITER), Some(body)).await;
    let (status, _, bytes) = http::read(response).await;
    (status, serde_json::from_slice(&bytes).unwrap())
}

fn cost_csv(cost: &str) -> String {
    format!(
        "ProviderName,BillingCurrency,BillingAccountId,ChargeCategory,ChargeFrequency,BillingPeriodStart,BillingPeriodEnd,BilledCost,EffectiveCost,ChargePeriodStart,ChargePeriodEnd\nAWS,USD,management-account,Usage,Usage-Based,2024-09-01 00:00:00,2024-10-01 00:00:00,{cost},{cost},2024-09-15 10:00:00,2024-09-15 11:00:00\n"
    )
}

#[tokio::test]
async fn source_metadata_requires_authentication_and_valid_pagination() {
    let pool = PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(20))
        .connect_lazy("postgres://test:test@127.0.0.1:1/unavailable")
        .unwrap();
    let app = private_app(pool);
    for path in [
        "/api/v1/ingestion/sources",
        "/api/v1/ingestion/sources/1/imports",
        "/api/v1/ingestion/connection-profiles",
        "/api/v1/ingestion/sources/1",
    ] {
        assert_eq!(get(&app, path, None).await.0, StatusCode::UNAUTHORIZED);
    }
    for path in [
        "/api/v1/ingestion/sources?after=-1",
        "/api/v1/ingestion/sources?limit=0",
        "/api/v1/ingestion/sources?limit=1001",
        "/api/v1/ingestion/sources/1/imports?before=-1",
        "/api/v1/ingestion/sources/1/imports?limit=0",
        "/api/v1/ingestion/sources/1/imports?limit=101",
    ] {
        let (status, body) = get(&app, path, Some(READER)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {body}");
    }
}

#[tokio::test]
async fn connection_profiles_are_authenticated_and_never_disclose_secret_references() {
    let pool = PgPoolOptions::new()
        .connect_lazy("postgres://test:test@127.0.0.1:1/unavailable")
        .unwrap();
    let mut state =
        (*AppState::with_access_policy(pool, AccessPolicy::authenticated(READER, WRITER).unwrap()))
            .clone();
    state.s3_profiles = costtorch_ingest::connectors::config::S3ConnectionProfiles::from_json(&json!([{
        "id":"export-storage", "label":"Export storage", "endpoint":"https://storage.example", "region":"us-east-1",
        "credentials":{"type":"environment","access_key_id_env":"COSTTORCH_SOURCE_ACCESS", "secret_access_key_env":"COSTTORCH_SOURCE_SECRET"}
    }]).to_string()).unwrap();
    let app = api_router(std::sync::Arc::new(state));
    let (status, body) = get(&app, "/api/v1/ingestion/connection-profiles", Some(READER)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["data"]["profiles"][0]["endpoint"],
        "https://storage.example"
    );
    assert_eq!(
        body["data"]["profiles"][0]["auth_method"],
        "server_environment"
    );
    assert!(!body.to_string().contains("COSTTORCH_SOURCE_SECRET"));
    assert!(!body.to_string().contains("access_key_id_env"));
    let (_, capabilities) = get(&app, "/api/v1/capabilities", Some(WRITER)).await;
    assert_eq!(capabilities["data"]["can_write"], true);
    assert_eq!(capabilities["data"]["can_manage_ingestion_sources"], true);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn source_inventory_and_import_pages_include_idle_failed_and_exact_counts() {
    let pool = setup_pool("api_ingestion_management").await;
    let source_id: i64 = sqlx::query_scalar(
        "INSERT INTO sources(name, connector, status, config) VALUES ('managed-export','file','paused','{\"secret\":\"source-config-secret\"}') RETURNING id",
    ).fetch_one(&pool).await.unwrap();
    let empty_id: i64 = sqlx::query_scalar(
        "INSERT INTO sources(name, connector) VALUES ('idle-export','file') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let first_id: i64 = sqlx::query_scalar(
        "INSERT INTO ingestion_jobs(source_id,status,period_start,period_end,dataset,focus_version_detected,focus_version_declared,records_found,records_ingested,records_deduped,records_rejected,records_replaced,started_at,completed_at) VALUES ($1,'partial_success',NULL,NULL,'cost_and_usage','1.2','1.3',9007199254740993,9007199254740992,0,1,0,now(),now()) RETURNING id",
    ).bind(source_id).fetch_one(&pool).await.unwrap();
    let failed_id: i64 = sqlx::query_scalar(
        "INSERT INTO ingestion_jobs(source_id,status,period_start,period_end,dataset,records_found,records_ingested,error_message,started_at,completed_at) VALUES ($1,'failed',NULL,NULL,'invoice_detail',NULL,0,'raw-error-secret',now(),now()) RETURNING id",
    ).bind(source_id).fetch_one(&pool).await.unwrap();
    let app = private_app(pool);
    let (status, body) = get(&app, "/api/v1/ingestion/sources?limit=1", Some(READER)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let cursor = body["data"]["next_after"].as_str().unwrap();
    assert_eq!(body["data"]["sources"].as_array().unwrap().len(), 1);
    let (status, page) = get(
        &app,
        &format!("/api/v1/ingestion/sources?after={cursor}&limit=100"),
        Some(READER),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let sources = page["data"]["sources"].as_array().unwrap();
    let source_identifier = source_id.to_string();
    let source = sources
        .iter()
        .find(|s| s["id"].as_str() == Some(source_identifier.as_str()))
        .unwrap();
    assert_eq!(source["status"], "paused");
    let (status, selected) = get(
        &app,
        &format!("/api/v1/ingestion/sources/{source_id}"),
        Some(READER),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(selected["data"]["id"], source_identifier);
    assert_eq!(
        selected["data"]["last_import"]["processing_error"]["code"],
        "processing_failed"
    );
    assert_eq!(source["import_count"], "2");
    assert_eq!(source["records_ingested"], "9007199254740992");
    assert_eq!(source["last_import"]["id"], failed_id.to_string());
    assert_eq!(
        source["last_import"]["processing_error"]["code"],
        "processing_failed"
    );
    assert!(
        source["last_import"]["processing_error"]["next_step"]
            .as_str()
            .is_some()
    );
    let empty_identifier = empty_id.to_string();
    let idle = sources
        .iter()
        .find(|s| s["id"].as_str() == Some(empty_identifier.as_str()))
        .unwrap();
    assert_eq!(idle["import_count"], "0");
    assert!(idle["last_import"].is_null());
    assert!(!page.to_string().contains("source-config-secret"));
    assert!(!page.to_string().contains("raw-error-secret"));
    let path = format!("/api/v1/ingestion/sources/{source_id}/imports?limit=1");
    let (status, history) = get(&app, &path, Some(READER)).await;
    assert_eq!(status, StatusCode::OK, "{history}");
    assert_eq!(history["data"]["imports"][0]["status"], "failed");
    assert_eq!(
        history["data"]["imports"][0]["processing_error"]["code"],
        "processing_failed"
    );
    assert!(history["data"]["imports"][0]["records_total"].is_null());
    assert_eq!(history["data"]["next_before"], failed_id.to_string());
    assert!(!history.to_string().contains("raw-error-secret"));
    let (status, history) = get(&app, &format!("{path}&before={failed_id}"), Some(READER)).await;
    assert_eq!(status, StatusCode::OK, "{history}");
    let import = &history["data"]["imports"][0];
    assert_eq!(import["id"], first_id.to_string());
    assert_eq!(import["records_total"], "9007199254740993");
    assert_eq!(import["focus_version_detected"], "1.2");
    assert_eq!(import["focus_version_declared"], "1.3");
    assert_eq!(import["processing_error"]["code"], "rows_rejected");
    assert!(import["active"].is_null());
    assert!(history["data"]["next_before"].is_null());
    let (status, empty) = get(
        &app,
        &format!("/api/v1/ingestion/sources/{empty_id}/imports"),
        Some(READER),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{empty}");
    assert_eq!(empty["data"]["imports"], json!([]));
    assert_eq!(
        get(
            &app,
            "/api/v1/ingestion/sources/9223372036854775807/imports",
            Some(READER)
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn actual_ingestion_replays_and_replacements_have_distinct_import_history() {
    let pool = setup_pool("api_ingestion_management_lifecycle").await;
    let app = private_app(pool.clone());
    let original = json!({"csv_content":cost_csv("10.00"),"delivery":{
        "source":"managed-lifecycle","key":"original","mode":{"type":"reject_overlap"},
        "profile":{"id":"generic_focus","version":"1","dataset":"cost_and_usage","focus_version":"1.3"}
    }});
    let (status, result) = ingest(&app, original.clone()).await;
    assert_eq!(status, StatusCode::OK, "{result}");
    let delivery_id = result["data"]["delivery"]["id"].as_i64().unwrap();
    let (status, replay) = ingest(&app, original).await;
    assert_eq!(status, StatusCode::OK, "{replay}");
    let replacement = json!({"csv_content":cost_csv("20.00"),"delivery":{
        "source":"managed-lifecycle","key":"replacement","mode":{"type":"replace","delivery_id":delivery_id}
    }});
    let (status, replaced) = ingest(&app, replacement).await;
    assert_eq!(status, StatusCode::OK, "{replaced}");
    let source_id: i64 =
        sqlx::query_scalar("SELECT id FROM sources WHERE name='managed-lifecycle'")
            .fetch_one(&pool)
            .await
            .unwrap();
    let (status, history) = get(
        &app,
        &format!("/api/v1/ingestion/sources/{source_id}/imports"),
        Some(READER),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{history}");
    let imports = history["data"]["imports"].as_array().unwrap();
    assert_eq!(imports.len(), 3);
    assert_eq!(imports[0]["records_ingested"], "1");
    assert_eq!(imports[0]["records_replaced"], "1");
    assert_eq!(imports[0]["active"], true);
    assert_eq!(imports[1]["replayed"], true);
    assert_eq!(imports[1]["records_ingested"], "0");
    assert_eq!(imports[1]["records_deduped"], "1");
    assert_eq!(imports[1]["active"], false);
    assert_eq!(imports[2]["delivery_id"], delivery_id.to_string());
    assert_eq!(imports[2]["focus_version_declared"], "1.3");
    assert_eq!(imports[2]["active"], false);
    let (status, inventory) = get(&app, "/api/v1/ingestion/sources", Some(READER)).await;
    assert_eq!(status, StatusCode::OK, "{inventory}");
    let source = inventory["data"]["sources"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["name"] == "managed-lifecycle")
        .unwrap();
    assert_eq!(source["import_count"], "3");
    assert_eq!(source["records_ingested"], "2");
    let demo = api_router(AppState::new(pool));
    assert_eq!(
        get(&demo, "/api/v1/ingestion/sources", None).await.0,
        StatusCode::OK
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn import_history_migration_preserves_completed_delivery_evidence() {
    // This pool belongs exclusively to this test. Rebuild its schema through
    // version 22 to exercise the upgrade of an existing delivery archive.
    let pool = setup_pool("api_ingestion_history_upgrade").await;
    let _ = sqlx::raw_sql("DROP SCHEMA public CASCADE; CREATE SCHEMA public;")
        .execute(&pool)
        .await
        .unwrap();
    let mut previous = sqlx::migrate!("../../migrations");
    previous
        .migrations
        .to_mut()
        .retain(|migration| migration.version <= 22);
    previous.run(&pool).await.unwrap();
    let source_id: i64 = sqlx::query_scalar(
        "INSERT INTO sources(name,status) VALUES ('historical-export','paused') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let original = "ProviderName\noriginal-rejected-value\nanother-rejected-value\n";
    let delivery_id: i64 = sqlx::query_scalar(
        "INSERT INTO ingestion_deliveries(source_id,delivery_key,content_sha256,raw_csv,policy,validation_version,normalization_version,request_mode) VALUES ($1,'historical',digest($2,'sha256'),$2,'warn','3','3','{\"type\":\"reject_overlap\"}') RETURNING id",
    ).bind(source_id).bind(original).fetch_one(&pool).await.unwrap();
    let _ = sqlx::query("INSERT INTO ingestion_source_rows(delivery_id,row_ordinal,outcome) VALUES ($1,1,'rejected'),($1,2,'rejected')")
        .bind(delivery_id).execute(&pool).await.unwrap();
    let outcome = json!({
        "manifests_processed":1,"records_total":2,"records_ingested":0,
        "records_deduped":0,"records_rejected":2,"records_replaced":0,"issues":[],
        "conformance":{"level":"warn","version_detected":"1.2","mandatory_missing":[],"deviations":[],"passed":12},
        "trust":{"declaration":{"id":"generic_focus","version":"1","dataset":"cost_and_usage","focus_version":"1.3"}}
    });
    let _ = sqlx::query("UPDATE ingestion_deliveries SET result=$1,completed_at=now() WHERE id=$2")
        .bind(sqlx::types::Json(&outcome))
        .bind(delivery_id)
        .execute(&pool)
        .await
        .unwrap();
    let current = sqlx::migrate!("../../migrations");
    current.run(&pool).await.unwrap();
    current.run(&pool).await.unwrap();
    let preserved: (String, Value) =
        sqlx::query_as("SELECT raw_csv,result FROM ingestion_deliveries WHERE id=$1")
            .bind(delivery_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(preserved.0, original);
    assert_eq!(preserved.1, outcome);
    let copied_timestamps: bool = sqlx::query_scalar(
        "SELECT j.created_at=d.created_at AND j.started_at=d.created_at AND j.completed_at=d.completed_at FROM ingestion_jobs j JOIN ingestion_deliveries d ON d.id=j.delivery_id WHERE d.id=$1",
    ).bind(delivery_id).fetch_one(&pool).await.unwrap();
    assert!(copied_timestamps);
    let app = private_app(pool);
    let (status, history) = get(
        &app,
        &format!("/api/v1/ingestion/sources/{source_id}/imports"),
        Some(READER),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{history}");
    let imports = history["data"]["imports"].as_array().unwrap();
    assert_eq!(imports.len(), 1);
    assert_eq!(imports[0]["status"], "rejected");
    assert_eq!(imports[0]["records_total"], "2");
    assert_eq!(imports[0]["records_ingested"], "0");
    assert_eq!(imports[0]["records_rejected"], "2");
    assert_eq!(imports[0]["focus_version_detected"], "1.2");
    assert_eq!(imports[0]["focus_version_declared"], "1.3");
    assert_eq!(imports[0]["delivery_id"], delivery_id.to_string());
    assert!(!history.to_string().contains("original-rejected-value"));
}

async fn mutate(
    app: &axum::Router,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: Value,
) -> (StatusCode, Value) {
    let response = http::send(app, method, path, token, Some(body)).await;
    json_or_null(response).await
}

#[tokio::test]
async fn managed_source_mutations_require_writer_before_database_or_storage_access() {
    let pool = PgPoolOptions::new()
        .connect_lazy("postgres://test:test@127.0.0.1:1/unavailable")
        .unwrap();
    let app = private_app(pool.clone());
    let demo = api_router(AppState::new(pool));
    for (method, path) in [
        ("POST", "/api/v1/ingestion/sources"),
        ("PATCH", "/api/v1/ingestion/sources/1"),
        ("POST", "/api/v1/ingestion/sources/1/test"),
        ("POST", "/api/v1/ingestion/sources/1/sync"),
    ] {
        assert_eq!(
            mutate(&app, method, path, None, json!({})).await.0,
            StatusCode::UNAUTHORIZED,
            "{path}"
        );
        assert_eq!(
            mutate(&app, method, path, Some(READER), json!({})).await.0,
            StatusCode::FORBIDDEN,
            "{path}"
        );
        assert_eq!(
            mutate(&demo, method, path, None, json!({})).await.0,
            StatusCode::FORBIDDEN,
            "{path}"
        );
    }
    let (_, capabilities) = get(&app, "/api/v1/capabilities", Some(READER)).await;
    assert_eq!(capabilities["data"]["can_manage_ingestion_sources"], false);
}

fn s3_app(pool: PgPool, owned: Option<&str>) -> axum::Router {
    let mut policy = AccessPolicy::authenticated(READER, WRITER).unwrap();
    if let Some(source) = owned {
        policy = policy.restrict_writer_sources(vec![source.into()]).unwrap();
    }
    let mut state = (*AppState::with_access_policy(pool, policy)).clone();
    state.s3_profiles = costtorch_ingest::connectors::config::S3ConnectionProfiles::from_json(&json!([{
        "id":"export-storage", "label":"Export storage", "endpoint":"https://storage.example", "region":"us-east-1",
        "credentials":{"type":"environment","access_key_id_env":"COSTTORCH_SOURCE_ACCESS", "secret_access_key_env":"COSTTORCH_SOURCE_SECRET"}
    }]).to_string()).unwrap();
    api_router(std::sync::Arc::new(state))
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn managed_source_creation_queue_pause_and_ownership_are_persisted_and_safe() {
    let pool = setup_pool("api_managed_source_lifecycle").await;
    let app = s3_app(pool.clone(), Some("managed-s3"));
    let body = json!({"name":" managed-s3 ","connector":"s3","enabled":true,"config":{
        "profile_id":"export-storage","bucket":"focus-exports","prefix":"daily/","poll_interval_seconds":300,
        "settle_delay_seconds":60,"focus_version_declared":"1.3","expected_dataset":"invoice_detail"
    }});
    let mut forbidden = body.clone();
    forbidden["name"] = json!("someone-else");
    assert_eq!(
        mutate(
            &app,
            "POST",
            "/api/v1/ingestion/sources",
            Some(WRITER),
            forbidden
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    let mut unsafe_body = body.clone();
    unsafe_body["config"]["secret_access_key"] = json!("must-never-be-stored");
    assert_eq!(
        mutate(
            &app,
            "POST",
            "/api/v1/ingestion/sources",
            Some(WRITER),
            unsafe_body
        )
        .await
        .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let (status, created) = mutate(
        &app,
        "POST",
        "/api/v1/ingestion/sources",
        Some(WRITER),
        body.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    let id = created["data"]["id"].as_str().unwrap();
    assert_eq!(created["data"]["connection"]["bucket"], "focus-exports");
    assert_eq!(
        created["data"]["connection"]["auth_method"],
        "server_environment"
    );
    assert_eq!(created["data"]["connection"]["enabled"], true);
    assert_eq!(created["data"]["can_manage_source"], true);
    assert!(!created.to_string().contains("COSTTORCH_SOURCE_SECRET"));
    let (status, duplicate) = mutate(
        &app,
        "POST",
        "/api/v1/ingestion/sources",
        Some(WRITER),
        body,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{duplicate}");
    let path = format!("/api/v1/ingestion/sources/{id}");
    let (status, paused) =
        mutate(&app, "PATCH", &path, Some(WRITER), json!({"enabled":false})).await;
    assert_eq!(status, StatusCode::OK, "{paused}");
    assert_eq!(paused["data"]["status"], "paused");
    assert_eq!(paused["data"]["connection"]["enabled"], false);
    let (status, queued) = mutate(
        &app,
        "POST",
        &format!("{path}/sync"),
        Some(WRITER),
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{queued}");
    assert_eq!(queued["data"]["status"], "queued");
    let (_, selected) = get(&app, &path, Some(READER)).await;
    assert_eq!(
        selected["data"]["latest_sync"]["id"],
        queued["data"]["sync_id"]
    );
    assert!(selected["data"]["latest_sync"]["started_at"].is_null());
    assert_eq!(selected["data"]["can_manage_source"], false);
    let (_, queued_again) = mutate(
        &app,
        "POST",
        &format!("{path}/sync"),
        Some(WRITER),
        json!({}),
    )
    .await;
    assert_eq!(queued_again["data"]["sync_id"], queued["data"]["sync_id"]);
    let other_app = s3_app(pool.clone(), Some("someone-else"));
    let (_, unowned) = get(&other_app, &path, Some(WRITER)).await;
    assert_eq!(unowned["data"]["can_manage_source"], false);
    for (method, suffix, payload) in [
        ("PATCH", "", json!({"enabled":true})),
        ("POST", "/test", json!({})),
        ("POST", "/sync", json!({})),
    ] {
        assert_eq!(
            mutate(
                &other_app,
                method,
                &format!("{path}{suffix}"),
                Some(WRITER),
                payload
            )
            .await
            .0,
            StatusCode::FORBIDDEN
        );
    }
    let numeric_id = id.parse::<i64>().unwrap();
    let _ = sqlx::query("INSERT INTO source_object_revisions(source_id,object_key,revision_key,size_bytes,last_modified,status,error_code,error_message) VALUES($1,'daily/bad.csv',repeat('a',64),3,now(),'failed','object_decode_failed','private-object-error')")
        .bind(numeric_id).execute(&pool).await.unwrap();
    let (_, with_issue) = get(&app, &path, Some(READER)).await;
    assert_eq!(with_issue["data"]["files_with_processing_issues"], "1");
    assert!(!with_issue.to_string().contains("private-object-error"));
    let _ = sqlx::query("INSERT INTO source_object_revisions(source_id,object_key,revision_key,size_bytes,last_modified,status) VALUES($1,'daily/bad.csv',repeat('b',64),30,now(),'imported')")
        .bind(numeric_id).execute(&pool).await.unwrap();
    let (_, resolved) = get(&app, &path, Some(READER)).await;
    assert_eq!(resolved["data"]["files_with_processing_issues"], "0");
    let stored: Value = sqlx::query_scalar("SELECT config FROM sources WHERE id=$1")
        .bind(id.parse::<i64>().unwrap())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(!stored.to_string().contains("must-never-be-stored"));
    assert!(!stored.to_string().contains("secret_access_key"));
}
