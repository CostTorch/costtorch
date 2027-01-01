//! Explicit pre-cutover repairs only; never forecast, replace or truncate history.

use anyhow::{Context, Result, ensure};
use chrono::{DateTime, NaiveDate, Utc};
use costtorch_generate::{
    daily::DailyExport,
    demo::{DEFAULT_GENERATION_VERSION, MonthPlan},
    full_daily::{self, Dataset},
};
use sqlx::{Connection, PgConnection};

use super::{MAX_OBJECT_BYTES, PLAN_LOCK, Receipt, month_start, prepare_receipt};

/// Reserve a whole reviewed gap before any storage write. The session's stream
/// lock remains held through PUT; the plan lock also serializes other prefixes.
pub(super) async fn prepare(
    connection: &mut PgConnection,
    identity: &str,
    prefix: &str,
    first: NaiveDate,
    last: NaiveDate,
    as_of: DateTime<Utc>,
) -> Result<Vec<(String, DailyExport, Receipt)>> {
    let mut tx = connection.begin().await?;
    let _ = sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(PLAN_LOCK)
        .execute(&mut *tx)
        .await?;
    let root = format!("{prefix}{}/", full_daily::GENERATION_VERSION);
    let names = [
        Dataset::BillingPeriod,
        Dataset::ContractCommitment,
        Dataset::InvoiceDetail,
        Dataset::CostAndUsage,
    ]
    .map(|dataset| dataset.filename().to_owned());
    let (count, published, foreign): (i64, i64, i64) = sqlx::query_as(
        "SELECT count(*), count(*) FILTER (WHERE state='published'),
                count(*) FILTER (WHERE storage_identity <> $3 OR stream_version <> $4
                                 OR baseline_generation_version <> $7 OR scale_bps <> 10000
                                 OR NOT (object_key = ANY(ARRAY(
                                     SELECT $5 || to_char(billing_day,'YYYY-MM-DD') || '/' || name
                                     FROM unnest($6::text[]) name))))
         FROM demo_s3_publications WHERE billing_day BETWEEN $1 AND $2",
    )
    .bind(first)
    .bind(last)
    .bind(identity)
    .bind(full_daily::GENERATION_VERSION)
    .bind(&root)
    .bind(names.as_slice())
    .bind(DEFAULT_GENERATION_VERSION)
    .fetch_one(&mut *tx)
    .await?;
    let expected = 4 * (last.signed_duration_since(first).num_days() + 1);
    ensure!(
        foreign == 0 && (count == 0 || count == expected),
        "Conflicting publication evidence for {first} through {last}"
    );
    if published == expected {
        tx.commit().await?;
        return Ok(Vec::new());
    }

    let month = month_start(first)?;
    let plan: sqlx::types::Json<MonthPlan> = sqlx::query_scalar(
        "SELECT plan FROM demo_generation_state WHERE generation_version=$1
         AND billing_period_start=$2 AND materialized_at IS NOT NULL FOR SHARE",
    )
    .bind(DEFAULT_GENERATION_VERSION)
    .bind(month)
    .fetch_optional(&mut *tx)
    .await?
    .context("Historical recovery requires the original materialized demo plan")?;
    ensure!(
        plan.billing_period_start == month,
        "Historical baseline month mismatch"
    );

    if count == 0 {
        require_empty_gap(&mut tx, first, last, &plan).await?;
    } else {
        // A previous attempt could have stopped after reserving files but
        // before any PUT. A subsequent legacy import takes precedence.
        let unposted: Vec<NaiveDate> = sqlx::query_scalar(
            "SELECT billing_day FROM demo_s3_publications WHERE storage_identity=$1
             AND billing_day BETWEEN $2 AND $3 AND state='prepared' AND right(object_key,length($4))=$4"
        ).bind(identity).bind(first).bind(last).bind(Dataset::CostAndUsage.filename())
            .fetch_all(&mut *tx).await?;
        for day in unposted {
            require_no_charges(&mut tx, day, day).await?;
        }
    }

    let mut pending = Vec::new();
    for day in first.iter_days().take_while(|day| *day <= last) {
        for file in full_daily::generate(&plan, day, as_of)? {
            let key = format!("{root}{day}/{}", file.dataset.filename());
            ensure!(
                key.len() <= 1024 && file.export.csv.len() <= MAX_OBJECT_BYTES,
                "Recovery exceeds the connector object bounds"
            );
            let receipt = prepare_receipt(&mut tx, identity, &key, 10_000, &file.export).await?;
            if receipt.state != "published" {
                pending.push((key, file.export, receipt));
            }
        }
    }
    tx.commit().await?;
    Ok(pending)
}

// A missing charge start alone does not establish a gap. Check intersecting
// intervals (including legacy rows), auxiliary records and connector evidence.
async fn require_empty_gap(
    connection: &mut PgConnection,
    first: NaiveDate,
    last: NaiveDate,
    plan: &MonthPlan,
) -> Result<()> {
    require_no_charges(connection, first, last).await?;
    let start = first.and_time(chrono::NaiveTime::MIN).and_utc();
    let end = last
        .succ_opt()
        .context("Recovery date overflow")?
        .and_time(chrono::NaiveTime::MIN)
        .and_utc();
    let providers: std::collections::BTreeSet<_> = plan
        .providers
        .iter()
        .map(|p| p.provider_id.as_str())
        .collect();
    for boundary in [first.pred_opt(), last.succ_opt()] {
        let midnight = boundary
            .context("Recovery boundary overflow")?
            .and_time(chrono::NaiveTime::MIN)
            .and_utc();
        let names: Vec<String> = sqlx::query_scalar(
            "SELECT DISTINCT provider_name FROM cost_lines WHERE charge_period_start >= $1
             AND charge_period_start < $1 + interval '24 hours'",
        )
        .bind(midnight)
        .fetch_all(&mut *connection)
        .await?;
        let observed = names
            .iter()
            .map(|name| costtorch_generate::demo::provider_id_for_name(name))
            .collect::<Option<std::collections::BTreeSet<_>>>();
        ensure!(
            observed.as_ref() == Some(&providers),
            "Adjacent providers do not match the saved plan"
        );
    }
    let empty: bool = sqlx::query_scalar(
        "SELECT
           NOT EXISTS (SELECT 1 FROM billing_periods WHERE billing_period_start >= $1 AND billing_period_start < $2)
           AND NOT EXISTS (SELECT 1 FROM invoice_details WHERE billing_period_start >= $1 AND billing_period_start < $2)
           AND NOT EXISTS (SELECT 1 FROM contract_commitments WHERE billing_period_start >= $1 AND billing_period_start < $2)
           AND NOT EXISTS (SELECT 1 FROM source_object_revisions WHERE object_key LIKE ANY($3))"
    ).bind(start).bind(end).bind(first.iter_days().take_while(|day| *day <= last)
        .flat_map(|day| [format!("%/{day}/%"), format!("%/{day}.csv")]).collect::<Vec<_>>())
     .fetch_one(connection).await?;
    ensure!(
        empty,
        "Cannot prove a completely empty historical interval {first} through {last}"
    );
    Ok(())
}

pub(super) async fn require_no_charges(
    connection: &mut PgConnection,
    first: NaiveDate,
    last: NaiveDate,
) -> Result<()> {
    let start = first.and_time(chrono::NaiveTime::MIN).and_utc();
    let end = last
        .succ_opt()
        .context("Recovery date overflow")?
        .and_time(chrono::NaiveTime::MIN)
        .and_utc();
    let overlap: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM cost_lines WHERE
            (coalesce(charge_period_start, billing_period_start) < $2
             AND coalesce(charge_period_end, billing_period_end) > $1)
            OR (billing_period_start < $2 AND billing_period_end > $1
                AND (charge_period_start IS NULL OR charge_period_end IS NULL
                     OR charge_period_end <= charge_period_start
                     OR billing_account_id = provider_name
                     OR starts_with(billing_account_id, 'OWNCOST-DAILY-'))))",
    )
    .bind(start)
    .bind(end)
    .fetch_one(connection)
    .await?;
    ensure!(
        !overlap,
        "Overlapping or ambiguous historical charges for {first} through {last}"
    );
    Ok(())
}
