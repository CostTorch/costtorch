//! Exact arithmetic limits for evidence, not FOCUS validity or storage limits.

use bigdecimal::BigDecimal;

use super::formats;

const MAX_LITERAL_BYTES: usize = 10_000;
const MAX_ABS_SCALE: u64 = 10_000;
const MAX_COEFFICIENT_BITS: u64 = 33_220;
const MAX_INVOICE_COEFFICIENT_BYTES: usize = 10_000;

#[derive(Debug, Clone, Copy)]
pub(super) enum EvidenceNumber {
    /// Catalog, charge and contract quantities and prices.
    Focus,
    BilledCost,
    /// JSON spelling is checked at the tag boundary, not by `FormatNumeric`.
    Tag,
}

impl EvidenceNumber {
    pub(super) fn parse(self, raw: &str) -> Option<BigDecimal> {
        if raw.len() > MAX_LITERAL_BYTES {
            return None;
        }
        if !matches!(self, Self::Tag) {
            formats::numeric(raw).ok()?;
        }
        raw.parse().ok().filter(|value| self.fits(value))
    }

    /// Also used for supplied amounts and intermediate products and sums.
    pub(super) fn fits(self, value: &BigDecimal) -> bool {
        let (coefficient, scale) = value.as_bigint_and_scale();
        if scale.unsigned_abs() > MAX_ABS_SCALE {
            return false;
        }
        match self {
            Self::Focus | Self::Tag => coefficient.bits() <= MAX_COEFFICIENT_BITS,
            // Invoice arithmetic counts the minus sign as well as decimal digits.
            Self::BilledCost => coefficient.to_str_radix(10).len() <= MAX_INVOICE_COEFFICIENT_BYTES,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::EvidenceNumber::{BilledCost, Focus, Tag};
    use bigdecimal::{BigDecimal, num_bigint::BigInt};

    #[test]
    fn only_tags_accept_json_exponent_spelling() {
        for raw in ["1e2", "1E+2", "1e+2"] {
            assert_eq!(Tag.parse(raw), Some(BigDecimal::from(100)));
            assert_eq!(Focus.parse(raw), None);
            assert_eq!(BilledCost.parse(raw), None);
        }
        for source in [Focus, BilledCost] {
            for raw in ["+1", "1_0", " 1", "1 "] {
                assert_eq!(source.parse(raw), None, "{raw:?}");
            }
        }
    }

    #[test]
    fn exact_conversion_bounds_literal_bytes_and_effective_scale_separately() {
        let exact = BigDecimal::new(BigInt::from(9_007_199_254_740_993_001_u64), 3);
        let at_limit = "9".repeat(10_000);
        let over_limit = format!("0.{}1", "0".repeat(9_998));
        for source in [Focus, BilledCost, Tag] {
            assert_eq!(source.parse("9007199254740993.001").as_ref(), Some(&exact));
            assert!(source.parse(&at_limit).is_some());
            assert!(source.parse(&over_limit).is_none());
            for raw in ["1E10000", "1.1E10001", "1E-10000"] {
                assert!(source.parse(raw).is_some(), "{raw}");
            }
            for raw in ["1E10001", "1.1E-10000", "1E-10001"] {
                assert!(source.parse(raw).is_none(), "{raw}");
            }
        }
    }

    #[test]
    fn arithmetic_budgets_distinguish_signed_decimal_length_from_magnitude_bits() {
        let amount = "9".repeat(10_000).parse::<BigDecimal>().unwrap();
        assert!(BilledCost.fits(&amount));
        let negative = -amount;
        assert!(!BilledCost.fits(&negative));
        assert!(Focus.fits(&negative));

        let last = BigDecimal::from(BigInt::from(1) << 33_219_usize);
        let over = BigDecimal::from(BigInt::from(1) << 33_220_usize);
        for source in [Focus, Tag] {
            assert!(source.fits(&last));
            assert!(!source.fits(&over));
        }
    }
}
