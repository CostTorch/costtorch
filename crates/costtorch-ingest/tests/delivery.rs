mod delivery_fixture;

use costtorch_ingest::IngestError;
use costtorch_ingest::delivery::{DeliveryMode, DeliveryOptions};
use costtorch_test_utils::setup_pool;
use delivery_fixture::deliver;

fn cost_csv(rows: &[(&str, &str, &str, &str, &str, &str)]) -> String {
    let mut writer = csv::Writer::from_writer(Vec::new());
    writer
        .write_record([
            "ProviderName",
            "BillingAccountId",
            "BillingCurrency",
            "BillingPeriodStart",
            "BillingPeriodEnd",
            "ChargePeriodStart",
            "ChargePeriodEnd",
            "EffectiveCost",
            "BilledCost",
            "Id",
        ])
        .expect("write headers");
    for (account, currency, charge_start, charge_end, cost, id) in rows {
        writer
            .write_record([
                "AWS",
                account,
                currency,
                "2024-09-01T00:00:00Z",
                "2024-10-01T00:00:00Z",
                charge_start,
                charge_end,
                cost,
                cost,
                id,
            ])
            .expect("write row");
    }
    String::from_utf8(writer.into_inner().expect("finish CSV")).expect("UTF-8 CSV")
}

fn single_charge(account: &str, cost: &str, id: &str) -> String {
    cost_csv(&[(
        account,
        "USD",
        "2024-09-01T01:00:00Z",
        "2024-09-01T02:00:00Z",
        cost,
        id,
    )])
}

fn options(source: &str, key: &str, mode: DeliveryMode) -> DeliveryOptions {
    DeliveryOptions {
        source: source.to_string(),
        key: Some(key.to_string()),
        mode,
        profile: None,
    }
}

fn append(source: &str, key: &str) -> DeliveryOptions {
    options(source, key, DeliveryMode::Append)
}

fn reject_overlap(source: &str, key: &str) -> DeliveryOptions {
    options(source, key, DeliveryMode::RejectOverlap)
}

fn replacement(source: &str, key: &str, delivery_id: i64) -> DeliveryOptions {
    options(source, key, DeliveryMode::Replace { delivery_id })
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn missing_billing_currency_is_archived_rejected_and_replays_without_usd() {
    let pool = setup_pool("delivery_missing_currency").await;
    let mut inputs: Vec<String> = ["", " ", "\t", "NULL", "null", "nUlL"]
        .iter()
        .map(|currency| {
            cost_csv(&[(
                "account",
                currency,
                "2024-09-01T00:00:00Z",
                "2024-10-01T00:00:00Z",
                "10",
                "missing",
            )])
        })
        .collect();
    inputs.push("ProviderName,BillingAccountId,BillingPeriodStart,BillingPeriodEnd,EffectiveCost\nAWS,account,2024-09-01,2024-10-01,10\n".to_string());
    for (index, csv) in inputs.iter().enumerate() {
        let options = append("currency-rejection", &index.to_string());
        let result = deliver(&pool, csv, &options).await.unwrap();
        assert_eq!(
            (result.records_ingested, result.records_rejected),
            (0, 1),
            "case {index}"
        );
        assert!(
            result
                .issues
                .iter()
                .any(|issue| issue.column == "BillingCurrency"
                    && issue.reason == "missing explicit billing currency")
        );
        let receipt = result.delivery.unwrap();
        assert!(!receipt.active);
        let archived: (String, String, bool) = sqlx::query_as("SELECT d.raw_csv, r.outcome, r.normalized_record IS NULL FROM ingestion_deliveries d JOIN ingestion_source_rows r ON r.delivery_id = d.id WHERE d.id = $1 AND r.row_ordinal = 1")
            .bind(receipt.id).fetch_one(&pool).await.unwrap();
        assert_eq!(archived, (csv.clone(), "rejected".to_string(), true));
        let replay = deliver(&pool, csv, &options).await.unwrap();
        assert!(replay.delivery.unwrap().replayed);
        assert_eq!((replay.records_ingested, replay.records_rejected), (0, 1));
    }
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cost_lines")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
    let mixed = cost_csv(&[
        ("account", "", "2024-09-01", "2024-10-01", "10", "bad"),
        ("account", "USD", "2024-09-01", "2024-10-01", "10", "usd"),
        ("account", "EUR", "2024-09-01", "2024-10-01", "10", "eur"),
    ]);
    let result = deliver(&pool, &mixed, &append("currency-rejection", "mixed"))
        .await
        .unwrap();
    assert_eq!((result.records_ingested, result.records_rejected), (2, 1));
    let currencies: Vec<String> =
        sqlx::query_scalar("SELECT billing_currency FROM cost_lines ORDER BY billing_currency")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(currencies, ["EUR", "USD"]);
    let versions: (String, String) = sqlx::query_as(
        "SELECT validation_version, normalization_version FROM ingestion_deliveries WHERE id = $1",
    )
    .bind(result.delivery.unwrap().id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(versions, ("5".to_string(), "5".to_string()));
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn identical_rows_at_distinct_ordinals_survive_with_source_links() {
    let pool = setup_pool("delivery_distinct_ordinals").await;
    let row = (
        "acct-ordinal",
        "USD",
        "2024-09-01T01:00:00Z",
        "2024-09-01T02:00:00Z",
        "1.25",
        "same",
    );
    let csv = cost_csv(&[row, row]);
    let result = deliver(&pool, &csv, &append("ordinal-source", "delivery-1"))
        .await
        .expect("ingest distinct source rows");
    assert_eq!(result.records_ingested, 2);
    assert_eq!(result.records_deduped, 0);
    assert!(!result.delivery.expect("delivery receipt").replayed);
    let linked: (i64, i64) = sqlx::query_as("SELECT COUNT(*), COUNT(DISTINCT source_row_id) FROM cost_lines WHERE billing_account_id = 'acct-ordinal'").fetch_one(&pool).await.expect("count source links");
    assert_eq!(linked, (2, 2));
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn completed_delivery_replays_without_writes() {
    let pool = setup_pool("delivery_sequential_replay").await;
    let csv = single_charge("acct-replay", "3.50", "replay-row");
    let delivery_options = reject_overlap("replay-source", "stable-key");
    let first = deliver(&pool, &csv, &delivery_options)
        .await
        .expect("first ingest");
    let replay = deliver(&pool, &csv, &delivery_options)
        .await
        .expect("replay ingest");
    assert_eq!(replay.records_ingested, 0);
    assert_eq!(replay.records_deduped, 1);
    assert!(replay.delivery.as_ref().expect("receipt").replayed);
    assert_eq!(
        first.delivery.expect("first receipt").id,
        replay.delivery.expect("replay receipt").id
    );
    let counts: (i64, i64, i64) = sqlx::query_as("SELECT (SELECT COUNT(*) FROM ingestion_deliveries), (SELECT COUNT(*) FROM ingestion_source_rows), (SELECT COUNT(*) FROM cost_lines WHERE billing_account_id = 'acct-replay')").fetch_one(&pool).await.expect("count immutable ingest state");
    assert_eq!(counts, (1, 1, 1));
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn same_key_with_different_bytes_or_intent_conflicts() {
    let pool = setup_pool("delivery_identity_conflict").await;
    let csv = single_charge("acct-conflict", "4.00", "conflict-row");
    let original = append("conflict-source", "same-key");
    let _ = deliver(&pool, &csv, &original)
        .await
        .expect("original ingest");
    let bytes_error = deliver(&pool, &csv.replace("4.00", "5.00"), &original)
        .await
        .expect_err("changed bytes must conflict");
    assert!(matches!(bytes_error, IngestError::IdentityConflict(_)));
    let changed_intent = reject_overlap("conflict-source", "same-key");
    let intent_error = deliver(&pool, &csv, &changed_intent)
        .await
        .expect_err("changed intent must conflict");
    assert!(matches!(intent_error, IngestError::IdentityConflict(_)));
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn default_rejects_overlap_but_append_accepts_provenanced_overlap() {
    let pool = setup_pool("delivery_overlap_modes").await;
    let first_csv = single_charge("acct-overlap", "4.00", "first");
    let second_csv = cost_csv(&[(
        "acct-overlap",
        "EUR",
        "2024-09-01T03:00:00Z",
        "2024-09-01T04:00:00Z",
        "5.00",
        "second",
    )]);
    let _ = deliver(&pool, &first_csv, &reject_overlap("overlap-a", "first"))
        .await
        .expect("first ingest");
    let rejected = deliver(&pool, &second_csv, &reject_overlap("overlap-b", "default"))
        .await
        .expect_err("default overlap must fail");
    assert!(matches!(rejected, IngestError::IdentityConflict(_)));
    let appended = deliver(&pool, &second_csv, &append("overlap-b", "append"))
        .await
        .expect("explicit append");
    assert_eq!(appended.records_ingested, 1);
    let total: (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM cost_lines WHERE billing_account_id = 'acct-overlap'")
            .fetch_one(&pool)
            .await
            .expect("count overlap rows");
    assert_eq!(total.0, 2);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn append_still_rejects_legacy_overlap() {
    let pool = setup_pool("delivery_legacy_overlap").await;
    let _ = sqlx::query("INSERT INTO cost_lines (fingerprint, provider_name, billing_account_id, billing_period_start, billing_period_end, effective_cost) VALUES (digest('legacy-overlap', 'sha256'), 'AWS', 'acct-legacy', '2024-09-01', '2024-10-01', 1)").execute(&pool).await.expect("insert legacy row");
    let csv = single_charge("acct-legacy", "2.00", "new");
    let error = deliver(&pool, &csv, &append("legacy-source", "append"))
        .await
        .expect_err("legacy overlap must fail");
    assert!(matches!(error, IngestError::IdentityConflict(_)));
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn replacement_updates_totals_and_retains_immutable_history() {
    let pool = setup_pool("delivery_replacement_history").await;
    let original_csv = single_charge("acct-replace", "10.00", "revision");
    let original = deliver(
        &pool,
        &original_csv,
        &reject_overlap("replace-source", "v1"),
    )
    .await
    .expect("original ingest");
    let original_id = original.delivery.expect("original receipt").id;
    let corrected_csv = original_csv.replace("10.00", "7.25");
    let corrected = deliver(
        &pool,
        &corrected_csv,
        &replacement("replace-source", "v2", original_id),
    )
    .await
    .expect("replacement ingest");
    assert_eq!(
        corrected
            .delivery
            .expect("replacement receipt")
            .records_replaced,
        1
    );
    let active: (bigdecimal::BigDecimal, i64) = sqlx::query_as("SELECT SUM(effective_cost), COUNT(*) FROM cost_lines WHERE billing_account_id = 'acct-replace'").fetch_one(&pool).await.expect("active total");
    assert_eq!(
        active,
        (
            bigdecimal::BigDecimal::from(725) / bigdecimal::BigDecimal::from(100),
            1
        )
    );
    let history: (i64, i64) = sqlx::query_as("SELECT (SELECT COUNT(*) FROM ingestion_deliveries), (SELECT COUNT(*) FROM ingestion_source_rows)").fetch_one(&pool).await.expect("history counts");
    assert_eq!(history, (2, 2));
    let exact: bool = sqlx::query_scalar("SELECT archived.normalized_record = to_jsonb(active) FROM ingestion_source_rows archived JOIN cost_lines active ON active.source_row_id = archived.id WHERE archived.delivery_id <> $1").bind(original_id).fetch_one(&pool).await.expect("current snapshot");
    assert!(exact);
    let old_snapshot_exists: bool = sqlx::query_scalar(
        "SELECT normalized_record IS NOT NULL FROM ingestion_source_rows WHERE delivery_id = $1",
    )
    .bind(original_id)
    .fetch_one(&pool)
    .await
    .expect("old snapshot");
    assert!(old_snapshot_exists);
    let replay = deliver(
        &pool,
        &original_csv,
        &reject_overlap("replace-source", "v1"),
    )
    .await
    .expect("superseded retry replays");
    assert!(replay.delivery.as_ref().expect("replay receipt").replayed);
    assert!(!replay.delivery.expect("replay receipt").active);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn completed_source_rows_cannot_be_relinked_after_replacement() {
    let pool = setup_pool("delivery_completed_source_row_guard").await;
    let original_csv = single_charge("acct-completed-link", "10.00", "completed-link");
    let original = deliver(
        &pool,
        &original_csv,
        &reject_overlap("completed-link-source", "v1"),
    )
    .await
    .expect("original delivery");
    let original_id = original.delivery.expect("original receipt").id;
    let corrected_csv = original_csv.replace("10.00", "7.25");
    let _ = deliver(
        &pool,
        &corrected_csv,
        &replacement("completed-link-source", "v2", original_id),
    )
    .await
    .expect("replacement delivery");

    let old_source_row_id: i64 =
        sqlx::query_scalar("SELECT id FROM ingestion_source_rows WHERE delivery_id = $1")
            .bind(original_id)
            .fetch_one(&pool)
            .await
            .expect("old source row");
    let expected_guard = "cost line source row does not match its immutable archive";

    let insert_error = sqlx::query(
        "INSERT INTO cost_lines (fingerprint, provider_name, billing_account_id, \
         billing_period_start, billing_period_end, effective_cost, billed_cost, source_row_id) \
         VALUES (digest('completed-source-insert', 'sha256'), 'AWS', 'acct-completed-link', \
         '2024-09-01', '2024-10-01', 999, 999, $1)",
    )
    .bind(old_source_row_id)
    .execute(&pool)
    .await
    .expect_err("completed source row must not be reinserted");
    assert!(insert_error.to_string().contains(expected_guard));

    let _ = sqlx::query(
        "INSERT INTO cost_lines (fingerprint, provider_name, billing_account_id, \
         billing_period_start, billing_period_end, effective_cost, billed_cost) \
         VALUES (digest('completed-source-legacy', 'sha256'), 'GCP', 'legacy-link', \
         '2024-09-01', '2024-10-01', 0, 0)",
    )
    .execute(&pool)
    .await
    .expect("legacy row");
    let update_error = sqlx::query(
        "UPDATE cost_lines SET source_row_id = $1, provider_name = 'AWS', \
         billing_account_id = 'acct-completed-link', effective_cost = 999, billed_cost = 999 \
         WHERE fingerprint = digest('completed-source-legacy', 'sha256') \
           AND billing_period_start = '2024-09-01'",
    )
    .bind(old_source_row_id)
    .execute(&pool)
    .await
    .expect_err("legacy row must not link to a completed source row");
    assert!(update_error.to_string().contains(expected_guard));

    let active: (bigdecimal::BigDecimal, i64) = sqlx::query_as(
        "SELECT SUM(effective_cost), COUNT(*) FROM cost_lines \
         WHERE billing_account_id = 'acct-completed-link'",
    )
    .fetch_one(&pool)
    .await
    .expect("active corrected projection");
    assert_eq!(
        active,
        (
            bigdecimal::BigDecimal::from(725) / bigdecimal::BigDecimal::from(100),
            1,
        )
    );
    let history: (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM ingestion_deliveries), \
         (SELECT COUNT(*) FROM ingestion_source_rows), \
         (SELECT COUNT(*) FROM cost_lines WHERE source_row_id = $1)",
    )
    .bind(old_source_row_id)
    .fetch_one(&pool)
    .await
    .expect("unchanged history and source projection");
    assert_eq!(history, (2, 2, 0));
    let legacy: (Option<i64>, bigdecimal::BigDecimal) = sqlx::query_as(
        "SELECT source_row_id, effective_cost FROM cost_lines \
         WHERE fingerprint = digest('completed-source-legacy', 'sha256') \
           AND billing_period_start = '2024-09-01'",
    )
    .fetch_one(&pool)
    .await
    .expect("unchanged legacy row");
    assert_eq!(legacy, (None, bigdecimal::BigDecimal::from(0)));
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn replacement_rejects_stale_cross_source_wrong_scope_and_partial_inputs() {
    let pool = setup_pool("delivery_invalid_replacements").await;
    let original_csv = single_charge("acct-target", "10.00", "target");
    let original = deliver(&pool, &original_csv, &reject_overlap("target-source", "v1"))
        .await
        .expect("original");
    let original_id = original.delivery.expect("receipt").id;
    let corrected_csv = original_csv.replace("10.00", "8.00");
    let corrected = deliver(
        &pool,
        &corrected_csv,
        &replacement("target-source", "v2", original_id),
    )
    .await
    .expect("correction");
    let corrected_id = corrected.delivery.expect("corrected receipt").id;
    let stale = deliver(
        &pool,
        &original_csv.replace("10.00", "6.00"),
        &replacement("target-source", "stale", original_id),
    )
    .await
    .expect_err("stale target");
    assert!(matches!(stale, IngestError::IdentityConflict(_)));
    let cross_source = deliver(
        &pool,
        &corrected_csv.replace("8.00", "6.00"),
        &replacement("other-source", "cross", corrected_id),
    )
    .await
    .expect_err("cross-source target");
    assert!(matches!(cross_source, IngestError::IdentityConflict(_)));
    let wrong_scope_csv = single_charge("acct-other", "6.00", "wrong");
    let wrong_scope = deliver(
        &pool,
        &wrong_scope_csv,
        &replacement("target-source", "wrong-scope", corrected_id),
    )
    .await
    .expect_err("wrong scope");
    assert!(matches!(wrong_scope, IngestError::InvalidDelivery(_)));
    let partial_csv = format!(
        "{}{}",
        corrected_csv,
        "AWS,acct-target,USD,2024-09-01T00:00:00Z,2024-10-01T00:00:00Z,not-a-date,2024-09-01T04:00:00Z,5.00,5.00,bad\n"
    );
    let partial = deliver(
        &pool,
        &partial_csv,
        &replacement("target-source", "partial", corrected_id),
    )
    .await
    .expect_err("partial replacement");
    assert!(matches!(partial, IngestError::InvalidDelivery(_)));
    let active: (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM cost_lines WHERE billing_account_id = 'acct-target'")
            .fetch_one(&pool)
            .await
            .expect("target remains active");
    assert_eq!(active.0, 1);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn accepted_and_rejected_rows_keep_logical_ordinals_and_exact_snapshots() {
    let pool = setup_pool("delivery_row_archive").await;
    let csv = cost_csv(&[
        (
            "acct-rows",
            "USD",
            "2024-09-01T01:00:00Z",
            "2024-09-01T02:00:00Z",
            "1.00",
            "one",
        ),
        (
            "acct-rows",
            "USD",
            "2024-09-01T02:00:00Z",
            "2024-09-01T03:00:00Z",
            "bad",
            "two",
        ),
        (
            "acct-rows",
            "USD",
            "2024-09-01T03:00:00Z",
            "2024-09-01T04:00:00Z",
            "3.00",
            "three",
        ),
    ]);
    let result = deliver(&pool, &csv, &append("row-source", "rows"))
        .await
        .expect("partial ingest");
    assert_eq!((result.records_ingested, result.records_rejected), (2, 1));
    let delivery_id = result.delivery.expect("receipt").id;
    let rows: Vec<(i64, String, bool, i32)> = sqlx::query_as("SELECT row_ordinal, outcome, normalized_record IS NOT NULL, jsonb_array_length(issues) FROM ingestion_source_rows WHERE delivery_id = $1 ORDER BY row_ordinal").bind(delivery_id).fetch_all(&pool).await.expect("source rows");
    assert_eq!(
        rows,
        vec![
            (1, "inserted".to_string(), true, 0),
            (2, "rejected".to_string(), false, 2),
            (3, "inserted".to_string(), true, 0)
        ]
    );
    let exact: bool = sqlx::query_scalar("SELECT bool_and(archived.normalized_record = to_jsonb(active)) FROM ingestion_source_rows archived JOIN cost_lines active ON active.source_row_id = archived.id WHERE archived.delivery_id = $1").bind(delivery_id).fetch_one(&pool).await.expect("compare snapshots");
    assert!(exact);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn database_failure_rolls_back_delivery_rows_and_projection() {
    let pool = setup_pool("delivery_database_rollback").await;
    let _ = sqlx::query("CREATE FUNCTION fail_cost_insert() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'forced insert failure'; END $$").execute(&pool).await.expect("create failure function");
    let _ = sqlx::query("CREATE TRIGGER fail_cost_insert BEFORE INSERT ON cost_lines FOR EACH ROW EXECUTE FUNCTION fail_cost_insert()").execute(&pool).await.expect("create failure trigger");
    let csv = single_charge("acct-failure", "1.00", "failure");
    let error = deliver(&pool, &csv, &append("failure-source", "failure"))
        .await
        .expect_err("forced database failure");
    assert!(matches!(error, IngestError::DatabaseError { .. }));
    let counts: (i64, i64, i64) = sqlx::query_as("SELECT (SELECT COUNT(*) FROM ingestion_deliveries), (SELECT COUNT(*) FROM ingestion_source_rows), (SELECT COUNT(*) FROM cost_lines WHERE billing_account_id = 'acct-failure')").fetch_one(&pool).await.expect("rollback counts");
    assert_eq!(counts, (0, 0, 0));
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn concurrent_identical_attempts_commit_once_and_replay_once() {
    let pool = setup_pool("delivery_concurrent_replay").await;
    let csv = single_charge("acct-concurrent", "2.00", "concurrent");
    let delivery_options = reject_overlap("concurrent-source", "same");
    let (left, right) = tokio::join!(
        deliver(&pool, &csv, &delivery_options),
        deliver(&pool, &csv, &delivery_options)
    );
    let left = left.expect("left attempt");
    let right = right.expect("right attempt");
    assert_eq!(left.records_ingested + right.records_ingested, 1);
    assert_eq!(left.records_deduped + right.records_deduped, 1);
    assert_ne!(
        left.delivery.expect("left receipt").replayed,
        right.delivery.expect("right receipt").replayed
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn unresolved_or_nonpositive_original_billing_scope_is_rejected() {
    let pool = setup_pool("delivery_invalid_scope").await;
    let missing_account = "ProviderName,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,ChargePeriodStart,ChargePeriodEnd,EffectiveCost\nAWS,USD,2024-09-01,2024-10-01,2024-09-01,2024-09-02,1.00\n";
    let missing = deliver(&pool, missing_account, &append("scope-source", "missing"))
        .await
        .expect("missing scope is archived as rejection");
    assert_eq!((missing.records_ingested, missing.records_rejected), (0, 1));
    assert!(!missing.delivery.expect("receipt").active);
    let reversed = "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,ChargePeriodStart,ChargePeriodEnd,EffectiveCost\nAWS,acct-scope,USD,2024-10-01,2024-09-01,2024-09-01,2024-09-02,1.00\n";
    let nonpositive = deliver(&pool, reversed, &append("scope-source", "reversed"))
        .await
        .expect("nonpositive scope is archived as rejection");
    assert_eq!(
        (nonpositive.records_ingested, nonpositive.records_rejected),
        (0, 1)
    );
    let no_charge_period = "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,EffectiveCost\nAWS,acct-explicit,USD,2024-09-01,2024-10-01,1.00\n";
    let accepted = deliver(&pool, no_charge_period, &append("scope-source", "explicit"))
        .await
        .expect("explicit billing scope remains sufficient");
    assert_eq!(accepted.records_ingested, 1);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn ambiguous_or_invalid_legacy_scope_blocks_but_known_accounts_isolate() {
    let pool = setup_pool("delivery_legacy_ambiguity").await;
    let _ = sqlx::query("INSERT INTO cost_lines (fingerprint, provider_name, billing_account_id, billing_period_start, billing_period_end) VALUES (digest('ambiguous', 'sha256'), 'AWS', 'AWS', '2024-09-01', '2024-10-01'), (digest('known', 'sha256'), 'GCP', 'known-a', '2024-09-01', '2024-10-01'), (digest('invalid', 'sha256'), 'Azure', 'invalid-a', '2024-09-01', 'infinity')").execute(&pool).await.expect("legacy fixtures");
    let incoming = single_charge("real-account", "1.00", "ambiguous");
    let ambiguous = deliver(&pool, &incoming, &append("legacy-check", "ambiguous"))
        .await
        .expect_err("inferred legacy account is wildcard");
    assert!(
        matches!(ambiguous, IngestError::IdentityConflict(message) if message.contains("provenance cutover"))
    );
    let known_other = incoming.replace("AWS,real-account", "GCP,known-b");
    let isolated = deliver(&pool, &known_other, &append("legacy-check", "isolated"))
        .await
        .expect("known different account remains isolated");
    assert_eq!(isolated.records_ingested, 1);
    let invalid = incoming.replace("AWS,real-account", "Azure,invalid-a");
    let invalid_error = deliver(&pool, &invalid, &append("legacy-check", "invalid"))
        .await
        .expect_err("invalid legacy interval is wildcard");
    assert!(matches!(invalid_error, IngestError::IdentityConflict(_)));
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn failed_replacement_does_not_reserve_key_or_change_target() {
    let pool = setup_pool("delivery_failed_replacement_retry").await;
    let original_csv = single_charge("acct-retry", "9.00", "retry");
    let original = deliver(
        &pool,
        &original_csv,
        &reject_overlap("retry-source", "original"),
    )
    .await
    .expect("original");
    let target = original.delivery.expect("receipt").id;
    let failed = deliver(
        &pool,
        &original_csv.replace("acct-retry", "acct-wrong"),
        &replacement("retry-source", "correction", target),
    )
    .await
    .expect_err("wrong scope fails");
    assert!(matches!(failed, IngestError::InvalidDelivery(_)));
    let active_before: (bigdecimal::BigDecimal,) = sqlx::query_as(
        "SELECT effective_cost FROM cost_lines WHERE billing_account_id = 'acct-retry'",
    )
    .fetch_one(&pool)
    .await
    .expect("target remains");
    assert_eq!(active_before.0, bigdecimal::BigDecimal::from(9));
    let valid = original_csv.replace("9.00", "8.00");
    let retried = deliver(
        &pool,
        &valid,
        &replacement("retry-source", "correction", target),
    )
    .await
    .expect("same key may retry after rollback");
    assert_eq!(retried.records_ingested, 1);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn completed_archives_and_provenanced_costs_reject_mutation() {
    let pool = setup_pool("delivery_archive_guards").await;
    let csv = single_charge("acct-guard", "1.00", "guard");
    let result = deliver(&pool, &csv, &append("guard-source", "guard"))
        .await
        .expect("ingest guarded row");
    let delivery_id = result.delivery.expect("receipt").id;
    let source_row_id: i64 =
        sqlx::query_scalar("SELECT id FROM ingestion_source_rows WHERE delivery_id = $1")
            .bind(delivery_id)
            .fetch_one(&pool)
            .await
            .expect("source row id");
    assert!(
        sqlx::query("UPDATE ingestion_source_rows SET issues = '[]' WHERE id = $1")
            .bind(source_row_id)
            .execute(&pool)
            .await
            .is_err()
    );
    assert!(sqlx::query("INSERT INTO ingestion_source_rows (delivery_id, row_ordinal, outcome, issues) VALUES ($1, 2, 'rejected', '[]')").bind(delivery_id).execute(&pool).await.is_err());
    assert!(
        sqlx::query("UPDATE cost_lines SET effective_cost = 2 WHERE source_row_id = $1")
            .bind(source_row_id)
            .execute(&pool)
            .await
            .is_err()
    );
    assert!(
        sqlx::query("UPDATE sources SET name = 'renamed' WHERE name = 'guard-source'")
            .execute(&pool)
            .await
            .is_err()
    );
    assert!(sqlx::query("INSERT INTO cost_lines (fingerprint, provider_name, billing_account_id, billing_period_start, billing_period_end, source_row_id) VALUES (digest('moved', 'sha256'), 'AWS', 'acct-guard', '2024-10-01', '2024-11-01', $1)").bind(source_row_id).execute(&pool).await.is_err());
    assert!(
        sqlx::query("TRUNCATE ingestion_source_rows")
            .execute(&pool)
            .await
            .is_err()
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn all_rejected_delivery_commits_inactive_archive_and_replays_zero_accepted() {
    let pool = setup_pool("delivery_all_rejected").await;
    let csv = single_charge("acct-rejected", "bad", "bad");
    let delivery_options = append("rejected-source", "rejected");
    let first = deliver(&pool, &csv, &delivery_options)
        .await
        .expect("rejected outcome commits");
    assert_eq!((first.records_ingested, first.records_rejected), (0, 1));
    assert!(!first.delivery.expect("receipt").active);
    let replay = deliver(&pool, &csv, &delivery_options)
        .await
        .expect("rejected outcome replays");
    assert_eq!((replay.records_ingested, replay.records_deduped), (0, 0));
    assert!(!replay.delivery.expect("receipt").active);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn downgrade_refuses_to_destroy_delivery_history() {
    let pool = setup_pool("delivery_down_refuses_history").await;
    let csv = single_charge("acct-down", "1.00", "down");
    let _ = deliver(&pool, &csv, &append("down-source", "down"))
        .await
        .expect("ingest history");
    let error = sqlx::raw_sql(include_str!(
        "../../../migrations/019_delivery_provenance.down.sql"
    ))
    .execute(&pool)
    .await
    .expect_err("downgrade must refuse history");
    assert!(error.to_string().contains("cannot downgrade"));
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM ingestion_deliveries")
        .fetch_one(&pool)
        .await
        .expect("history remains");
    assert_eq!(count, 1);
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn hourly_currency_id_account_allocation_and_identical_rows_all_survive() {
    let pool = setup_pool("delivery_business_distinctions").await;
    let mut writer = csv::Writer::from_writer(Vec::new());
    writer
        .write_record([
            "ProviderName",
            "BillingAccountId",
            "BillingCurrency",
            "BillingPeriodStart",
            "BillingPeriodEnd",
            "ChargePeriodStart",
            "ChargePeriodEnd",
            "EffectiveCost",
            "BilledCost",
            "Id",
            "AllocatedResourceId",
            "AllocatedMethodId",
        ])
        .expect("headers");
    // Vary one business distinction at a time, then repeat the first row exactly.
    for (account, currency, hour, id, allocation, method) in [
        ("acct-a", "USD", 1, "id-a", "allocation-a", "method-a"),
        ("acct-a", "USD", 2, "id-a", "allocation-a", "method-a"),
        ("acct-a", "EUR", 1, "id-a", "allocation-a", "method-a"),
        ("acct-a", "USD", 1, "id-b", "allocation-a", "method-a"),
        ("acct-b", "USD", 1, "id-a", "allocation-a", "method-a"),
        ("acct-a", "USD", 1, "id-a", "allocation-b", "method-b"),
        ("acct-a", "USD", 1, "id-a", "allocation-a", "method-a"),
    ] {
        writer
            .write_record([
                "AWS",
                account,
                currency,
                "2024-09-01",
                "2024-10-01",
                &format!("2024-09-01T{hour:02}:00:00Z"),
                &format!("2024-09-01T{:02}:00:00Z", hour + 1),
                "1",
                "1",
                id,
                allocation,
                method,
            ])
            .expect("row");
    }
    let csv = String::from_utf8(writer.into_inner().expect("CSV")).expect("UTF-8");
    let result = deliver(&pool, &csv, &append("distinctions-source", "distinctions"))
        .await
        .expect("ingest distinctions");
    assert_eq!(result.records_ingested, 7);
    let delivery_id = result.delivery.expect("receipt").id;
    let counts: (i64, i64) = sqlx::query_as("SELECT COUNT(*), COUNT(DISTINCT active.source_row_id) FROM cost_lines active JOIN ingestion_source_rows archived ON archived.id = active.source_row_id WHERE archived.delivery_id = $1").bind(delivery_id).fetch_one(&pool).await.expect("preserved rows");
    assert_eq!(counts, (7, 7));
}
