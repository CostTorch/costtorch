//! Exact-decimal shared-cost distribution.

use std::collections::BTreeMap;

use bigdecimal::{BigDecimal, Signed};
use costtorch_core::metric::postgres_numeric_representable;

use crate::executor::MAX_RESULT_ROWS;

/// Shared-spend totals for one query time bucket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllocationAmount {
    /// Query-period key, or `None` for an unbucketed aggregate.
    pub period: Option<String>,
    /// Exact FOCUS monetary metric totals.
    pub metrics: BTreeMap<String, BigDecimal>,
}

/// Recipient weight for one query time bucket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllocationWeight {
    /// Query-period key, or `None` for an unbucketed aggregate.
    pub period: Option<String>,
    /// Base-dimension or telemetry element receiving shared spend.
    pub element: String,
    /// Exact proportional weight. Nonpositive entries are ignored before grouping.
    pub weight: BigDecimal,
}

/// Exact amount assigned to one recipient in one query time bucket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllocatedAmount {
    /// Query-period key, or `None` for an unbucketed aggregate.
    pub period: Option<String>,
    /// Recipient element.
    pub element: String,
    /// Exact allocated FOCUS metric totals.
    pub metrics: BTreeMap<String, BigDecimal>,
}

/// Distribute every shared-spend bucket across positive recipient weights.
///
/// Rows follow the input amounts, then recipient name order. The largest
/// weight absorbs the rounding difference (last name on ties), so rounding
/// error cannot dominate a very small recipient.
/// Buckets without positive weights are preserved under `fallback`.
///
/// # Errors
///
/// Rejects unsafe decimal representations or excessive input/work/output expansion.
pub fn allocate_exact(
    amounts: &[AllocationAmount],
    weights: &[AllocationWeight],
    fallback: &str,
) -> Result<Vec<AllocatedAmount>, AllocationError> {
    check_input_budget(amounts, weights)?;
    if amounts
        .iter()
        .flat_map(|amount| amount.metrics.values())
        .any(|value| !postgres_numeric_representable(value))
    {
        return Err(AllocationError::InvalidInputs);
    }
    let buckets = group_weights(amounts, weights)?;

    // The input budget bounds this sum even before the tighter output cap.
    let row_count: usize = amounts
        .iter()
        .map(|amount| {
            buckets
                .get(&amount.period.as_deref())
                .map_or(1, |bucket| bucket.by_element.len())
        })
        .sum();
    if row_count > MAX_RESULT_ROWS {
        return Err(AllocationError::ResultLimitExceeded);
    }

    let mut output = Vec::with_capacity(row_count);
    for amount in amounts {
        let Some(bucket) = buckets.get(&amount.period.as_deref()) else {
            output.push(AllocatedAmount {
                period: amount.period.clone(),
                element: fallback.to_string(),
                metrics: amount.metrics.clone(),
            });
            continue;
        };

        let start = output.len();
        output.extend(bucket.by_element.keys().map(|&element| AllocatedAmount {
            period: amount.period.clone(),
            element: element.to_owned(),
            metrics: BTreeMap::new(),
        }));
        for (metric, total) in &amount.metrics {
            for (row, share) in output[start..].iter_mut().zip(bucket.shares(total)) {
                let _previous = row.metrics.insert(metric.clone(), share);
            }
        }
    }
    Ok(output)
}

// Count raw rows, including ignored and duplicate weights, before alignment or grouping.
pub const fn check_input_budget(
    amounts: &[AllocationAmount],
    weights: &[AllocationWeight],
) -> Result<(), AllocationError> {
    if amounts.len() > MAX_RESULT_ROWS
        || weights.len() > MAX_RESULT_ROWS
        || amounts.len().saturating_mul(weights.len()) > 1_000_000
    {
        return Err(AllocationError::ResultLimitExceeded);
    }
    Ok(())
}

#[derive(Default)]
struct Bucket<'a> {
    by_element: BTreeMap<&'a str, BigDecimal>,
    total_weight: BigDecimal,
}

fn group_weights<'a>(
    amounts: &'a [AllocationAmount],
    weights: &'a [AllocationWeight],
) -> Result<BTreeMap<Option<&'a str>, Bucket<'a>>, AllocationError> {
    let mut buckets: BTreeMap<_, _> = amounts
        .iter()
        .map(|amount| (amount.period.as_deref(), Bucket::default()))
        .collect();
    for row in weights {
        if !postgres_numeric_representable(&row.weight) {
            return Err(AllocationError::InvalidInputs);
        }
        // Never align widely separated decimal scales for an unused period.
        let Some(bucket) = buckets.get_mut(&row.period.as_deref()) else {
            continue;
        };
        if row.weight.is_positive() {
            bucket.total_weight += &row.weight;
            *bucket.by_element.entry(&row.element).or_default() += &row.weight;
        }
    }
    buckets.retain(|_, bucket| !bucket.by_element.is_empty());
    Ok(buckets)
}

impl Bucket<'_> {
    fn shares(&self, total: &BigDecimal) -> Vec<BigDecimal> {
        let Some((largest, _)) = self.by_element.values().enumerate().max_by_key(|(_, w)| *w)
        else {
            return Vec::new();
        };
        let mut shares = Vec::with_capacity(self.by_element.len());
        let mut residual = total.clone();
        for (index, weight) in self.by_element.values().enumerate() {
            if index == largest {
                shares.push(BigDecimal::default());
            } else {
                let share = total * weight / &self.total_weight;
                residual -= &share;
                shares.push(share);
            }
        }
        shares[largest] = residual;
        shares
    }
}

/// Allocation input validation and resource-budget errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AllocationError {
    /// Input, work, or recipient expansion exceeds the bounded calculation contract.
    #[error("allocation exceeds its input, work, or 10,000-row output budget")]
    ResultLimitExceeded,
    /// An allocation input has an unsupported decimal representation.
    #[error("invalid allocation inputs")]
    InvalidInputs,
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use bigdecimal::BigDecimal;

    use super::*;

    fn amount(value: i64) -> AllocationAmount {
        AllocationAmount {
            period: Some("2026-08-01T00:00:00Z".to_string()),
            metrics: BTreeMap::from([("effective_cost".to_string(), BigDecimal::from(value))]),
        }
    }

    fn weight(element: &str, value: i64) -> AllocationWeight {
        AllocationWeight {
            period: Some("2026-08-01T00:00:00Z".to_string()),
            element: element.to_string(),
            weight: BigDecimal::from(value),
        }
    }

    #[test]
    fn allocation_rejects_output_expansion_before_materializing_all_rows() {
        let mut amounts = vec![amount(1); 20];
        let weights: Vec<_> = (0..500)
            .map(|index| weight(&format!("recipient-{index}"), 1))
            .collect();
        let rows = allocate_exact(&amounts, &weights, "Other").unwrap();
        assert_eq!(rows.len(), MAX_RESULT_ROWS);

        // A fallback row counts against the same budget as weighted recipients.
        amounts.push(AllocationAmount {
            period: None,
            ..amount(-1)
        });
        assert_eq!(
            allocate_exact(&amounts, &weights, "Other"),
            Err(AllocationError::ResultLimitExceeded)
        );
    }

    #[test]
    fn raw_input_limits_apply_before_discarding_or_merging_weights() {
        let too_many = vec![weight("ignored", 0); 10_001];
        assert_eq!(
            allocate_exact(&[], &too_many, "Other"),
            Err(AllocationError::ResultLimitExceeded)
        );
        assert_eq!(
            allocate_exact(&vec![amount(1); 10_001], &[], "Other"),
            Err(AllocationError::ResultLimitExceeded)
        );
        assert_eq!(
            allocate_exact(&vec![amount(1); 101], &too_many[..10_000], "Other"),
            Err(AllocationError::ResultLimitExceeded)
        );
    }

    #[test]
    fn out_of_bounds_inputs_fail_even_without_matching_recipients() {
        let mut invalid = weight("ignored", -1);
        invalid.weight = "-1e-16384".parse().unwrap();
        assert_eq!(
            allocate_exact(&[], &[invalid], "Other"),
            Err(AllocationError::InvalidInputs)
        );

        let mut invalid = amount(1);
        invalid.metrics =
            BTreeMap::from([("effective_cost".to_string(), "1e131072".parse().unwrap())]);
        assert_eq!(
            allocate_exact(&[invalid], &[], "Other"),
            Err(AllocationError::InvalidInputs)
        );
    }

    #[test]
    fn duplicate_weights_and_repeated_periods_are_permutation_invariant() {
        let amounts = [
            amount(12),
            AllocationAmount {
                period: None,
                ..amount(-5)
            },
            AllocationAmount {
                period: Some("next".into()),
                ..amount(7)
            },
            amount(-8),
        ];
        let mut weights = [
            weight("z", 1),
            weight("a", 1),
            weight("z", 2),
            weight("a", -4),
            weight("unused", 0),
            AllocationWeight {
                period: None,
                ..weight("a", -1)
            },
            AllocationWeight {
                period: Some("next".into()),
                ..weight("z", 10)
            },
        ];
        let expected = allocate_exact(&amounts, &weights, "Other").unwrap();
        let actual: Vec<_> = expected
            .iter()
            .map(|row| {
                (
                    row.period.as_deref(),
                    row.element.as_str(),
                    row.metrics["effective_cost"].clone(),
                )
            })
            .collect();
        let period = amounts[0].period.as_deref();
        assert_eq!(
            actual,
            [
                (period, "a", BigDecimal::from(3)),
                (period, "z", BigDecimal::from(9)),
                (None, "Other", BigDecimal::from(-5)),
                (Some("next"), "z", BigDecimal::from(7)),
                (period, "a", BigDecimal::from(-2)),
                (period, "z", BigDecimal::from(-6)),
            ]
        );
        for _ in 0..weights.len() {
            weights.rotate_left(1);
            assert_eq!(
                allocate_exact(&amounts, &weights, "Other").unwrap(),
                expected
            );
        }
    }

    #[test]
    fn tiny_recipients_keep_their_sign_and_every_metric_reconciles() {
        let mut source = amount(1);
        let _previous = source
            .metrics
            .insert("billed_cost".to_string(), BigDecimal::from(-1));
        let _previous = source
            .metrics
            .insert("list_cost".to_string(), BigDecimal::from(0));
        let tiny: BigDecimal = "1e-120".parse().unwrap();
        let small = |element| AllocationWeight {
            weight: tiny.clone(),
            ..weight(element, 1)
        };
        let amounts = [source];
        for mut weights in [
            vec![weight("b", 1), small("c")],
            vec![small("a"), weight("b", 1), small("c")],
            vec![weight("a", 1), weight("b", 1), weight("c", 1), small("z")],
        ] {
            let rows = allocate_exact(&amounts, &weights, "Other").unwrap();
            assert_eq!(rows.len(), weights.len());
            weights.reverse();
            assert_eq!(allocate_exact(&amounts, &weights, "Other").unwrap(), rows);
            for (metric, total) in &amounts[0].metrics {
                let sum: BigDecimal = rows.iter().map(|row| row.metrics[metric].clone()).sum();
                assert_eq!(&sum, total);
                for row in &rows {
                    assert_eq!(row.metrics[metric].sign(), total.sign());
                    if row.element == "z" {
                        // Three recurring thirds leave a same-sign rounding error
                        // many orders of magnitude larger than the tiny share.
                        assert_eq!(row.metrics[metric], total * &tiny / BigDecimal::from(3));
                    } else if weights.len() < 4 && row.element != "b" {
                        assert_eq!(row.metrics[metric], total * &tiny);
                    }
                }
            }
        }
    }

    #[test]
    fn even_allocation_reconciles_repeating_decimal_exactly() {
        let weights = [weight("c", 1), weight("b", 1), weight("a", 1)];
        for value in [100, -100] {
            let rows = allocate_exact(&[amount(value)], &weights, "Unallocated").unwrap();
            let total = BigDecimal::from(value);
            let third = &total / BigDecimal::from(3);
            assert_eq!(rows.len(), 3);
            assert_eq!(rows[0].metrics["effective_cost"], third);
            assert_eq!(rows[1].metrics["effective_cost"], third);
            assert_eq!(rows[2].element, "c");
            assert_eq!(rows[2].metrics["effective_cost"], total - &third - &third);
        }
    }

    #[test]
    fn missing_positive_weights_preserves_cost_in_fallback() {
        let rows = allocate_exact(&[amount(25)], &[], "Unallocated")
            .expect("fallback allocation succeeds");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].element, "Unallocated");
        assert_eq!(rows[0].metrics["effective_cost"], BigDecimal::from(25));
    }
}
