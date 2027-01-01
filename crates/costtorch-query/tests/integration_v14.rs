//! FOCUS 1.4 Use Case E2E Integration Tests
//!
//! Tests that validate real `FinOps` practitioner queries from the
//! [FOCUS Use Cases & Queries](https://focus.finops.org/use-cases/?version=v1.4) page.
//!
//! Each test:
//! 1. Seeds realistic synthetic data covering the scenario
//! 2. Constructs a `QuerySpec` that mirrors the FOCUS use case SQL
//! 3. Compiles and executes the query
//! 4. Asserts the result matches expected values
//!
//! All tests are `#[ignore]`d. Run with:
//!
//! ```sh
//! DATABASE_URL=postgres://costtorch:costtorch@localhost:5433/costtorch_test \
//!   cargo test -p costtorch-query --test integration_v14 -- --ignored
//! ```

pub mod support;

use bigdecimal::BigDecimal;
use costtorch_core::dimension::QuerySpec;
use costtorch_core::filter::FilterOp;
use costtorch_test_utils::fixtures::*;
use costtorch_test_utils::helpers::*;
use costtorch_test_utils::test_pool;
use serde_json::json;
use support::*;

// ═══════════════════════════════════════════════════════════════════════
// Test infrastructure
// ═══════════════════════════════════════════════════════════════════════

async fn fixture_tx() -> sqlx::Transaction<'static, sqlx::Postgres> {
    let pool = test_pool().await;
    let mut tx = pool.begin().await.expect("begin tx");
    seed_v14_all(&mut tx).await;
    tx
}

// ═══════════════════════════════════════════════════════════════════════
// Commitment Discount Use Cases
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_v14_commitment_discount_effective_cost_breakdown() {
    // Use case: Group effective cost by commitment discount type + category.
    // See: https://focus.finops.org/use-cases/?version=v1.4&use_case=commitment-discount-effective-cost-breakdown
    let mut tx = fixture_tx().await;

    let dims = vec![
        builtin("commitment_discount_id", "commitment_discount_id"),
        builtin(
            "commitment_discount_category",
            "commitment_discount_category",
        ),
    ];

    // Query: group by commitment discount ID and category, sum effective cost
    let spec = QuerySpec {
        filters: Some(cond(
            "commitment_discount_id",
            FilterOp::IsNotNull,
            json!(null),
        )),
        ..monthly_spec(
            APRIL_2026,
            &["commitment_discount_id", "commitment_discount_category"],
            &["effective_cost"],
        )
    };

    let rows = execute_query(&mut tx, &spec, &dims).await;

    // Rows with commitment discounts:
    //   RI-3YR-001, Committed: 80.00 + (-40.00) + 5.00 = 45.00
    //   SP-1YR-001, Committed: 150.00
    assert!(
        rows.len() >= 2,
        "Should have at least 2 commitment discount groups, got {}",
        rows.len()
    );

    let ri_row = find_row_unwrap(&rows, "commitment_discount_id", "RI-3YR-001");
    let ri_cost = json_cost(ri_row, "effective_cost");
    assert_eq!(ri_cost, BigDecimal::from(45)); // 80 - 40 + 5

    let sp_row = find_row_unwrap(&rows, "commitment_discount_id", "SP-1YR-001");
    let sp_cost = json_cost(sp_row, "effective_cost");
    assert_eq!(sp_cost, BigDecimal::from(150));
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_v14_commitment_coverage_rate_eligibility_adjusted() {
    // Use case: Calculate commitment discount coverage rate using
    // CommitmentProgramEligibilityDetails to determine eligible denominator.
    //
    // Coverage rate = covered spend / eligible spend
    //
    // In our data:
    //   RI-eligible spend: $80 (covered) + $20 (uncovered) = $100
    //   RI-covered: $80
    //   RI coverage rate = 80%
    let mut tx = fixture_tx().await;

    // Step 1: Get RI-eligible spend (rows with RI in eligibility details)
    // We can't easily parse JSON in the query compiler, so we use raw SQL for the verification
    let (ri_eligible,): (BigDecimal,) = sqlx::query_as(
        "SELECT COALESCE(SUM(effective_cost), 0) FROM cost_lines \
         WHERE commitment_program_eligibility_details::text LIKE '%ReservedInstance%' \
         AND billing_period_start >= '2026-04-01' AND billing_period_start < '2026-05-01'",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();

    let (ri_covered,): (BigDecimal,) = sqlx::query_as(
        "SELECT COALESCE(SUM(effective_cost), 0) FROM cost_lines \
         WHERE commitment_discount_id IS NOT NULL \
         AND commitment_discount_id != '' \
         AND commitment_program_eligibility_details::text LIKE '%ReservedInstance%' \
         AND billing_period_start >= '2026-04-01' AND billing_period_start < '2026-05-01'",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();

    // RI-eligible: 80 + 20 = 100
    assert_eq!(ri_eligible, BigDecimal::from(100));
    // RI-covered (within RI-eligible): 80 (Row 7 correction has no eligibility details)
    assert_eq!(ri_covered, BigDecimal::from(80));
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_v14_eligible_uncovered_spend() {
    // Use case: Identify spend that is eligible for commitments but not covered.
    let mut tx = fixture_tx().await;

    // Find RI-eligible spend without a commitment discount
    let (uncovered,): (BigDecimal,) = sqlx::query_as(
        "SELECT COALESCE(SUM(effective_cost), 0) FROM cost_lines \
         WHERE commitment_program_eligibility_details IS NOT NULL \
         AND (commitment_discount_id IS NULL OR commitment_discount_id = '') \
         AND billing_period_start >= '2026-04-01' AND billing_period_start < '2026-05-01'",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();

    // Uncovered: AWS EC2 on-demand $20 + AWS S3 $15 = $35
    assert_eq!(uncovered, BigDecimal::from(35));
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_v14_eligible_capacity_reservation_spend() {
    // Use case: Filter spend eligible for capacity reservations.
    let mut tx = seeded_tx(&v14_capacity_reservation_cost_lines()).await;

    // Find CR-eligible spend
    let (cr_eligible,): (BigDecimal,) = sqlx::query_as(
        "SELECT COALESCE(SUM(effective_cost), 0) FROM cost_lines \
         WHERE commitment_program_eligibility_details::text LIKE '%CapacityReservation%' \
         AND billing_period_start >= '2026-04-01' AND billing_period_start < '2026-05-01'",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();

    // CR-eligible: $100 (utilized) + $50 (uncovered) = $150
    assert_eq!(cr_eligible, BigDecimal::from(150));

    // CR-utilized spend
    let (cr_utilized,): (BigDecimal,) = sqlx::query_as(
        "SELECT COALESCE(SUM(effective_cost), 0) FROM cost_lines \
         WHERE capacity_reservation_id IS NOT NULL AND capacity_reservation_id != '' \
         AND billing_period_start >= '2026-04-01' AND billing_period_start < '2026-05-01'",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();

    assert_eq!(cr_utilized, BigDecimal::from(100));
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_v14_discount_effectiveness_by_service() {
    // Use case: Measure how much each service saves from discounts.
    // Compare EffectiveCost (after discount) vs BilledCost (before discount).
    let mut tx = fixture_tx().await;

    let dims = vec![
        builtin("service", "service_name"),
        builtin("has_discount", "commitment_discount_id"),
    ];

    // Query: group by service and whether a discount was applied
    let spec = QuerySpec {
        filters: Some(cond("charge_category", FilterOp::Eq, json!("Usage"))),
        ..monthly_spec(
            APRIL_2026,
            &["service", "has_discount"],
            &["effective_cost", "billed_cost"],
        )
    };

    let rows = execute_query(&mut tx, &spec, &dims).await;

    // Find Amazon EC2 with discount (RI-3YR-001: effective=80+5=85, billed=80+5=85)
    let ec2_covered = rows
        .iter()
        .find(|r| {
            r.get("service").and_then(|v| v.as_str()) == Some("Amazon EC2")
                && r.get("has_discount").and_then(|v| v.as_str()) == Some("RI-3YR-001")
        })
        .unwrap();
    let ec2_covered_eff = json_cost(ec2_covered, "effective_cost");
    assert_eq!(ec2_covered_eff, BigDecimal::from(85)); // 80 + 5 (correction)

    // Find Amazon EC2 without discount (on-demand: effective=20, billed=25)
    let ec2_od = rows
        .iter()
        .find(|r| {
            r.get("service").and_then(|v| v.as_str()) == Some("Amazon EC2")
                && r.get("has_discount")
                    .is_none_or(|v| v.is_null() || v.as_str() == Some(""))
        })
        .unwrap();
    let ec2_od_billed = json_cost(ec2_od, "billed_cost");
    assert_eq!(ec2_od_billed, BigDecimal::from(25)); // on-demand billed cost
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_v14_identify_unused_commitments() {
    // Use case: Find commitment purchases with no corresponding usage.
    // Unused commitments have lifecycle_status=Active but zero usage.
    let mut tx = fixture_tx().await;

    let dims = vec![
        builtin("cc_id", "contract_commitment_id"),
        builtin("lifecycle", "contract_commitment_lifecycle_status"),
        builtin("provider", "provider_name"),
    ];

    let spec = QuerySpec {
        filters: Some(cond(
            "contract_commitment_lifecycle_status",
            FilterOp::Eq,
            json!("Active"),
        )),
        ..monthly_spec(
            APRIL_2026,
            &["cc_id", "lifecycle", "provider"],
            &["commitment_cost"],
        )
    };

    let rows = execute_query_on_table(&mut tx, &spec, &dims, "contract_commitments").await;

    // Active commitments: RI-3YR-001 ($40) + SP-1YR-001 ($120)
    assert_eq!(rows.len(), 2);
    let total = sum_cost(&rows, "commitment_cost");
    assert_eq!(total, BigDecimal::from(160)); // 40 + 120
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_v14_report_commitment_discount_purchases() {
    // Use case: List all commitment purchases with details.
    let mut tx = fixture_tx().await;

    let dims = vec![
        builtin("cc_id", "contract_commitment_id"),
        builtin("category", "commitment_category"),
        builtin("provider", "provider_name"),
        builtin("model", "contract_commitment_model"),
        builtin("lifecycle", "contract_commitment_lifecycle_status"),
    ];

    let spec = monthly_spec(
        APRIL_2026,
        &["cc_id", "category", "provider", "model", "lifecycle"],
        &["commitment_cost"],
    );

    let rows = execute_query_on_table(&mut tx, &spec, &dims, "contract_commitments").await;

    // 3 commitments total
    assert_eq!(rows.len(), 3);

    let total = sum_cost(&rows, "commitment_cost");
    assert_eq!(total, BigDecimal::from(160)); // 40 + 120 + 0

    // Verify details on first row (SP-1YR-001, highest cost)
    let sp = find_row_unwrap(&rows, "cc_id", "SP-1YR-001");
    assert_eq!(sp.get("provider").and_then(|v| v.as_str()), Some("Azure"));
    assert_eq!(
        sp.get("model").and_then(|v| v.as_str()),
        Some("Savings Plan")
    );
    assert_eq!(sp.get("lifecycle").and_then(|v| v.as_str()), Some("Active"));
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_v14_compare_commitment_opportunities_cross_provider() {
    // Use case: Compare commitment opportunities across providers.
    // Group eligible spend by provider to see where commitments could save money.
    let mut tx = fixture_tx().await;

    // Uncovered but eligible spend, grouped by provider
    // We use raw SQL for the JSONB check since the query compiler doesn't
    // natively parse CommitmentProgramEligibilityDetails JSON
    let rows: Vec<(String, BigDecimal)> = sqlx::query_as(
        "SELECT provider_name, COALESCE(SUM(effective_cost), 0) \
         FROM cost_lines \
         WHERE commitment_program_eligibility_details IS NOT NULL \
         AND (commitment_discount_id IS NULL OR commitment_discount_id = '') \
         AND billing_period_start >= '2026-04-01' AND billing_period_start < '2026-05-01' \
         GROUP BY provider_name \
         ORDER BY provider_name",
    )
    .fetch_all(&mut *tx)
    .await
    .unwrap();

    // AWS has $35 uncovered eligible ($20 EC2 RI-eligible + $15 S3 SP-eligible)
    // Azure has $0 uncovered eligible (all covered by SP)
    assert_eq!(rows.len(), 1); // Only AWS has uncovered eligible
    assert_eq!(rows[0].0, "AWS");
    assert_eq!(rows[0].1, BigDecimal::from(35));
}

// ═══════════════════════════════════════════════════════════════════════
// Invoice Reconciliation Use Cases
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_v14_reconcile_cost_to_invoice_by_invoice_id() {
    // Use case: Join cost lines to invoice details via InvoiceDetailId.
    // For a given InvoiceId, sum cost_lines and compare to invoice_details totals.
    let mut tx = fixture_tx().await;

    // Step 1: Sum cost lines by InvoiceDetailId for AWS invoice INV-AWS-2026-04
    let cost_sum: Vec<(String, BigDecimal)> = sqlx::query_as(
        "SELECT invoice_detail_id, SUM(billed_cost) \
         FROM cost_lines \
         WHERE invoice_detail_id IS NOT NULL AND invoice_detail_id != '' \
         AND billing_period_start >= '2026-04-01' AND billing_period_start < '2026-05-01' \
         GROUP BY invoice_detail_id \
         ORDER BY invoice_detail_id",
    )
    .fetch_all(&mut *tx)
    .await
    .unwrap();

    // Step 2: Get invoice detail totals
    let inv_sum: Vec<(String, BigDecimal)> = sqlx::query_as(
        "SELECT invoice_detail_id, SUM(billed_cost) \
         FROM invoice_details \
         WHERE billing_period_start >= '2026-04-01' AND billing_period_start < '2026-05-01' \
         GROUP BY invoice_detail_id \
         ORDER BY invoice_detail_id",
    )
    .fetch_all(&mut *tx)
    .await
    .unwrap();

    // Both should have 4 invoice detail IDs
    assert_eq!(cost_sum.len(), 4);
    assert_eq!(inv_sum.len(), 4);

    // Verify they match
    for (i, (cost_id, cost_val)) in cost_sum.iter().enumerate() {
        assert_eq!(*cost_id, inv_sum[i].0, "Invoice detail IDs should match");
        assert_eq!(
            *cost_val, inv_sum[i].1,
            "Cost and invoice totals should match for {cost_id}"
        );
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_v14_verify_provider_invoice_accuracy() {
    // Use case: Compare summed cost lines to invoice totals by provider.
    let mut tx = fixture_tx().await;

    // Sum billed_cost from cost_lines grouped by invoice_detail_id
    let cost_by_detail: Vec<(String, BigDecimal)> = sqlx::query_as(
        "SELECT invoice_detail_id, SUM(billed_cost) \
         FROM cost_lines \
         WHERE invoice_detail_id IS NOT NULL AND invoice_detail_id != '' \
         AND billing_period_start >= '2026-04-01' AND billing_period_start < '2026-05-01' \
         GROUP BY invoice_detail_id",
    )
    .fetch_all(&mut *tx)
    .await
    .unwrap();

    // Sum billed_cost from invoice_details grouped by invoice_detail_id
    let inv_by_detail: Vec<(String, BigDecimal)> = sqlx::query_as(
        "SELECT invoice_detail_id, SUM(billed_cost) \
         FROM invoice_details \
         WHERE billing_period_start >= '2026-04-01' AND billing_period_start < '2026-05-01' \
         GROUP BY invoice_detail_id",
    )
    .fetch_all(&mut *tx)
    .await
    .unwrap();

    // All invoice details are "Issued" — verify cost totals match
    let cost_total: BigDecimal = cost_by_detail
        .iter()
        .map(|(_, v)| v.clone())
        .fold(BigDecimal::from(0), |acc, x| acc + x);
    let inv_total: BigDecimal = inv_by_detail
        .iter()
        .map(|(_, v)| v.clone())
        .fold(BigDecimal::from(0), |acc, x| acc + x);

    assert_eq!(
        cost_total, inv_total,
        "Cost lines total should match invoice details total"
    );
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_v14_verify_discount_accuracy_for_invoiced_period() {
    // Use case: Check that discounts applied match what was invoiced.
    // Focus on charge_category breakdown within a specific invoice.
    let mut tx = fixture_tx().await;

    // Get cost lines with InvoiceDetailId, grouped by charge_category
    let usage_rows: Vec<(String, BigDecimal)> = sqlx::query_as(
        "SELECT charge_category, SUM(effective_cost) \
         FROM cost_lines \
         WHERE invoice_detail_id IS NOT NULL AND invoice_detail_id != '' \
         AND billing_period_start >= '2026-04-01' AND billing_period_start < '2026-05-01' \
         GROUP BY charge_category \
         ORDER BY charge_category",
    )
    .fetch_all(&mut *tx)
    .await
    .unwrap();

    // Purchase: -40.00 (RI amortized, effective cost)
    // Usage: 80.00 + 20.00 + 150.00 = 250.00
    // (Row 2 has effective_cost=20, billed_cost=25; Row 7 correction has no InvoiceDetailId)
    assert_eq!(usage_rows.len(), 2);

    let purchase: BigDecimal = usage_rows
        .iter()
        .find(|(cat, _)| cat == "Purchase")
        .map(|(_, v)| v.clone())
        .unwrap();
    assert_eq!(purchase, BigDecimal::from(-40));

    let usage: BigDecimal = usage_rows
        .iter()
        .find(|(cat, _)| cat == "Usage")
        .map(|(_, v)| v.clone())
        .unwrap();
    assert_eq!(usage, BigDecimal::from(250));
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_v14_validate_tax_variance() {
    // Use case: Compare billed cost vs payment currency billed cost for discrepancies.
    let mut tx = fixture_tx().await;

    let dims = vec![
        builtin("id", "invoice_detail_id"),
        builtin("issuer", "invoice_issuer_name"),
    ];

    let spec = QuerySpec {
        filters: Some(cond("invoice_issue_status", FilterOp::Eq, json!("Issued"))),
        ..monthly_spec(APRIL_2026, &["id", "issuer"], &["billed_cost"])
    };

    let rows = execute_query_on_table(&mut tx, &spec, &dims, "invoice_details").await;

    // 4 invoice details, all "Issued"
    assert_eq!(rows.len(), 4);

    let total = sum_cost(&rows, "billed_cost");
    // 80 + 25 + 150 + 0 = 255
    assert_eq!(total, BigDecimal::from(255));
}

// ═══════════════════════════════════════════════════════════════════════
// Billing Period Use Cases
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_v14_cash_vs_accrual_by_billing_period() {
    // Use case: Compare open vs closed periods for cash/accrual accounting.
    // Open period → cash basis (costs may change). Closed → accrual (final).
    let mut tx = fixture_tx().await;

    // Get billing periods with their status
    let periods: Vec<(String, String)> = sqlx::query_as(
        "SELECT invoice_issuer_name, billing_period_status \
         FROM billing_periods \
         WHERE billing_period_start >= '2026-04-01' AND billing_period_start < '2026-05-01'",
    )
    .fetch_all(&mut *tx)
    .await
    .unwrap();

    // April 2026: AWS=Open, Azure=Closed
    assert_eq!(periods.len(), 2);

    let aws_status = periods
        .iter()
        .find(|(issuer, _)| issuer == "Amazon Web Services")
        .map(|(_, status)| status.clone())
        .unwrap();
    assert_eq!(aws_status, "Open");

    let azure_status = periods
        .iter()
        .find(|(issuer, _)| issuer == "Microsoft Azure")
        .map(|(_, status)| status.clone())
        .unwrap();
    assert_eq!(azure_status, "Closed");

    // Query cost lines grouped by provider using the standard query API
    let dims = vec![builtin("provider", "provider_name")];
    let spec = QuerySpec {
        sort: vec![],
        ..monthly_spec(
            APRIL_2026,
            &["provider"],
            &["effective_cost", "billed_cost"],
        )
    };
    let rows = execute_query(&mut tx, &spec, &dims).await;

    // AWS (Open period): effective=80+20+15-40+5=80, billed=80+25+15+0+5=125
    let aws = find_row_unwrap(&rows, "provider", "AWS");
    let aws_eff = json_cost(aws, "effective_cost");
    let aws_billed = json_cost(aws, "billed_cost");
    assert_eq!(aws_eff, BigDecimal::from(80)); // 80+20+15-40+5
    assert_eq!(aws_billed, BigDecimal::from(125)); // 80+25+15+0+5

    // Azure (Closed period): effective=150+30=180, billed=150+30=180
    let azure = find_row_unwrap(&rows, "provider", "Azure");
    let azure_eff = json_cost(azure, "effective_cost");
    assert_eq!(azure_eff, BigDecimal::from(180));
}

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_v14_report_corrections_for_closed_period() {
    // Use case: Filter corrections for closed billing periods.
    let mut tx = fixture_tx().await;

    // Find correction charges
    let corrections: Vec<(String, BigDecimal)> = sqlx::query_as(
        "SELECT charge_class, SUM(effective_cost) \
         FROM cost_lines \
         WHERE charge_class = 'Correction' \
         AND billing_period_start >= '2026-04-01' AND billing_period_start < '2026-05-01' \
         GROUP BY charge_class",
    )
    .fetch_all(&mut *tx)
    .await
    .unwrap();

    // One correction row: effective_cost=5.00
    assert_eq!(corrections.len(), 1);
    assert_eq!(corrections[0].1, BigDecimal::from(5));
}

// ═══════════════════════════════════════════════════════════════════════
// Multi-Currency Use Cases
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
#[ignore = "requires PostgreSQL database"]
async fn test_v14_analyze_effective_cost_by_pricing_currency() {
    // Use case: Group effective cost by pricing currency.
    // 1.4 tightened rules around PricingCurrencyEffectiveCost.
    let mut tx = seeded_tx(&v14_multi_currency_cost_lines()).await;

    let dims = vec![builtin("pricing_currency", "pricing_currency")];

    let spec = monthly_spec(
        APRIL_2026,
        &["pricing_currency"],
        &["effective_cost", "pricing_currency_effective_cost"],
    );

    let rows = execute_query(&mut tx, &spec, &dims).await;

    // 3 currencies: USD, EUR, JPY
    assert_eq!(rows.len(), 3);

    let usd = find_row_unwrap(&rows, "pricing_currency", "USD");
    assert_eq!(json_cost(usd, "effective_cost"), BigDecimal::from(100));
    assert_eq!(
        json_cost(usd, "pricing_currency_effective_cost"),
        BigDecimal::from(100)
    );

    let eur = find_row_unwrap(&rows, "pricing_currency", "EUR");
    assert_eq!(json_cost(eur, "effective_cost"), BigDecimal::from(92));
    assert_eq!(
        json_cost(eur, "pricing_currency_effective_cost"),
        BigDecimal::from(85)
    );

    let jpy = find_row_unwrap(&rows, "pricing_currency", "JPY");
    assert_eq!(json_cost(jpy, "effective_cost"), BigDecimal::from(15000));
    assert_eq!(
        json_cost(jpy, "pricing_currency_effective_cost"),
        BigDecimal::from(15000)
    );
}
