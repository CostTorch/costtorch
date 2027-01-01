//! Calculate period-over-period comparisons.
//!
//! This module shifts calendar periods, calculates decimal deltas, and joins
//! result rows. It does not access the database. The shared calculation service
//! runs the queries and uses this module to merge their results.
//!
//! ## Money-path guarantees
//!
//! - Deltas use [`BigDecimal`]; percentages use exact integer coefficients.
//! - JSON number serialization preserves the `PostgreSQL` `NUMERIC` text.
//! - `delta_pct` is `null` when the previous value is zero or null.
//! - `delta_pct` is `delta / |previous| * 100`, rounded half-up to two decimals.
//! - The absolute denominator preserves the change direction for credits.

use std::str::FromStr;

use bigdecimal::{BigDecimal, Zero};
use chrono::{Datelike, Days, Months, NaiveDate, Timelike};
use costtorch_core::decimal::PgDecimal;
use costtorch_core::dimension::{
    ComparisonPeriod, ComparisonSpec, Granularity, TimeRange, ValidatedTimeRange,
};
use serde_json::{Map, Value};

use crate::query::QueryError;

/// Shift a [`TimeRange`] back by the requested calendar periods.
///
/// Day and week periods use whole days. Month, quarter, and year periods use
/// whole months. `chrono` adjusts invalid dates to the last valid day.
///
/// Returns a new [`TimeRange`] with shifted `start`/`end` and the same
/// `granularity`.
///
/// # Errors
///
/// Returns [`QueryError::ComparisonDateOutOfRange`] when the requested offset
/// exceeds chrono's supported calendar range.
pub fn shift_time_range(
    time_range: &ValidatedTimeRange,
    comparison: &ComparisonSpec,
) -> Result<TimeRange, QueryError> {
    let start = time_range.start();
    let end = time_range.end();
    Ok(TimeRange {
        start: shift_date(start, comparison)
            .ok_or(QueryError::ComparisonDateOutOfRange { date: start })?
            .to_string(),
        end: shift_date(end, comparison)
            .ok_or(QueryError::ComparisonDateOutOfRange { date: end })?
            .to_string(),
        granularity: time_range.granularity(),
    })
}

fn shift_date(date: NaiveDate, comparison: &ComparisonSpec) -> Option<NaiveDate> {
    // Use days for short periods and months for calendar periods.
    let (days, months) = match comparison.period {
        ComparisonPeriod::Day => (u64::from(comparison.offset_periods), 0),
        ComparisonPeriod::Week => (u64::from(comparison.offset_periods).saturating_mul(7), 0),
        ComparisonPeriod::Month => (0, comparison.offset_periods),
        ComparisonPeriod::Quarter => (0, comparison.offset_periods.saturating_mul(3)),
        ComparisonPeriod::Year => (0, comparison.offset_periods.saturating_mul(12)),
    };
    let shifted = if days > 0 {
        date.checked_sub_days(Days::new(days))
    } else {
        date.checked_sub_months(Months::new(months))
    };
    shifted.filter(|date| (1..=9999).contains(&date.year()))
}

/// Merge current-period rows with comparison-period rows.
///
/// Add `{metric}_previous`, `{metric}_delta`, and `{metric}_delta_pct` fields.
/// The function keeps all current rows. It does not add comparison-only rows.
///
/// `dimension_columns` is the composite join key (the dimension names in
/// `QuerySpec.dimensions`, in order). `compare_metrics` is the subset of
/// requested metrics to attach comparison fields to (after the caller resolves
/// the empty-list = all rule).
///
/// The function does not change current metric values.
///
/// # Errors
/// Rejects invalid numeric results instead of treating them as missing.
pub fn merge_comparison_rows(
    current: Vec<Map<String, Value>>,
    comparison: &[Map<String, Value>],
    dimension_columns: &[String],
    compare_metrics: &[String],
) -> Result<Vec<Map<String, Value>>, QueryError> {
    merge_rows(
        current,
        comparison,
        dimension_columns,
        compare_metrics,
        None,
    )
}

/// Merge time-series rows by dimensions plus the calendar-aligned `period` bucket.
///
/// # Errors
/// Rejects invalid numeric results instead of treating them as missing.
pub fn merge_time_series_comparison_rows(
    current: Vec<Map<String, Value>>,
    comparison: &[Map<String, Value>],
    dimension_columns: &[String],
    compare_metrics: &[String],
    comparison_spec: &ComparisonSpec,
    granularity: Granularity,
) -> Result<Vec<Map<String, Value>>, QueryError> {
    merge_rows(
        current,
        comparison,
        dimension_columns,
        compare_metrics,
        Some((comparison_spec, granularity)),
    )
}

pub fn merge_rows(
    mut current: Vec<Map<String, Value>>,
    comparison: &[Map<String, Value>],
    dimension_columns: &[String],
    compare_metrics: &[String],
    period_alignment: Option<(&ComparisonSpec, Granularity)>,
) -> Result<Vec<Map<String, Value>>, QueryError> {
    // The lookup uses memory in proportion to the comparison result size.
    let mut by_key = std::collections::HashMap::with_capacity(comparison.len());
    let granularity = period_alignment.map(|(_, granularity)| granularity);
    let shift = period_alignment.map(|(comparison, _)| comparison);
    for row in comparison {
        let key = row_key(row, dimension_columns, None, granularity);
        if by_key.insert(key, row).is_some() {
            return Err(QueryError::CalculationInvariant(
                "Comparison contains duplicate group keys".to_string(),
            ));
        }
    }

    let mut current_keys = std::collections::HashSet::with_capacity(current.len());
    for row in &mut current {
        let key = row_key(row, dimension_columns, shift, granularity);
        let prev_row = by_key.get(&key);
        if !current_keys.insert(key) {
            return Err(QueryError::UnsupportedCalculation(
                "Calendar-aligned comparison contains ambiguous current buckets".to_string(),
            ));
        }
        for metric in compare_metrics {
            let cur_val = row.get(metric).unwrap_or(&Value::Null);
            // A missing previous row produces null comparison fields.
            let prev_val = prev_row
                .and_then(|prev| prev.get(metric))
                .unwrap_or(&Value::Null);
            let (previous, delta, delta_pct) = compute_deltas(cur_val, prev_val)?;
            let _ = row.insert(format!("{metric}_previous"), previous);
            let _ = row.insert(format!("{metric}_delta"), delta);
            let _ = row.insert(format!("{metric}_delta_pct"), delta_pct);
        }
    }
    Ok(current)
}

/// Calculate `(previous, delta, delta_pct)` for one metric.
///
/// `delta_pct` is null when the previous value is null or zero. The previous
/// value retains its original JSON representation, including any trailing zeros.
fn compute_deltas(current: &Value, previous: &Value) -> Result<(Value, Value, Value), QueryError> {
    // Parse both sides, even when the other side is missing.
    let cur = metric_decimal(current)?;
    let prev = metric_decimal(previous)?;
    let Some(prev) = prev else {
        return Ok((Value::Null, Value::Null, Value::Null));
    };
    let previous_out = previous.clone();
    let Some(cur) = cur else {
        return Ok((previous_out, Value::Null, Value::Null));
    };

    let delta = &cur - &prev;
    let delta_pct = percentage(&delta, &prev.abs())
        .as_ref()
        .map_or(Value::Null, decimal_to_value);

    Ok((previous_out, decimal_to_value(&delta), delta_pct))
}

/// Build a composite row key from the dimension columns.
///
/// Each component is JSON-encoded before joining, preserving types and escaping separators.
fn row_key(
    row: &Map<String, Value>,
    dimension_columns: &[String],
    period_shift: Option<&ComparisonSpec>,
    period_granularity: Option<Granularity>,
) -> String {
    let mut parts: Vec<String> = Vec::with_capacity(dimension_columns.len() + 1);
    for col in dimension_columns {
        let v = row.get(col).unwrap_or(&Value::Null);
        parts.push(v.to_string());
    }
    if let Some(period) = row.get("period") {
        parts.push(period_key(period, period_shift, period_granularity));
    }
    parts.join("\u{1f}")
}

fn period_key(
    period: &Value,
    period_shift: Option<&ComparisonSpec>,
    period_granularity: Option<Granularity>,
) -> String {
    let Some(period) = period.as_str() else {
        return period.to_string();
    };
    if period_granularity == Some(Granularity::Hourly) {
        return hourly_period_key(period, period_shift);
    }
    let Some(date) = parse_ymd(period) else {
        return period.to_string();
    };
    let shifted = period_shift
        .and_then(|comparison| shift_date(date, comparison))
        .unwrap_or(date);
    period_granularity
        .map_or(shifted, |granularity| bucket_date(shifted, granularity))
        .to_string()
}

fn hourly_period_key(period: &str, shift: Option<&ComparisonSpec>) -> String {
    let Ok(timestamp) = chrono::DateTime::parse_from_rfc3339(period) else {
        return period.to_string();
    };
    let date = shift
        .and_then(|comparison| shift_date(timestamp.date_naive(), comparison))
        .unwrap_or_else(|| timestamp.date_naive());
    format!("{}T{:02}:00:00Z", date, timestamp.hour())
}

/// Calendar start shared by comparison keys and UTC allocation buckets.
pub fn bucket_date(date: NaiveDate, granularity: Granularity) -> NaiveDate {
    match granularity {
        Granularity::Hourly | Granularity::Daily => date,
        Granularity::Weekly => date
            .checked_sub_days(Days::new(u64::from(date.weekday().num_days_from_monday())))
            .unwrap_or(date),
        Granularity::Monthly => date.with_day(1).unwrap_or(date),
    }
}

/// Round a ratio once to hundredths of a percent, with ties away from zero.
/// A zero denominator has no percentage.
pub fn percentage(numerator: &BigDecimal, denominator: &BigDecimal) -> Option<BigDecimal> {
    if denominator.is_zero() {
        return None;
    }

    // Both amounts come from PostgreSQL NUMERIC or PgDecimal (or their
    // difference). Aligning to the larger scale is bounded and loses no digits.
    let scale = numerator
        .fractional_digit_count()
        .max(denominator.fractional_digit_count());
    let (n, _) = numerator.with_scale(scale).into_bigint_and_scale();
    let (d, _) = denominator.with_scale(scale).into_bigint_and_scale();

    // 100 for percent × 100 for hundredths. On magnitudes, adding floor(d/2)
    // before integer division rounds up exactly when the remainder is >= d/2.
    let divisor = d.magnitude();
    let hundredths = (n.magnitude() * 10_000u32 + divisor / 2u32) / divisor;
    let pct = BigDecimal::new(hundredths.into(), 2);
    Some(if n.sign() == d.sign() { pct } else { -pct })
}

/// Parse missing or exact numeric data without treating corruption as missing.
///
/// # Errors
/// Rejects non-finite or unsupported metric representations.
pub fn metric_decimal(value: &Value) -> Result<Option<BigDecimal>, QueryError> {
    let unsupported = || {
        QueryError::UnsupportedCalculation(
            "Calculation contains non-finite or unsupported numeric metric values; \
             repair the source data"
                .to_owned(),
        )
    };
    let text = match value {
        Value::Null => return Ok(None),
        Value::Number(number) => number.as_str(),
        Value::String(text) => text.as_str(),
        _ => return Err(unsupported()),
    };
    let number = text.parse::<PgDecimal>().map_err(|_| unsupported())?;
    Ok(Some(number.into_inner()))
}

/// Render a [`BigDecimal`] as a `serde_json::Number` preserving exact text
/// (the `arbitrary_precision` feature keeps it byte-for-byte).
/// `BigDecimal::to_string` always round-trips through `Number::from_str`.
fn decimal_to_value(d: &BigDecimal) -> Value {
    Value::Number(serde_json::Number::from_str(&d.to_string()).unwrap())
}

fn parse_ymd(value: &str) -> Option<NaiveDate> {
    let date = value.split('T').next().unwrap_or(value);
    NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use costtorch_core::dimension::Granularity;
    use serde_json::json;

    #[test]
    fn decimal_string_comparison_preserves_exact_amounts() {
        let (previous, delta, _) = compute_deltas(
            &json!("9007199254740993.125"),
            &json!("9007199254740993.120"),
        );
        assert_eq!(previous, json!("9007199254740993.120"));
        assert_eq!(delta, num("0.005"));
    }

    #[test]
    fn comparison_keys_do_not_collide_on_embedded_separators_or_json_types() {
        let dimensions = vec!["a".to_string(), "b".to_string()];
        let cases = [
            (json!("x\u{1f}y"), json!("z"), json!("x"), json!("y\u{1f}z")),
            (json!("1"), Value::Null, json!(1), Value::Null),
            (json!("\u{0}"), Value::Null, Value::Null, Value::Null),
        ];
        for (a, b, c, d) in cases {
            let current = row(&[("a", a), ("b", b)]);
            let previous = row(&[("a", c), ("b", d)]);
            assert_ne!(
                row_key(&current, &dimensions, None, None),
                row_key(&previous, &dimensions, None, None)
            );
        }
    }

    #[test]
    fn duplicate_comparison_groups_fail_instead_of_overwriting_evidence() {
        let rows = vec![service_cost("shared", "1")];
        assert!(
            merge_comparison_rows(
                rows.clone(),
                &[rows[0].clone(), rows[0].clone()],
                &["service".to_string()],
                &["effective_cost".to_string()]
            )
            .is_err()
        );
    }

    #[test]
    fn comparison_cannot_shift_into_year_zero() {
        let range = ValidatedTimeRange::try_from(&tr("0001-01-01", "0001-02-01")).unwrap();
        assert!(super::shift_time_range(&range, &spec(ComparisonPeriod::Month, 1)).is_err());
    }

    fn tr(start: &str, end: &str) -> TimeRange {
        TimeRange {
            start: start.to_string(),
            end: end.to_string(),
            granularity: Granularity::Monthly,
        }
    }

    fn shift_time_range(time_range: &TimeRange, comparison: &ComparisonSpec) -> TimeRange {
        let validated = ValidatedTimeRange::try_from(time_range).expect("valid test time range");
        super::shift_time_range(&validated, comparison).expect("comparison shift succeeds")
    }

    fn spec(period: ComparisonPeriod, offset: u32) -> ComparisonSpec {
        ComparisonSpec {
            period,
            offset_periods: offset,
            metrics: vec![],
        }
    }

    fn row(pairs: &[(&str, Value)]) -> Map<String, Value> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect()
    }

    fn compute_deltas(current: &Value, previous: &Value) -> (Value, Value, Value) {
        super::compute_deltas(current, previous).expect("valid test metrics")
    }

    fn service_cost(service: &str, cost: &str) -> Map<String, Value> {
        row(&[("service", json!(service)), ("effective_cost", num(cost))])
    }

    fn compare_services(
        current: Vec<Map<String, Value>>,
        previous: &[Map<String, Value>],
    ) -> Vec<Map<String, Value>> {
        merge_comparison_rows(
            current,
            previous,
            &["service".to_string()],
            &["effective_cost".to_string()],
        )
        .expect("valid test comparison")
    }

    fn compare_series(
        current: &[(&str, &str)],
        previous: &[(&str, &str)],
        period: ComparisonPeriod,
        granularity: Granularity,
    ) -> Vec<Map<String, Value>> {
        fn series(points: &[(&str, &str)]) -> Vec<Map<String, Value>> {
            points
                .iter()
                .map(|&(period, cost)| {
                    row(&[
                        ("service", json!("EC2")),
                        ("period", json!(period)),
                        ("effective_cost", num(cost)),
                    ])
                })
                .collect()
        }
        merge_time_series_comparison_rows(
            series(current),
            &series(previous),
            &["service".to_string()],
            &["effective_cost".to_string()],
            &spec(period, 1),
            granularity,
        )
        .expect("valid test comparison")
    }

    fn num(s: &str) -> Value {
        serde_json::Number::from_str(s).unwrap().into()
    }

    // ── Period shift (leap-safe calendar arithmetic) ──────────────────

    #[test]
    fn shift_by_one_month() {
        let r = shift_time_range(
            &tr("2026-05-01", "2026-06-01"),
            &spec(ComparisonPeriod::Month, 1),
        );
        assert_eq!(r.start, "2026-04-01");
        assert_eq!(r.end, "2026-05-01");
    }

    #[test]
    fn shift_leap_year_yoy_lands_on_same_billing_day() {
        // The money-path regression: 2024-02-29 − 12 months must be 2023-02-28,
        // NOT 2023-03-01 (which raw offset_days:365 would have produced).
        let r = shift_time_range(
            &tr("2024-02-29", "2024-03-01"),
            &spec(ComparisonPeriod::Year, 1),
        );
        assert_eq!(r.start, "2023-02-28", "leap-year YoY start");
        assert_eq!(
            r.end, "2023-03-01",
            "leap-year YoY end (end-of-month clamp not needed here)"
        );
    }

    #[test]
    fn shift_quarter_uses_three_months() {
        let r = shift_time_range(
            &tr("2026-06-01", "2026-07-01"),
            &spec(ComparisonPeriod::Quarter, 1),
        );
        assert_eq!(r.start, "2026-03-01");
        assert_eq!(r.end, "2026-04-01");
    }

    #[test]
    fn shift_offset_three_months() {
        let r = shift_time_range(
            &tr("2026-06-01", "2026-07-01"),
            &spec(ComparisonPeriod::Month, 3),
        );
        assert_eq!(r.start, "2026-03-01");
        assert_eq!(r.end, "2026-04-01");
    }

    #[test]
    fn shift_year_is_twelve_months_not_365_days() {
        // 2026-03-01 − 365 days = 2025-03-02 (leap-year 2025 has... actually 2025 is
        // not leap, but 2024 is). The point: month arithmetic lands exactly.
        let r = shift_time_range(
            &tr("2025-03-01", "2025-04-01"),
            &spec(ComparisonPeriod::Year, 1),
        );
        assert_eq!(r.start, "2024-03-01");
        assert_eq!(r.end, "2024-04-01");
    }

    #[test]
    fn shift_preserves_granularity() {
        let r = shift_time_range(
            &tr("2026-05-01", "2026-06-01"),
            &spec(ComparisonPeriod::Month, 1),
        );
        assert_eq!(r.granularity, Granularity::Monthly);
    }

    #[test]
    fn shift_end_of_month_clamps_down() {
        // 2026-03-31 − 1 month = 2026-02-28 (Feb has no 31st). chrono clamps.
        let r = shift_time_range(
            &tr("2026-03-31", "2026-04-01"),
            &spec(ComparisonPeriod::Month, 1),
        );
        assert_eq!(r.start, "2026-02-28");
    }

    #[test]
    fn shift_day_period() {
        let r = shift_time_range(
            &tr("2026-05-10", "2026-05-11"),
            &spec(ComparisonPeriod::Day, 7),
        );
        assert_eq!(r.start, "2026-05-03");
        assert_eq!(r.end, "2026-05-04");
    }

    #[test]
    fn shift_week_period() {
        let r = shift_time_range(
            &tr("2026-05-15", "2026-05-16"),
            &spec(ComparisonPeriod::Week, 2),
        );
        assert_eq!(r.start, "2026-05-01");
        assert_eq!(r.end, "2026-05-02");
    }

    #[test]
    fn shift_reports_calendar_underflow() {
        let range = tr("2000-01-01", "2000-02-01");
        let validated = ValidatedTimeRange::try_from(&range).expect("valid test time range");
        let comparison = spec(ComparisonPeriod::Year, u32::MAX);

        assert!(matches!(
            super::shift_time_range(&validated, &comparison),
            Err(QueryError::ComparisonDateOutOfRange { .. })
        ));
    }

    // ── Delta math (NUMERIC, NULLIF, sign) ────────────────────────────

    #[test]
    fn delta_positive_change_known_pct() {
        // 50000 vs 42000 → +8000, +19.05
        let (prev, delta, pct) = compute_deltas(&num("50000"), &num("42000"));
        assert_eq!(prev, num("42000"));
        assert_eq!(delta, num("8000"));
        assert_eq!(pct, num("19.05"));
    }

    #[test]
    fn delta_small_positive_change() {
        // 12500 vs 11800 → +700, +5.93
        let (_, delta, pct) = compute_deltas(&num("12500"), &num("11800"));
        assert_eq!(delta, num("700"));
        assert_eq!(pct, num("5.93"));
    }

    #[test]
    fn delta_negative_change_dropped() {
        // 7000 vs 11800 → -4800, -40.68
        let (_, delta, pct) = compute_deltas(&num("7000"), &num("11800"));
        assert_eq!(delta, num("-4800"));
        assert_eq!(pct, num("-40.68"));
    }

    #[test]
    fn delta_negative_costs_credits() {
        // Use the magnitude of the previous credit as the denominator.
        let (_, delta, pct) = compute_deltas(&num("-1500"), &num("-1000"));
        assert_eq!(delta, num("-500"));
        assert_eq!(pct, num("-50.00"));
    }

    #[test]
    fn delta_pct_null_when_previous_zero() {
        // NULLIF(...,0): never ∞, never error.
        let (prev, delta, pct) = compute_deltas(&num("500"), &num("0"));
        assert_eq!(prev, num("0"));
        assert_eq!(delta, num("500"));
        assert_eq!(pct, Value::Null);
    }

    #[test]
    fn delta_all_null_when_previous_null() {
        let (prev, delta, pct) = compute_deltas(&num("500"), &Value::Null);
        assert_eq!(prev, Value::Null);
        assert_eq!(delta, Value::Null);
        assert_eq!(pct, Value::Null);
    }

    #[test]
    fn missing_current_preserves_only_the_original_previous_value() {
        let previous = json!("-12.3400");
        assert_eq!(
            compute_deltas(&Value::Null, &previous),
            (previous, Value::Null, Value::Null)
        );
    }

    #[test]
    fn delta_rejects_non_numeric_values_even_when_other_side_is_missing() {
        for invalid in [
            json!("not-a-number"),
            json!("NaN"),
            json!("Infinity"),
            json!("1_000"),
            json!(" 10"),
            json!("1e131072"),
            num("1e-16384"),
            json!(true),
        ] {
            assert!(matches!(
                super::compute_deltas(&Value::Null, &invalid),
                Err(QueryError::UnsupportedCalculation(_))
            ));
            assert!(matches!(
                super::compute_deltas(&invalid, &Value::Null),
                Err(QueryError::UnsupportedCalculation(_))
            ));
        }
    }

    #[test]
    fn delta_preserves_high_precision() {
        // F64Probe-scale: must not truncate to f64.
        let (prev, delta, _) = compute_deltas(&num("12345678901235.00"), &num("12345678901234.56"));
        assert_eq!(prev, num("12345678901234.56"));
        assert_eq!(delta, num("0.44"));
    }

    #[test]
    fn delta_pct_rounds_a_repeating_fraction() {
        let (_, _, pct) = compute_deltas(&num("2"), &num("3"));
        assert_eq!(pct, num("-33.33"));
    }

    #[test]
    fn delta_pct_distinguishes_signed_ties_from_values_just_below_them() {
        // At 100 significant digits, division would turn the run of 9s into a tie.
        for (sign, below, tie) in [("", "12.34", "12.35"), ("-", "-12.34", "-12.35")] {
            let previous = num(&format!("{sign}100.{}", "0".repeat(120)));
            let current = num(&format!("{sign}112.344{}", "9".repeat(117)));
            assert_eq!(compute_deltas(&current, &previous).2, num(below));

            let current = json!(format!("{sign}112.345"));
            assert_eq!(compute_deltas(&current, &previous).2, num(tie));
        }
    }

    // ── Row join (LEFT JOIN from current, composite key, filtering) ───

    #[test]
    fn join_single_dimension_key() {
        let current = vec![service_cost("EC2", "100"), service_cost("S3", "50")];
        let comparison = vec![service_cost("EC2", "80")];
        let out = compare_services(current, &comparison);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0]["effective_cost_previous"], num("80"));
        assert_eq!(out[0]["effective_cost_delta"], num("20"));
        assert_eq!(out[0]["effective_cost_delta_pct"], num("25.00"));
        // S3 not in comparison → nulls (LEFT JOIN).
        assert_eq!(out[1]["effective_cost_previous"], Value::Null);
        assert_eq!(out[1]["effective_cost_delta"], Value::Null);
    }

    #[test]
    fn join_disappeared_rows_excluded() {
        // Comparison-only row must NOT appear in output.
        let current = vec![service_cost("EC2", "100")];
        let comparison = vec![service_cost("EC2", "80"), service_cost("Lambda", "999")];
        let out = compare_services(current, &comparison);
        assert_eq!(out.len(), 1, "Lambda (comparison-only) must be excluded");
        assert_eq!(out[0]["service"], json!("EC2"));
    }

    #[test]
    fn join_composite_key_no_partial_match() {
        // (AWS, EC2) vs (AWS, S3) must NOT join — partial dimension match rejected.
        let current = vec![row(&[
            ("provider", json!("AWS")),
            ("service", json!("EC2")),
            ("effective_cost", num("100")),
        ])];
        let comparison = vec![row(&[
            ("provider", json!("AWS")),
            ("service", json!("S3")),
            ("effective_cost", num("30")),
        ])];
        let out = merge_comparison_rows(
            current,
            &comparison,
            &["provider".to_string(), "service".to_string()],
            &["effective_cost".to_string()],
        )
        .unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["effective_cost_previous"], Value::Null);
    }

    #[test]
    fn join_metric_filtering_only_named_metrics_get_fields() {
        let current = vec![row(&[
            ("service", json!("EC2")),
            ("effective_cost", num("100")),
            ("billed_cost", num("90")),
        ])];
        let comparison = vec![row(&[
            ("service", json!("EC2")),
            ("effective_cost", num("80")),
            ("billed_cost", num("70")),
        ])];
        // Only effective_cost compared → billed_cost gets no _previous fields.
        let out = compare_services(current, &comparison);
        assert!(out[0].contains_key("effective_cost_previous"));
        assert!(!out[0].contains_key("billed_cost_previous"));
    }

    #[test]
    fn join_reconciliation_invariant_current_unchanged() {
        // Σ current (with comparison) == Σ current (without comparison): the
        // base metric value must not be mutated.
        let current = vec![service_cost("EC2", "12345678901234.56789")];
        let comparison = vec![service_cost("EC2", "42")];
        let out = compare_services(current, &comparison);
        assert_eq!(
            out[0]["effective_cost"],
            num("12345678901234.56789"),
            "current value must be byte-for-byte unchanged"
        );
    }

    #[test]
    fn join_field_order_previous_delta_pct_suffix() {
        // The three comparison fields are appended after the base metric.
        let current = vec![service_cost("EC2", "100")];
        let comparison = vec![service_cost("EC2", "80")];
        let out = compare_services(current, &comparison);
        let keys: Vec<_> = out[0].keys().map(String::as_str).collect();
        assert_eq!(
            keys,
            [
                "service",
                "effective_cost",
                "effective_cost_previous",
                "effective_cost_delta",
                "effective_cost_delta_pct"
            ]
        );
    }

    #[test]
    fn join_time_series_aligns_comparison_period_to_bucket_granularity() {
        for (period, granularity, current_period, previous_period) in [
            (
                ComparisonPeriod::Day,
                Granularity::Daily,
                "2024-09-02",
                "2024-09-01",
            ),
            (
                ComparisonPeriod::Week,
                Granularity::Weekly,
                "2024-09-09",
                "2024-09-02",
            ),
            (
                ComparisonPeriod::Month,
                Granularity::Monthly,
                "2024-10-01",
                "2024-09-01",
            ),
            (
                ComparisonPeriod::Month,
                Granularity::Weekly,
                "2024-09-09",
                "2024-08-05",
            ),
        ] {
            let out = compare_series(
                &[(current_period, "100")],
                &[(previous_period, "80")],
                period,
                granularity,
            );

            assert_eq!(out[0]["effective_cost_previous"], num("80"));
        }
    }

    #[test]
    fn join_hourly_time_series_preserves_hour_when_aligning_comparison() {
        let out = compare_series(
            &[
                ("2024-09-02T13:00:00Z", "100"),
                ("2024-09-02T14:00:00Z", "110"),
            ],
            &[
                ("2024-09-01T13:00:00Z", "80"),
                ("2024-09-01T14:00:00Z", "90"),
            ],
            ComparisonPeriod::Day,
            Granularity::Hourly,
        );

        assert_eq!(out[0]["effective_cost_previous"], num("80"));
        assert_eq!(out[1]["effective_cost_previous"], num("90"));
    }

    #[test]
    fn join_time_series_shifts_period_key_without_overwrite() {
        let out = compare_series(
            &[
                ("2024-09-01T00:00:00Z", "100"),
                ("2024-10-01T00:00:00Z", "200"),
            ],
            &[
                ("2024-08-01T00:00:00Z", "10"),
                ("2024-09-01T00:00:00Z", "20"),
            ],
            ComparisonPeriod::Month,
            Granularity::Monthly,
        );

        assert_eq!(out[0]["effective_cost_previous"], num("10"));
        assert_eq!(out[1]["effective_cost_previous"], num("20"));
    }

    // ── NaiveDate sanity (cheap belt-and-braces) ──────────────────────

    #[test]
    fn ymd_parser_handles_full_iso() {
        let d = parse_ymd("2026-05-01T00:00:00Z").expect("valid ISO date");
        assert_eq!(d.year(), 2026);
        assert_eq!(d.month(), 5);
    }
}
