//! Shared snapshot, denomination, decimal, and execution-budget enforcement.

use crate::{CompiledQuery, ExecutedQuery, MetricCoverage, QueryError, QueryParam};
use futures_util::TryStreamExt;
use serde_json::{Map, Value};
use sqlx::{PgPool, Postgres, Transaction, postgres::PgArguments, query::QueryScalar};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

/// Maximum rows returned by any bounded calculation or metadata query.
pub const MAX_RESULT_ROWS: usize = 10_000;
/// Fetch one extra input row so an incomplete comparison or allocation fails instead of truncating.
pub const INPUT_ROW_LIMIT: u64 = MAX_RESULT_ROWS as u64 + 1;
/// Maximum serialized byte size buffered for any bounded calculation result.
pub const MAX_RESULT_BYTES: usize = 16 * 1024 * 1024;
/// Maximum exact integer magnitude representable as an IEEE-754 double (`2^53 - 1`).
const MAX_SAFE_JS_INTEGER: u64 = 9_007_199_254_740_991;

/// Bounded row and serialized-byte accumulator shared across streaming query paths.
#[derive(Debug, Clone)]
pub struct ResultBudget {
    rows: usize,
    bytes: usize,
    max_rows: usize,
    max_bytes: usize,
}

impl Default for ResultBudget {
    fn default() -> Self {
        Self::new()
    }
}

impl ResultBudget {
    /// Create a budget enforcing the standard output caps (`10,000` rows, `16 MiB`).
    pub const fn new() -> Self {
        Self::with_limits(MAX_RESULT_ROWS, MAX_RESULT_BYTES)
    }

    /// Create a budget with explicit row and byte caps (for example, intermediate inputs).
    pub const fn with_limits(max_rows: usize, max_bytes: usize) -> Self {
        Self {
            rows: 0,
            bytes: 0,
            max_rows,
            max_bytes,
        }
    }

    /// Record one streamed row of `row_bytes` bytes, failing closed on row or byte cap.
    pub const fn record(&mut self, row_bytes: usize) -> Result<(), QueryError> {
        self.bytes = self.bytes.saturating_add(row_bytes);
        if self.rows == self.max_rows || self.bytes > self.max_bytes {
            return Err(QueryError::ResultLimitExceeded);
        }
        self.rows += 1;
        Ok(())
    }
}

/// Pure, DB-free tracker for proved calculation denominations and exact-number labeling.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct DenominationScope {
    denominations: BTreeMap<String, String>,
}

impl DenominationScope {
    pub fn clear(&mut self) {
        self.denominations.clear();
    }

    pub const fn map(&self) -> &BTreeMap<String, String> {
        &self.denominations
    }

    /// Record and verify cross-window consistency for a single proved denomination.
    pub fn record_optional(&mut self, column: &str, value: Option<&str>) -> Result<(), QueryError> {
        let Some(value) = value.filter(|v| !v.trim().is_empty()) else {
            return Err(QueryError::CurrencyScopeRequired(format!(
                "Calculations require one known {column}; filter to compatible denominations (no automatic conversion)"
            )));
        };
        self.record(column, value)
    }

    /// A value already established by the caller must match across windows.
    pub fn record(&mut self, column: &str, value: &str) -> Result<(), QueryError> {
        match self.denominations.get(column) {
            Some(previous) if previous != value => Err(QueryError::CurrencyScopeRequired(format!(
                "Calculation and comparison windows must use the same {column}"
            ))),
            Some(_) => Ok(()),
            None => {
                let _ = self
                    .denominations
                    .insert(column.to_owned(), value.to_owned());
                Ok(())
            }
        }
    }

    /// An empty input proves nothing; a nonempty input must prove one known value.
    pub fn validate_distinct_values(
        &mut self,
        column: &str,
        values: &[Option<String>],
    ) -> Result<(), QueryError> {
        match values {
            [] => Ok(()),
            [value] => self.record_optional(column, value.as_deref()),
            _ => self.record_optional(column, None),
        }
    }

    /// Estimate per-row serialized byte overhead of attaching proved denomination columns.
    pub fn byte_overhead(&self) -> usize {
        self.denominations
            .iter()
            .map(|(k, v)| k.len() + v.len() + 6)
            .sum()
    }

    /// Preserve exact decimals and unsafe JS integers as strings and attach proved denominations.
    pub fn label_rows(&self, rows: &mut [Map<String, Value>]) {
        for row in rows {
            stringify_exact_numbers(row);
            for (column, value) in &self.denominations {
                let _ = row.insert(column.clone(), Value::String(value.clone()));
            }
        }
    }
}

/// Convert exact-decimal metric values and integers beyond `2^53 - 1` into JSON strings
/// so downstream JSON/JS consumers never suffer IEEE-754 rounding.
pub fn stringify_exact_numbers(map: &mut Map<String, Value>) {
    for (name, value) in map {
        let Value::Number(number) = value else {
            continue;
        };
        if costtorch_core::metric::exact_decimal_result(name)
            || number
                .as_i64()
                .is_some_and(|n| n.unsigned_abs() > MAX_SAFE_JS_INTEGER)
        {
            *value = Value::String(number.to_string());
        }
    }
}

/// Bind compiled [`QueryParam`] values in positional order onto a scalar `SQLx` query.
pub fn bind_query_params<'q, O>(
    mut query: QueryScalar<'q, Postgres, O, PgArguments>,
    params: &'q [QueryParam],
) -> QueryScalar<'q, Postgres, O, PgArguments> {
    for param in params {
        query = match param {
            QueryParam::Text(value) => query.bind(value.as_str()),
            QueryParam::Numeric(value) => query.bind(value),
            QueryParam::Integer(value) => query.bind(*value),
            QueryParam::Bool(value) => query.bind(*value),
        };
    }
    query
}

/// One bounded read-only snapshot shared by every calculation path.
#[derive(Debug)]
pub struct QuerySession {
    transaction: Transaction<'static, Postgres>,
    denominations: DenominationScope,
    started: Instant,
    timeout: Duration,
}

impl QuerySession {
    /// Acquire a connection and begin a UTC repeatable-read calculation snapshot.
    ///
    /// # Errors
    /// Returns a timeout or a database error without losing its source.
    pub async fn begin(pool: &PgPool, timeout: Duration) -> Result<Self, QueryError> {
        let started = Instant::now();
        let mut transaction = tokio::time::timeout(timeout, pool.begin())
            .await
            .map_err(|_| QueryError::QueryTimeout { source: None })??;
        let _ = sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
            .execute(&mut *transaction)
            .await?;
        let _: String = sqlx::query_scalar("SELECT set_config('TimeZone', 'UTC', true)")
            .fetch_one(&mut *transaction)
            .await?;
        let mut session = Self {
            transaction,
            denominations: DenominationScope::default(),
            started,
            timeout,
        };
        session.apply_remaining_timeout().await?;
        Ok(session)
    }

    /// Begin an independent calculation while retaining the data snapshot.
    /// Comparisons and allocation checks within that calculation still share denominations.
    pub fn reset_denominations(&mut self) {
        self.denominations.clear();
    }

    /// Borrow the same snapshot for a specialized calculation.
    pub fn connection(&mut self) -> &mut sqlx::PgConnection {
        &mut self.transaction
    }

    /// The currencies and compatible units proved for this calculation.
    pub const fn denominations(&self) -> &BTreeMap<String, String> {
        self.denominations.map()
    }

    /// Commit the read-only snapshot after all calculation work succeeds.
    ///
    /// # Errors
    /// Returns a database error or an exhausted overall calculation deadline.
    pub async fn finish(self) -> Result<(), QueryError> {
        let _remaining = self.remaining()?;
        self.transaction
            .commit()
            .await
            .map_err(classify_database_error)
    }

    fn remaining(&self) -> Result<Duration, QueryError> {
        self.timeout
            .checked_sub(self.started.elapsed())
            .filter(|remaining| !remaining.is_zero())
            .ok_or(QueryError::QueryTimeout { source: None })
    }

    /// Refresh the statement timeout to the remaining overall calculation budget.
    ///
    /// # Errors
    /// Returns a timeout or configuration error.
    pub async fn apply_remaining_timeout(&mut self) -> Result<(), QueryError> {
        let remaining = self.remaining()?;
        let _: String = sqlx::query_scalar("SELECT set_config('statement_timeout', $1, true)")
            .bind(format!("{}ms", remaining.as_millis().max(1)))
            .fetch_one(&mut *self.transaction)
            .await
            .map_err(classify_database_error)?;
        Ok(())
    }

    /// Bind compiler-produced SQL in placeholder order under the remaining snapshot budget.
    async fn bound_scalar<'q, O>(
        &mut self,
        sql: &str,
        params: &'q [QueryParam],
    ) -> Result<QueryScalar<'q, Postgres, O, PgArguments>, QueryError>
    where
        (O,): for<'r> sqlx::FromRow<'r, sqlx::postgres::PgRow>,
    {
        self.apply_remaining_timeout().await?;
        Ok(bind_query_params(
            sqlx::query_scalar(sqlx::AssertSqlSafe(sql)),
            params,
        ))
    }

    /// Validate preconditions in the calculation snapshot before executing SQL.
    ///
    /// # Errors
    /// Rejects unknown, incompatible, or changing currencies/units.
    pub async fn check(
        &mut self,
        compiled: &CompiledQuery,
        _table: &str,
    ) -> Result<(), QueryError> {
        for check in &compiled.currency_checks {
            let values = self
                .bound_scalar::<Option<String>>(&check.sql, &check.params)
                .await?
                .fetch_all(self.connection())
                .await
                .map_err(classify_database_error)?;
            self.denominations
                .validate_distinct_values(&check.column, &values)?;
        }
        Ok(())
    }

    /// Observe full-scope completeness, verify single-denomination scope, and reject non-finite values.
    ///
    /// Executes one combined aggregate scan over the filtered input scope, avoiding
    /// separate table scans for currency checks and metric coverage.
    ///
    /// # Errors
    /// Returns denomination, deadline, database, or unsupported numeric input errors.
    pub async fn metric_coverage(
        &mut self,
        compiled: &CompiledQuery,
    ) -> Result<Vec<MetricCoverage>, QueryError> {
        let Some(coverage) = &compiled.metric_coverage else {
            return Ok(Vec::new());
        };
        let value = self
            .bound_scalar::<Value>(&coverage.sql, &coverage.params)
            .await?
            .fetch_one(self.connection())
            .await
            .map_err(classify_database_error)?;
        crate::coverage::parse_metric_coverage(&value, coverage, &mut self.denominations)
    }

    /// Coverage proves denominations in the same scan. Discovery queries can have
    /// standalone currency checks instead.
    pub(crate) async fn check_inputs(
        &mut self,
        compiled: &CompiledQuery,
        table: &str,
    ) -> Result<Vec<MetricCoverage>, QueryError> {
        if compiled.metric_coverage.is_some() {
            self.metric_coverage(compiled).await
        } else {
            self.check(compiled, table).await?;
            Ok(Vec::new())
        }
    }

    /// Preserve exact decimals and attach proved denomination metadata.
    pub fn label_rows(&self, rows: &mut [Map<String, Value>]) {
        self.denominations.label_rows(rows);
    }

    /// Execute compiled SQL without unbounded result buffering.
    ///
    /// # Errors
    /// Returns denomination, execution, deadline, row-budget, or byte-budget errors.
    pub async fn execute(
        &mut self,
        compiled: &CompiledQuery,
        table: &str,
    ) -> Result<Vec<Map<String, Value>>, QueryError> {
        Ok(self.execute_with_coverage(compiled, table).await?.rows)
    }

    /// Execute with full-input missingness evidence, within the same snapshot.
    ///
    /// # Errors
    /// Returns denomination, input-quality, execution, deadline, or result-budget errors.
    pub async fn execute_with_coverage(
        &mut self,
        compiled: &CompiledQuery,
        table: &str,
    ) -> Result<ExecutedQuery, QueryError> {
        let coverage = self.check_inputs(compiled, table).await?;
        let wrapped = format!(
            "SELECT to_json(sub) FROM ({}) sub LIMIT {INPUT_ROW_LIMIT}",
            compiled.sql
        );
        let query = self
            .bound_scalar::<Value>(&wrapped, &compiled.params)
            .await?;
        let mut rows = Vec::new();
        let mut budget = ResultBudget::default();
        let denomination_overhead = self.denominations.byte_overhead();
        {
            let mut stream = query.fetch(&mut *self.transaction);
            while let Some(value) = stream.try_next().await.map_err(classify_database_error)? {
                let row_bytes = value
                    .to_string()
                    .len()
                    .saturating_add(denomination_overhead);
                budget.record(row_bytes)?;
                let Value::Object(row) = value else {
                    return Err(QueryError::InvalidFilterValue {
                        op: "result".to_string(),
                        expected: "a result object".to_string(),
                    });
                };
                rows.push(row);
            }
        }
        self.label_rows(&mut rows);
        rows.iter().try_for_each(validate_row_metrics)?;
        let _remaining = self.remaining()?;
        Ok(ExecutedQuery { rows, coverage })
    }
}

fn validate_row_metrics(row: &Map<String, Value>) -> Result<(), QueryError> {
    for (name, value) in row {
        if name == "count" || costtorch_core::metric::exact_decimal_result(name) {
            let _ = crate::comparison::metric_decimal(value)?;
        }
    }
    Ok(())
}

/// Check final output after denomination labeling and comparison expansion.
///
/// # Errors
/// Rejects non-finite metrics and oversized result sets.
pub fn validate_result_rows(rows: &[Map<String, Value>]) -> Result<(), QueryError> {
    let mut budget = ResultBudget::default();
    for row in rows {
        let row_bytes = serde_json::to_vec(row)
            .map_err(|_| {
                QueryError::CalculationInvariant("Cannot serialize calculation output".to_string())
            })?
            .len();
        budget.record(row_bytes)?;
        validate_row_metrics(row)?;
    }
    Ok(())
}

/// Classify `PostgreSQL` failures while keeping raw diagnostics out of HTTP errors.
pub fn classify_database_error(error: sqlx::Error) -> QueryError {
    match &error {
        sqlx::Error::Database(database) => match database.code().as_deref() {
            Some("57014") => QueryError::QueryTimeout {
                source: Some(error),
            },
            Some("42703" | "42883" | "22P02" | "22007" | "2201B" | "42804") => {
                QueryError::InvalidExecution(error)
            }
            _ => QueryError::DatabaseError(error),
        },
        _ => QueryError::DatabaseError(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn denomination_scope_enforces_single_consistent_currency() {
        let mut scope = DenominationScope::default();
        scope
            .validate_distinct_values("billing_currency", &[])
            .unwrap();
        scope
            .validate_distinct_values("billing_currency", &[Some("USD".to_owned())])
            .unwrap();
        // Repeating the same denomination across comparison windows succeeds.
        scope
            .validate_distinct_values("billing_currency", &[Some("USD".to_owned())])
            .unwrap();
        assert_eq!(
            scope.map().get("billing_currency").map(String::as_str),
            Some("USD")
        );

        // Different currency across windows fails closed.
        assert!(matches!(
            scope.validate_distinct_values("billing_currency", &[Some("EUR".to_owned())]),
            Err(QueryError::CurrencyScopeRequired(_))
        ));

        // Multiple, null, or blank currencies fail closed.
        for bad in [
            vec![None],
            vec![Some("   ".to_owned())],
            vec![Some("USD".to_owned()), Some("EUR".to_owned())],
        ] {
            let mut fresh = DenominationScope::default();
            assert!(matches!(
                fresh.validate_distinct_values("billing_currency", &bad),
                Err(QueryError::CurrencyScopeRequired(_))
            ));
        }
    }

    #[test]
    fn label_rows_preserves_exact_decimals_and_js_unsafe_integers() {
        let mut scope = DenominationScope::default();
        scope.record("billing_currency", "USD").unwrap();

        let row_val: Value = serde_json::from_str(
            r#"{
                "effective_cost": 1234567890123456.789012345,
                "safe_count": 9007199254740991,
                "unsafe_pos": 9007199254740992,
                "unsafe_neg": -9007199254740992
            }"#,
        )
        .unwrap();
        let Value::Object(row) = row_val else {
            panic!("expected object");
        };
        let mut rows = vec![row];
        scope.label_rows(&mut rows);

        assert_eq!(
            rows[0]["effective_cost"],
            json!("1234567890123456.789012345")
        );
        assert_eq!(rows[0]["safe_count"], json!(9_007_199_254_740_991_i64));
        assert_eq!(rows[0]["unsafe_pos"], json!("9007199254740992"));
        assert_eq!(rows[0]["unsafe_neg"], json!("-9007199254740992"));
        assert_eq!(rows[0]["billing_currency"], json!("USD"));
    }

    #[test]
    fn result_budget_enforces_exact_row_and_byte_limits() {
        let mut row_budget = ResultBudget::default();
        for _ in 0..MAX_RESULT_ROWS {
            row_budget.record(1).unwrap();
        }
        assert!(matches!(
            row_budget.record(1),
            Err(QueryError::ResultLimitExceeded)
        ));

        let mut byte_budget = ResultBudget::new();
        byte_budget.record(MAX_RESULT_BYTES).unwrap();
        assert!(matches!(
            byte_budget.record(1),
            Err(QueryError::ResultLimitExceeded)
        ));

        let mut overflow_budget = ResultBudget::new();
        assert!(matches!(
            overflow_budget.record(usize::MAX),
            Err(QueryError::ResultLimitExceeded)
        ));
    }

    #[test]
    fn validate_result_rows_rejects_non_finite_metrics() {
        let mut bad_row = Map::new();
        let _ = bad_row.insert("effective_cost".to_owned(), json!("NaN"));
        assert!(matches!(
            validate_result_rows(&[bad_row]),
            Err(QueryError::UnsupportedCalculation(_))
        ));
    }
}
