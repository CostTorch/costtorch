//! Exact decimal inputs at the PostgreSQL storage boundary.
//!
//! These are representation limits, not currency, sign or FOCUS certification
//! rules. Arithmetic stays in `BigDecimal`: even a sum of valid inputs may be
//! larger than a single `NUMERIC` value.

use std::str::FromStr;

use bigdecimal::BigDecimal;

/// A finite decimal that fits an unconstrained PostgreSQL `NUMERIC` without rounding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PgDecimal(BigDecimal);

/// Why an input cannot be represented as an exact decimal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum DecimalError {
    /// The input is not a decimal literal.
    #[error("invalid decimal literal")]
    Syntax,
    /// Storing this value would overflow or round its fractional part.
    #[error("decimal exceeds PostgreSQL NUMERIC bounds")]
    OutOfRange,
}

impl FromStr for PgDecimal {
    type Err = DecimalError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        // BigDecimal accepts digit separators and even ".-1" after joining
        // the mantissa. Only allow a sign at the beginning or in the exponent.
        let mantissa = text.split(['e', 'E']).next().unwrap_or_default();
        let unsigned = mantissa.strip_prefix(['+', '-']).unwrap_or(mantissa);
        if !unsigned
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte == b'.')
        {
            return Err(DecimalError::Syntax);
        }
        // Do not build an arbitrarily large BigInt just to reject it. No
        // exponent can place more significant digits within both limits.
        let significant = unsigned.trim_start_matches(['0', '.']);
        if significant.len() - usize::from(significant.contains('.')) > 131_072 + 16_383 {
            return Err(DecimalError::OutOfRange);
        }
        let value = text
            .parse::<BigDecimal>()
            .map_err(|_| DecimalError::Syntax)?;
        Self::try_from(value)
    }
}

impl TryFrom<BigDecimal> for PgDecimal {
    type Error = DecimalError;

    fn try_from(value: BigDecimal) -> Result<Self, Self::Error> {
        if !postgres_numeric_representable(&value) {
            return Err(DecimalError::OutOfRange);
        }
        Ok(Self(value))
    }
}

impl PgDecimal {
    /// Borrow the exact value without rescaling it.
    pub const fn as_decimal(&self) -> &BigDecimal {
        &self.0
    }

    /// Take the decimal for arithmetic or binding.
    pub fn into_inner(self) -> BigDecimal {
        self.0
    }
}

/// Check an existing value without expanding its exponent or cloning its coefficient.
pub fn postgres_numeric_representable(value: &BigDecimal) -> bool {
    let scale = value.fractional_digit_count();
    scale <= 16_383 && i128::from(value.digits()) - i128::from(scale) <= 131_072
}
