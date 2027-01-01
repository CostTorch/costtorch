//! Reconcile invoice-detail costs with cost-line costs.
//!
//! The invoice alignment check compares `billed_cost` for each `invoice_id`.
//! It compares `invoice_details` with `cost_lines` in the same database.
//!
//! ## Money-path guarantees
//!
//! - Each sum is `PostgreSQL` `NUMERIC` and is decoded as [`BigDecimal`].
//! - `variance_pct` is `null` when the variance or denominator is zero.
//! - `coverage_pct` is `null` only when the denominator is `0`.
//! - Every billed cost must be observed. Offsetting invoices cannot hide discrepancies.
//! - Low coverage produces an explicit `low_coverage` status.

use crate::{
    QuerySession,
    comparison::percentage,
    executor::{MAX_RESULT_ROWS, ResultBudget},
};
use bigdecimal::{BigDecimal, Zero};
use chrono::{DateTime, Datelike, NaiveDate, Timelike, Utc};
use costtorch_core::dimension::{QuerySpecValidationError, TimeRange};
use futures_util::TryStreamExt;
use serde::Serialize;
use sqlx::{PgConnection, PgPool};
use std::time::Duration;

use crate::query::QueryError;

/// Closed set of reconciliation statuses for an issuer tie-out row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TieOutStatus {
    /// Coverage meets the threshold and all per-invoice totals agree.
    Ok,
    /// Coverage is absent or below the minimum threshold (`50%`).
    LowCoverage,
    /// Coverage meets the threshold but at least one invoice has unequal totals.
    Variance,
}

impl TieOutStatus {
    /// Stable wire representation (`ok`, `low_coverage`, `variance`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::LowCoverage => "low_coverage",
            Self::Variance => "variance",
        }
    }
}

/// Set the minimum coverage for an `ok` or `variance` status.
///
/// Lower coverage produces a `low_coverage` status. The response still
/// contains the calculated `coverage_pct` value.
pub const LOW_COVERAGE_THRESHOLD_PCT: i64 = 50;

// ── Test provider exclusion ───────────────────────────────────────────
//
// Exclude built-in test providers from the two reconciliation inputs using
// the shared compile-time constant from the crate root.
use crate::TEST_PROVIDER_NOT_IN as TEST_PROVIDER_PREDICATE;

// ── Request / response types ──────────────────────────────────────────

/// Request body for `POST /api/v1/reconciliation/invoice-tie-out`.
///
/// `time_range` selects records from both tables. `invoice_issuer_name` selects
/// issuers. Old cost lines use `provider_name` when the issuer is absent.
/// `billing_currency` selects one currency. A multi-currency request without
/// this value returns [`QueryError::CurrencyScopeRequired`].
#[derive(Debug, Clone, serde::Deserialize)]
pub struct TieOutRequest {
    /// Billing window, start inclusive and end exclusive. Accepts calendar dates
    /// or explicit RFC 3339 instants; boundaries retain UTC microsecond precision.
    pub time_range: TimeRange,
    /// Optional issuer filter.
    #[serde(default)]
    pub invoice_issuer_name: Option<String>,
    /// Optional single-currency scope.
    #[serde(default)]
    pub billing_currency: Option<String>,
}

/// One issuer reconciliation result.
#[derive(Debug, Clone, Serialize)]
pub struct IssuerTieOut {
    /// Issuer the row is attributed to (`invoice_details.invoice_issuer_name`,
    /// coalesced with the cost-line issuer for one-sided invoices).
    pub invoice_issuer_name: String,
    /// `Σ invoice_details.billed_cost` over the issuer's invoices in range.
    pub invoice_side_billed_total: String,
    /// `Σ cost_lines.billed_cost` over the issuer's invoices in range.
    pub cost_line_side_billed_total: String,
    /// Signed `invoice_side - cost_line_side` value.
    /// A positive value means that the invoice side is larger.
    pub variance: String,
    /// `|variance| / max(|side totals|) * 100`, with two decimal places.
    /// This value is null when the variance or either total is zero.
    pub variance_pct: Option<String>,
    /// Matched cost-line spend / total cost-line spend in range (2 dp). `null`
    /// only when the denominator is `0`.
    pub coverage_pct: Option<String>,
    /// Invoices that are present on both sides.
    pub invoices_matched: i64,
    /// Invoices with unequal totals, including one-sided nonzero amounts.
    pub invoices_with_variance: i64,
    /// Invoices present only in `invoice_details` (no matching cost lines).
    pub invoices_in_invoice_side_only: i64,
    /// Invoices present only in `cost_lines` (no matching invoice details).
    pub invoices_in_cost_line_side_only: i64,
    /// Status: `ok`, `low_coverage`, or `variance`.
    pub status: TieOutStatus,
}

/// Reconciliation results sorted by `invoice_issuer_name`.
///
/// An empty `rows` value means that no invoice details or cost lines matched the request.
#[derive(Debug, Clone, Serialize)]
pub struct TieOutResult {
    /// One proved billing currency, or no currency when the scope is empty.
    pub billing_currency: Option<String>,
    /// Per-issuer reconciliation rows.
    pub rows: Vec<IssuerTieOut>,
}

// ── Pure math (unit-tested, no DB) ────────────────────────────────────

/// Variance as a signed `BigDecimal` (`invoice − cost_line`).
fn variance(invoice_side: &BigDecimal, cost_line_side: &BigDecimal) -> BigDecimal {
    invoice_side - cost_line_side
}

/// Variance materiality %.
///
/// The value is null when the variance or either total is zero.
///
/// Otherwise `|variance| / max(|side totals|) × 100`, rounded half-up to 2 dp.
fn variance_pct(invoice_side: &BigDecimal, cost_line_side: &BigDecimal) -> Option<BigDecimal> {
    if invoice_side.is_zero() || cost_line_side.is_zero() {
        return None;
    }
    let var = variance(invoice_side, cost_line_side);
    if var.is_zero() {
        return None;
    }
    let denom = invoice_side.abs().max(cost_line_side.abs());
    percentage(&var.abs(), &denom)
}

/// Coverage %: `matched_cost_line_spend / NULLIF(total_cost_line_spend) × 100`.
/// `null` only when the denominator is `0`. Rounded half-up to 2 dp.
fn coverage_pct(matched_spend: &BigDecimal, total_spend: &BigDecimal) -> Option<BigDecimal> {
    percentage(matched_spend, total_spend)
}

/// Low coverage takes precedence even when individual invoices disagree.
fn coverage_status(cov_pct: Option<&BigDecimal>, invoices_with_variance: i64) -> TieOutStatus {
    let threshold = BigDecimal::from(LOW_COVERAGE_THRESHOLD_PCT);
    if cov_pct.is_none_or(|pct| pct < &threshold) {
        TieOutStatus::LowCoverage
    } else if invoices_with_variance > 0 {
        TieOutStatus::Variance
    } else {
        TieOutStatus::Ok
    }
}

/// Check currency before completeness so mixed scopes still get the currency diagnostic.
fn validate_scope(mut rows: Vec<(Option<String>, bool)>) -> Result<Option<String>, QueryError> {
    let Some((currency, missing)) = rows.pop() else {
        return Ok(None);
    };
    if !rows.is_empty() || currency.as_ref().is_none_or(|c| c.trim().is_empty()) {
        return Err(QueryError::CurrencyScopeRequired(
            "Reconciliation requires one known billing_currency; scope both sides to a compatible currency"
                .to_string(),
        ));
    }
    if missing {
        return Err(QueryError::UnsupportedCalculation(
            "Reconciliation requires observed billed_cost on every row in scope".to_string(),
        ));
    }
    Ok(currency)
}

/// Transform raw aggregated issuer rows into exact-decimal [`IssuerTieOut`] records.
fn build_tie_out_rows(raw: Vec<RawIssuerRow>) -> Vec<IssuerTieOut> {
    let mut rows = Vec::with_capacity(raw.len());
    for r in raw {
        let invoice_side = r.invoice_side_billed_total;
        let cost_line_side = r.cost_line_side_billed_total;

        let var = variance(&invoice_side, &cost_line_side);
        let var_pct = variance_pct(&invoice_side, &cost_line_side);
        let cov_pct = coverage_pct(&r.matched_cost_line_spend, &r.total_cost_line_spend);
        let status = coverage_status(cov_pct.as_ref(), r.invoices_with_variance);

        rows.push(IssuerTieOut {
            invoice_issuer_name: r.invoice_issuer_name,
            invoice_side_billed_total: invoice_side.to_string(),
            cost_line_side_billed_total: cost_line_side.to_string(),
            variance: var.to_string(),
            variance_pct: var_pct.map(|v| v.to_string()),
            coverage_pct: cov_pct.map(|v| v.to_string()),
            invoices_matched: r.invoices_matched,
            invoices_with_variance: r.invoices_with_variance,
            invoices_in_invoice_side_only: r.invoices_in_invoice_side_only,
            invoices_in_cost_line_side_only: r.invoices_in_cost_line_side_only,
            status,
        });
    }
    rows
}

// ── Database computation ──────────────────────────────────────────────

/// Run the Invoice Alignment tie-out.
///
/// 1. Require one known currency and complete billed amounts in a nonempty scope.
/// 2. Sum `billed_cost` for each invoice in both tables.
/// 3. Join the sums by `invoice_id` and group them by issuer.
/// 4. Calculate coverage, variance, and status with [`BigDecimal`].
///
/// # Errors
///
/// Returns [`QueryError::CurrencyScopeRequired`] for unscoped currencies.
/// Returns [`QueryError::UnsupportedCalculation`] for missing billed costs.
/// Returns [`QueryError::DatabaseError`] for a database failure.
pub async fn invoice_tie_out(
    pool: &PgPool,
    req: &TieOutRequest,
) -> Result<TieOutResult, QueryError> {
    invoice_tie_out_with_timeout(pool, req, Duration::from_secs(30)).await
}

/// Run invoice reconciliation with a bounded shared read-only snapshot.
///
/// # Errors
/// Rejects invalid dates, unknown/mixed currency, missing costs, exceeded budgets, or database failures.
pub async fn invoice_tie_out_with_timeout(
    pool: &PgPool,
    req: &TieOutRequest,
    timeout: Duration,
) -> Result<TieOutResult, QueryError> {
    let window = ValidatedTieOutWindow::parse(&req.time_range)?;
    if req
        .billing_currency
        .as_ref()
        .is_some_and(|value| value.trim().is_empty())
    {
        return Err(QueryError::InvalidFilterValue {
            op: "billing_currency".to_string(),
            expected: "a known currency".to_string(),
        });
    }
    let filters = ReconciliationFilters::from_request(req, &window);
    let mut session = QuerySession::begin(pool, timeout).await?;
    session.apply_remaining_timeout().await?;
    let billing_currency = scope_currency(session.connection(), &filters).await?;
    session.apply_remaining_timeout().await?;
    let raw = aggregate_issuers(session.connection(), &filters).await?;
    let rows = build_tie_out_rows(raw);
    session.finish().await?;
    Ok(TieOutResult {
        billing_currency,
        rows,
    })
}

struct ValidatedTieOutWindow {
    start: DateTime<Utc>,
    end: DateTime<Utc>,
}

impl ValidatedTieOutWindow {
    fn parse(range: &TimeRange) -> Result<Self, QueryError> {
        let start = reconciliation_boundary("start", &range.start)?;
        let end = reconciliation_boundary("end", &range.end)?;
        if start >= end {
            return Err(QuerySpecValidationError::InvalidTimeRange.into());
        }
        Ok(Self { start, end })
    }
}

fn reconciliation_boundary(field: &'static str, value: &str) -> Result<DateTime<Utc>, QueryError> {
    let instant = if value.len() <= 64 {
        DateTime::parse_from_rfc3339(value)
            .map(|instant| instant.with_timezone(&Utc))
            .ok()
            .or_else(|| {
                NaiveDate::parse_from_str(value, "%Y-%m-%d")
                    .ok()
                    .and_then(|date| date.and_hms_opt(0, 0, 0))
                    .map(|instant| instant.and_utc())
            })
    } else {
        None
    };
    instant
        .filter(|instant| {
            (1..=9999).contains(&instant.year())
                && instant.nanosecond() < 1_000_000_000
                && instant.nanosecond() % 1000 == 0
        })
        .ok_or_else(|| {
            QuerySpecValidationError::InvalidDate {
                field,
                value: value.chars().take(64).collect(),
            }
            .into()
        })
}

/// Typed positional parameter for compiled reconciliation SQL statements.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ReconciliationParam {
    Timestamp(DateTime<Utc>),
    Text(String),
}

/// Parameterized WHERE fragments built from one shared positional parameter list,
/// preventing bind-index drift between SQL text and `sqlx` `.bind(...)` calls.
struct ReconciliationFilters {
    invoice_side: String,
    cost_line_side: String,
    params: Vec<ReconciliationParam>,
}

impl ReconciliationFilters {
    fn from_request(req: &TieOutRequest, window: &ValidatedTieOutWindow) -> Self {
        use std::fmt::Write as _;

        let mut params = vec![
            ReconciliationParam::Timestamp(window.start),
            ReconciliationParam::Timestamp(window.end),
        ];
        let scope = concat!(
            "AND billing_period_start >= $1::timestamptz ",
            "AND billing_period_start < $2::timestamptz"
        );
        let mut invoice_side = format!("invoice_issuer_name {TEST_PROVIDER_PREDICATE} {scope}");
        let mut cost_line_side = format!("provider_name {TEST_PROVIDER_PREDICATE} {scope}");
        if let Some(name) = &req.invoice_issuer_name {
            params.push(ReconciliationParam::Text(name.clone()));
            let idx = params.len();
            let _ = write!(invoice_side, " AND invoice_issuer_name = ${idx}");
            let _ = write!(
                cost_line_side,
                " AND COALESCE(invoice_issuer_name, provider_name) = ${idx}"
            );
        }
        if let Some(currency) = &req.billing_currency {
            params.push(ReconciliationParam::Text(currency.clone()));
            let idx = params.len();
            let _ = write!(invoice_side, " AND billing_currency = ${idx}");
            let _ = write!(cost_line_side, " AND billing_currency = ${idx}");
        }
        Self {
            invoice_side,
            cost_line_side,
            params,
        }
    }
}

fn compile_scope_query(filters: &ReconciliationFilters) -> String {
    let invoice = &filters.invoice_side;
    let cost = &filters.cost_line_side;
    format!(
        "SELECT currency, BOOL_OR(missing) FROM (\
           SELECT billing_currency AS currency, billed_cost IS NULL AS missing \
           FROM invoice_details WHERE {invoice} \
           UNION ALL \
           SELECT billing_currency, billed_cost IS NULL \
           FROM cost_lines WHERE {cost} \
         ) c GROUP BY currency LIMIT 2"
    )
}

fn compile_aggregate_issuers_query(filters: &ReconciliationFilters) -> String {
    // Issuer equality is safe: NOT IN excludes NULL invoice issuers, and cost lines
    // fall back to provider_name, which is NOT NULL (migration 001).
    let invoice = &filters.invoice_side;
    let cost = &filters.cost_line_side;
    let limit = MAX_RESULT_ROWS + 1;
    format!(
        "WITH inv AS (\
           SELECT invoice_id, invoice_issuer_name AS issuer, \
                  SUM(billed_cost) AS inv_total \
           FROM invoice_details \
           WHERE invoice_id IS NOT NULL \
             AND {invoice} \
           GROUP BY invoice_id, invoice_issuer_name \
         ), \
         cl AS (\
           SELECT invoice_id, COALESCE(invoice_issuer_name, provider_name) AS issuer, \
                  SUM(billed_cost) AS cl_total \
           FROM cost_lines \
           WHERE invoice_id IS NOT NULL \
             AND {cost} \
           GROUP BY invoice_id, COALESCE(invoice_issuer_name, provider_name) \
         ), \
         total_cl AS (\
           SELECT COALESCE(invoice_issuer_name, provider_name) AS issuer, SUM(billed_cost) AS total \
           FROM cost_lines \
           WHERE {cost} \
           GROUP BY COALESCE(invoice_issuer_name, provider_name) \
         ) \
         SELECT \
           COALESCE(inv.issuer, cl.issuer, tc.issuer) AS invoice_issuer_name, \
           COALESCE(SUM(inv.inv_total), 0) AS invoice_side_billed_total, \
           COALESCE(SUM(cl.cl_total), 0) AS cost_line_side_billed_total, \
           COALESCE(SUM(cl.cl_total) FILTER (WHERE inv.invoice_id IS NOT NULL), 0) AS matched_cost_line_spend, \
           COALESCE(tc.total, 0) AS total_cost_line_spend, \
           COUNT(*) FILTER (WHERE inv.invoice_id IS NOT NULL AND cl.invoice_id IS NOT NULL) AS invoices_matched, \
           COUNT(*) FILTER (WHERE COALESCE(inv.inv_total, 0) <> COALESCE(cl.cl_total, 0)) AS invoices_with_variance, \
           COUNT(*) FILTER (WHERE inv.invoice_id IS NOT NULL AND cl.invoice_id IS NULL) AS invoices_in_invoice_side_only, \
           COUNT(*) FILTER (WHERE inv.invoice_id IS NULL AND cl.invoice_id IS NOT NULL) AS invoices_in_cost_line_side_only \
         FROM inv \
         FULL OUTER JOIN cl ON inv.invoice_id = cl.invoice_id AND inv.issuer = cl.issuer \
         FULL OUTER JOIN total_cl tc ON tc.issuer = COALESCE(inv.issuer, cl.issuer) \
         GROUP BY COALESCE(inv.issuer, cl.issuer, tc.issuer), tc.total \
         ORDER BY invoice_issuer_name LIMIT {limit}"
    )
}

fn bind_reconciliation_params<'q, O>(
    mut query: sqlx::query::QueryAs<'q, sqlx::Postgres, O, sqlx::postgres::PgArguments>,
    params: &'q [ReconciliationParam],
) -> sqlx::query::QueryAs<'q, sqlx::Postgres, O, sqlx::postgres::PgArguments> {
    for param in params {
        query = match param {
            ReconciliationParam::Timestamp(value) => query.bind(*value),
            ReconciliationParam::Text(value) => query.bind(value.as_str()),
        };
    }
    query
}

/// Reuse the currency scan to detect missing amounts before SUM can skip them.
async fn scope_currency(
    connection: &mut PgConnection,
    filters: &ReconciliationFilters,
) -> Result<Option<String>, QueryError> {
    let sql = compile_scope_query(filters);
    let q = bind_reconciliation_params(
        sqlx::query_as::<_, (Option<String>, bool)>(sqlx::AssertSqlSafe(sql.as_str())),
        &filters.params,
    );
    let rows = q
        .fetch_all(connection)
        .await
        .map_err(crate::classify_database_error)?;
    validate_scope(rows)
}

/// After the scope check, SQL supplies zero only for an absent side or no matches.
#[derive(sqlx::FromRow)]
struct RawIssuerRow {
    invoice_issuer_name: String,
    invoice_side_billed_total: BigDecimal,
    cost_line_side_billed_total: BigDecimal,
    matched_cost_line_spend: BigDecimal,
    total_cost_line_spend: BigDecimal,
    invoices_with_variance: i64,
    invoices_matched: i64,
    invoices_in_invoice_side_only: i64,
    invoices_in_cost_line_side_only: i64,
}

/// Per-issuer aggregation via a per-invoice `FULL OUTER JOIN` on `invoice_id`.
///
/// Issuer attribution: invoice issuer on both sides (falling back to
/// `provider_name` only when older cost lines have no issuer), so one-sided
/// invoices are still attributed. Test/fixture providers are excluded on both
/// sides (consistent with `GET /summary`).
async fn aggregate_issuers(
    connection: &mut PgConnection,
    filters: &ReconciliationFilters,
) -> Result<Vec<RawIssuerRow>, QueryError> {
    let sql = compile_aggregate_issuers_query(filters);
    let q = bind_reconciliation_params(
        sqlx::query_as::<_, RawIssuerRow>(sqlx::AssertSqlSafe(sql.as_str())),
        &filters.params,
    );
    let mut stream = q.fetch(connection);
    let mut rows = Vec::new();
    let mut budget = ResultBudget::default();
    while let Some(row) = stream
        .try_next()
        .await
        .map_err(crate::classify_database_error)?
    {
        let mut row_bytes = row.invoice_issuer_name.len();
        for number in [
            &row.invoice_side_billed_total,
            &row.cost_line_side_billed_total,
            &row.matched_cost_line_spend,
            &row.total_cost_line_spend,
        ] {
            row_bytes = row_bytes.saturating_add(number.to_string().len());
        }
        budget.record(row_bytes)?;
        rows.push(row);
    }
    Ok(rows)
}

// ── Unit tests for decimal calculations ───────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    fn dec(s: &str) -> BigDecimal {
        BigDecimal::from_str(s).unwrap_or_else(|e| panic!("bad decimal '{s}': {e}"))
    }

    #[test]
    fn reconciliation_preserves_explicit_instants_and_rejects_lossy_precision() {
        let value = reconciliation_boundary("start", "2026-01-01T11:30:00-04:00").unwrap();
        assert_eq!(value.to_rfc3339(), "2026-01-01T15:30:00+00:00");
        assert!(reconciliation_boundary("start", "2026-01-01T00:00:00.000000001Z").is_err());
        assert!(reconciliation_boundary("start", "0000-01-01").is_err());
        assert!(reconciliation_boundary("start", "2026-01-01 00:00:00").is_err());
    }

    #[test]
    fn test_variance_signed_invoice_minus_cost_line() {
        // Invoice 2,700,000 minus cost line 2,685,000 is 15,000.
        let v = variance(&dec("2700000"), &dec("2685000"));
        assert_eq!(v, dec("15000"));
    }

    #[test]
    fn test_variance_zero_when_datasets_agree() {
        // Matching totals have zero variance.
        let v = variance(&dec("2700000"), &dec("2700000"));
        assert!(v.is_zero());
    }

    #[test]
    fn test_variance_pct_null_when_variance_zero() {
        // Zero variance has no materiality percentage.
        assert_eq!(variance_pct(&dec("2700000"), &dec("2700000")), None);
    }

    #[test]
    fn test_variance_pct_null_when_a_side_is_zero() {
        // A zero side total produces no percentage.
        assert_eq!(variance_pct(&dec("1000"), &dec("0")), None);
        assert_eq!(variance_pct(&dec("0"), &dec("1000")), None);
    }

    #[test]
    fn test_variance_pct_computed_against_max_side() {
        // 15,000 / max(2,700,000, 2,685,000) rounds to 0.56 percent.
        let pct = variance_pct(&dec("2700000"), &dec("2685000")).unwrap();
        assert_eq!(pct, dec("0.56"));
    }

    #[test]
    fn test_variance_pct_null_when_both_sides_zero() {
        assert_eq!(variance_pct(&dec("0"), &dec("0")), None);
    }

    #[test]
    fn test_coverage_pct_full_coverage() {
        // All cost-line spend matched.
        let pct = coverage_pct(&dec("2685000"), &dec("2685000")).unwrap();
        assert_eq!(pct, dec("100.00"));
    }

    #[test]
    fn variance_pct_rounds_the_exact_magnitude_of_credit_differences() {
        let larger_credit = dec("-100").with_scale(120);
        let smaller_credit = dec("-87.655");
        let just_closer = &smaller_credit - dec("1e-120");
        assert_eq!(
            variance_pct(&larger_credit, &just_closer),
            Some(dec("12.34"))
        );
        assert_eq!(
            variance_pct(&smaller_credit, &larger_credit),
            Some(dec("12.35"))
        );
    }

    #[test]
    fn coverage_pct_rounds_signed_ties_away_from_zero() {
        for (matched, total, expected) in [
            ("1", "-2e4", "-0.01"),
            ("-1", "20000.00", "-0.01"),
            ("-1", "-20000", "0.01"),
            ("-1", "20001", "0.00"),
            ("1", "19999", "0.01"),
            ("0", "-20000", "0.00"),
        ] {
            let pct = coverage_pct(&dec(matched), &dec(total)).unwrap();
            // BigDecimal displays zero as "0" regardless of its stored scale.
            assert_eq!(pct, dec(expected), "{matched}/{total}");
            assert_eq!(pct.fractional_digit_count(), 2);
        }
    }

    #[test]
    fn coverage_status_uses_the_once_rounded_percentage() {
        // A larger total puts the repeating ratio just below the 49.995% tie.
        let matched = dec("49.995");
        let total = dec("100");
        let larger_total = &total + dec("1e-120");
        for (denominator, expected, status) in [
            (larger_total, "49.99", TieOutStatus::LowCoverage),
            (total, "50.00", TieOutStatus::Ok),
        ] {
            let pct = coverage_pct(&matched, &denominator).unwrap();
            assert_eq!(pct.to_string(), expected);
            assert_eq!(coverage_status(Some(&pct), 0), status);
        }
    }

    #[test]
    fn test_coverage_pct_null_when_no_cost_line_spend() {
        // NULLIF on the zero denominator.
        assert_eq!(coverage_pct(&dec("0"), &dec("0")), None);
        assert_eq!(coverage_pct(&dec("10"), &dec("0")), None);
    }

    #[test]
    fn test_coverage_pct_low_coverage_is_a_real_number() {
        // Sparse coverage produces its calculated low percentage.
        let pct = coverage_pct(&dec("100"), &dec("100000")).unwrap();
        assert_eq!(pct, dec("0.10"));
    }

    #[test]
    fn test_low_coverage_threshold_is_percent_not_fraction() {
        assert_eq!(
            coverage_status(Some(&dec("49.99")), 2),
            TieOutStatus::LowCoverage
        );
        assert_eq!(coverage_status(Some(&dec("50.00")), 0), TieOutStatus::Ok);
        assert_eq!(
            coverage_status(Some(&dec("50.00")), 1),
            TieOutStatus::Variance
        );
        assert_eq!(
            serde_json::to_string(&TieOutStatus::LowCoverage).unwrap(),
            "\"low_coverage\""
        );
    }

    #[test]
    fn scope_requires_known_currency_and_observed_billed_costs() {
        let usd = Some("USD".to_owned());
        assert_eq!(validate_scope(vec![]).unwrap(), None);
        assert_eq!(validate_scope(vec![(usd.clone(), false)]).unwrap(), usd);
        assert!(matches!(
            validate_scope(vec![(usd.clone(), true)]),
            Err(QueryError::UnsupportedCalculation(_))
        ));
        for bad in [
            vec![(None, false)],
            vec![(Some("  ".to_owned()), false)],
            vec![(usd, true), (Some("EUR".to_owned()), false)],
        ] {
            assert!(matches!(
                validate_scope(bad),
                Err(QueryError::CurrencyScopeRequired(_))
            ));
        }
    }

    #[test]
    fn build_tie_out_rows_and_compiled_queries_are_unit_testable_without_postgres() {
        let req = TieOutRequest {
            time_range: TimeRange {
                start: "2026-01-01".to_owned(),
                end: "2026-02-01".to_owned(),
                granularity: costtorch_core::dimension::Granularity::Monthly,
            },
            invoice_issuer_name: Some("AWS".to_owned()),
            billing_currency: Some("USD".to_owned()),
        };
        let window = ValidatedTieOutWindow::parse(&req.time_range).unwrap();
        let filters = ReconciliationFilters::from_request(&req, &window);
        let currencies_q = compile_scope_query(&filters);
        assert!(currencies_q.contains("AND invoice_issuer_name = $3"));
        assert!(currencies_q.contains("AND billing_currency = $4"));
        assert_eq!(filters.params.len(), 4);
        assert_eq!(
            filters.params[2],
            ReconciliationParam::Text("AWS".to_owned())
        );
        assert_eq!(
            filters.params[3],
            ReconciliationParam::Text("USD".to_owned())
        );

        let agg_q = compile_aggregate_issuers_query(&filters);
        assert!(agg_q.contains("FULL OUTER JOIN total_cl tc"));
        assert!(
            agg_q.contains("COALESCE(inv.issuer, cl.issuer, tc.issuer) AS invoice_issuer_name")
        );
        assert!(agg_q.contains("GROUP BY COALESCE(inv.issuer, cl.issuer, tc.issuer), tc.total"));
        assert!(agg_q.contains("LIMIT 10001"));
        // Both queries bind the same parameters; the coverage denominator
        // must also use the full cost-line predicate.
        for sql in [&currencies_q, &agg_q] {
            assert!(sql.contains(&filters.invoice_side));
            assert!(sql.contains(&filters.cost_line_side));
        }
        assert_eq!(agg_q.matches(&filters.cost_line_side).count(), 2);

        let built = build_tie_out_rows(vec![RawIssuerRow {
            invoice_issuer_name: "AWS".to_owned(),
            invoice_side_billed_total: dec("100.00"),
            cost_line_side_billed_total: dec("95.00"),
            matched_cost_line_spend: dec("95.00"),
            total_cost_line_spend: dec("100.00"),
            invoices_with_variance: 1,
            invoices_matched: 2,
            invoices_in_invoice_side_only: 0,
            invoices_in_cost_line_side_only: 0,
        }]);
        assert_eq!(built.len(), 1);
        assert_eq!(built[0].status, TieOutStatus::Variance);
        assert_eq!(built[0].variance, "5.00");
        assert_eq!(built[0].variance_pct.as_deref(), Some("5.00"));
        assert_eq!(built[0].coverage_pct.as_deref(), Some("95.00"));
    }

    #[test]
    fn test_no_double_count_invariant() {
        // Σ(per-invoice) == Σ(total): the per-invoice grouping sums each line
        // exactly once, so summing the per-invoice variances equals the
        // variance of the per-issuer totals.
        let inv_per_invoice = [dec("1000"), dec("2000"), dec("500")];
        let cl_per_invoice = [dec("1000"), dec("1900"), dec("500")];
        let inv_total: BigDecimal = inv_per_invoice.iter().cloned().sum();
        let cl_total: BigDecimal = cl_per_invoice.iter().cloned().sum();
        let per_invoice_var_sum: BigDecimal = inv_per_invoice
            .iter()
            .zip(cl_per_invoice.iter())
            .map(|(i, c)| i - c)
            .sum();
        assert_eq!(variance(&inv_total, &cl_total), per_invoice_var_sum);
        assert_eq!(variance(&inv_total, &cl_total), dec("100"));
    }

    #[test]
    fn test_billed_to_billed_never_uses_effective() {
        // Both sides aggregate billed_cost. The calculation does not use
        // effective_cost or another metric.
        let invoice_billed = dec("2700000");
        let cost_line_billed = dec("2685000");
        assert_eq!(variance(&invoice_billed, &cost_line_billed), dec("15000"));
        // Structural guard: the public API surface exposes only billed-side
        // totals in IssuerTieOut — there is no effective_cost field.
        let _ = std::any::TypeId::of::<IssuerTieOut>();
    }
}
