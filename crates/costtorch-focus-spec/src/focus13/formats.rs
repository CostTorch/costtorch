//! Raw FOCUS 1.3 attribute checks, before compatibility normalization.
//!
//! Source: the v1.3 tag of the official FOCUS specification, attributes section.
//! These checks do not change ingestion's storage parsers or infer provider
//! facts from a value's spelling. Attribute outcomes retain missing evidence.

use std::collections::{BTreeMap, BTreeSet};
use std::{fmt, io};

use bigdecimal::num_bigint::BigInt;
use chrono::DateTime;
use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::{Value, value::RawValue};

/// Check a model format function against its original, non-null field.
pub fn evaluate_format(function: &str, column: &str, value: &str) -> Option<Result<(), String>> {
    Some(match function {
        "FormatDateTime" => datetime(value),
        "FormatNumeric" | "JSONFormatNumeric" => numeric(value),
        // The caller has already decoded UTF-8. Provider preservation/history
        // requirements are evaluated separately and cannot be proved here.
        "CheckNationalCurrency" => national_currency(value),
        "FormatCurrency" if column == "BillingCurrency" => national_currency(value),
        "FormatString" | "JSONFormatString" | "FormatCurrency" => Ok(()), // Virtual currency is allowed.
        "FormatUnit" | "JSONFormatUnit" => unit(value),
        "FormatKeyValue" => key_value(value),
        "FormatJSON" => json_object(value),
        _ => return None,
    })
}

/// Check extended ISO 8601 UTC date/time, retaining optional fractional seconds.
///
/// FOCUS requires T, two-digit seconds and Z, but does not set fractional
/// precision. Fractions are checked lexically; no rounding or storage limit is
/// applied. RFC 3339 section 5.6 documents this extended ISO 8601 profile.
pub(super) fn datetime(value: &str) -> Result<(), String> {
    let bytes = value.as_bytes();
    if bytes.len() < 20
        || !bytes[..19]
            .iter()
            .enumerate()
            .all(|(index, byte)| match index {
                4 | 7 => *byte == b'-',
                10 => *byte == b'T',
                13 | 16 => *byte == b':',
                _ => byte.is_ascii_digit(),
            })
        || bytes.last() != Some(&b'Z')
    {
        return Err("expected extended ISO 8601 UTC date/time with T and Z".to_owned());
    }
    if bytes.len() > 20 {
        let fraction = &bytes[19..bytes.len() - 1];
        if fraction.len() < 2
            || !matches!(fraction[0], b'.' | b',')
            || !fraction[1..].iter().all(u8::is_ascii_digit)
        {
            return Err(
                "fractional seconds require an ISO decimal separator followed by digits".to_owned(),
            );
        }
    }
    let whole_seconds = format!("{}Z", &value[..19]);
    DateTime::parse_from_rfc3339(&whole_seconds)
        .map(|_| ())
        .map_err(|error| format!("invalid ISO 8601 calendar date or time: {error}"))
}

/// Check exact numeric notation without imposing database precision limits.
pub(super) fn numeric(value: &str) -> Result<(), String> {
    let (mantissa, exponent) = value
        .split_once('E')
        .map_or((value, None), |(m, e)| (m, Some(e)));
    if !decimal_mantissa(mantissa) {
        return Err(
            "expected a single integer or decimal, without positive sign or qualifiers".to_owned(),
        );
    }
    if exponent.is_some_and(|exponent| !integer(exponent)) {
        return Err(
            "scientific notation requires E and an integer exponent without a positive sign"
                .to_owned(),
        );
    }
    Ok(())
}

fn decimal_mantissa(value: &str) -> bool {
    let unsigned = value.strip_prefix('-').unwrap_or(value);
    let mut points = 0;
    let mut digits = 0;
    for byte in unsigned.bytes() {
        match byte {
            b'.' => points += 1,
            b'0'..=b'9' => digits += 1,
            _ => return false,
        }
    }
    points <= 1 && digits > 0
}

fn integer(value: &str) -> bool {
    let unsigned = value.strip_prefix('-').unwrap_or(value);
    !unsigned.is_empty() && unsigned.bytes().all(|byte| byte.is_ascii_digit())
}

/// Check a national currency code against the pinned SIX current/historic lists.
pub(super) fn national_currency(value: &str) -> Result<(), String> {
    const CODES: &str =
        include_str!("../../../../specifications/focus/1.3/national-currency-codes.txt");
    if value.len() == 3
        && value.bytes().all(|byte| byte.is_ascii_uppercase())
        && CODES.lines().any(|code| code == value)
    {
        Ok(())
    } else {
        Err(
            "expected a national ISO 4217 alphabetic currency code from the pinned SIX list"
                .to_owned(),
        )
    }
}

// Raw subvalues distinguish a real object containing serde_json's reserved
// number key from the internal map used by its arbitrary-precision decoder.
// They also preserve duplicate keys and lexical numeric precision until checks.
struct RawObject(Vec<(String, Box<RawValue>)>);

impl<'de> Deserialize<'de> for RawObject {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(RawObjectVisitor)
    }
}

struct RawObjectVisitor;

impl<'de> Visitor<'de> for RawObjectVisitor {
    type Value = RawObject;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a JSON object with unique keys")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut object: A) -> Result<RawObject, A::Error> {
        let mut values = Vec::new();
        let mut keys = BTreeSet::new();
        while let Some((key, value)) = object.next_entry::<String, Box<RawValue>>()? {
            if !keys.insert(key.clone()) {
                return Err(de::Error::custom("duplicate JSON object key"));
            }
            values.push((key, value));
        }
        Ok(RawObject(values))
    }
}

/// Decode exact JSON values while rejecting duplicate keys at every depth.
///
/// # Errors
/// Returns an explanation for malformed JSON, duplicate keys, or nesting deeper
/// than the decoder's 128-level resource limit. A conservative 512 MiB allocation
/// preflight bounds parser allocations before decoding; this is a resource limit,
/// not a FOCUS violation or a process-wide memory guarantee. The three-level FOCUS
/// nesting recommendation is evaluated separately as a SHOULD requirement.
pub fn parse_json(value: &str) -> Result<Value, String> {
    parse_json_with_budget(value, super::DEFAULT_TABLE_ALLOCATION_BYTES)
}

fn parse_json_with_budget(value: &str, max_allocation_bytes: usize) -> Result<Value, String> {
    json_allocation_preflight(value, max_allocation_bytes).map_err(|error| error.to_string())?;
    parse_json_level(value, 0)
}

pub(crate) fn json_allocation_preflight(line: &str, limit: usize) -> io::Result<()> {
    // RawValue copies may coexist at each nesting level; token overhead covers
    // Value/map/array entries. Strings are scanned without decoding or copying.
    // This intentionally overestimates rather than allocating to discover a limit.
    let mut budget = super::TableAllocationBudget::new(limit);
    let mut quoted = false;
    let mut escaped = false;
    let mut depth = 0_usize;
    let mut maximum_depth = 0_usize;
    let mut estimate = || -> io::Result<()> {
        for byte in line.bytes() {
            if quoted {
                if escaped {
                    escaped = false;
                } else if byte == b'\\' {
                    escaped = true;
                } else if byte == b'"' {
                    quoted = false;
                }
                continue;
            }
            match byte {
                b'"' => quoted = true,
                b'{' | b'[' => {
                    depth = depth.saturating_add(1);
                    maximum_depth = maximum_depth.max(depth);
                    budget.charge(128)?;
                }
                b'}' | b']' => depth = depth.saturating_sub(1),
                b',' | b':' => budget.charge(128)?,
                _ => {}
            }
        }
        let copies = maximum_depth.saturating_add(4);
        let bytes = line
            .len()
            .checked_mul(copies)
            .ok_or_else(|| io::Error::other("JSON allocation size overflow"))?;
        budget.charge(bytes)
    };
    estimate().map_err(|_| {
        io::Error::other("JSON allocation preflight exceeds the decoder resource limit")
    })
}

/// Whether a JSON check stopped at an evaluator limit rather than a violation.
pub(super) fn is_resource_limit(message: &str) -> bool {
    message.contains("decoder resource limit") || message.contains("recursion limit exceeded")
}

fn parse_json_level(value: &str, depth: usize) -> Result<Value, String> {
    if depth > 128 {
        return Err("JSON exceeds the 128-level decoder resource limit".to_owned());
    }
    match value.trim_start().as_bytes().first() {
        Some(b'{') => {
            let RawObject(object) =
                serde_json::from_str(value).map_err(|error| error.to_string())?;
            let mut values = serde_json::Map::new();
            for (key, raw) in object {
                let _ = values.insert(key, parse_json_level(raw.get(), depth + 1)?);
            }
            Ok(Value::Object(values))
        }
        Some(b'[') => {
            let array: Vec<Box<RawValue>> =
                serde_json::from_str(value).map_err(|error| error.to_string())?;
            array
                .iter()
                .map(|raw| parse_json_level(raw.get(), depth + 1))
                .collect::<Result<Vec<_>, _>>()
                .map(Value::Array)
        }
        _ => {
            let parsed: Value = serde_json::from_str(value).map_err(|error| error.to_string())?;
            if parsed.is_number() {
                // The public Number parser normalizes E, exponent signs and -0.
                // 1.0.157 moved the spelling-preserving constructor into a private
                // trait. Keep it local to numbers already validated above.
                use serde_json::__private157::NumberTestingExt as _;
                Ok(Value::Number(serde_json::Number::from_string_unchecked(
                    value.trim().to_owned(),
                )))
            } else {
                Ok(parsed)
            }
        }
    }
}

fn object(value: &str) -> Result<Value, String> {
    let parsed = parse_json(value)?;
    if parsed.is_object() {
        Ok(parsed)
    } else {
        Err("expected a serialized JSON object".to_owned())
    }
}

/// Check an object whose values are all JSON scalars.
pub(super) fn key_value(value: &str) -> Result<(), String> {
    let parsed = object(value)?;
    if parsed.as_object().is_some_and(|object| {
        object
            .values()
            .all(|value| !value.is_array() && !value.is_object())
    }) {
        Ok(())
    } else {
        Err("key-value object values must be number, string, boolean or null; containers are forbidden".to_owned())
    }
}

/// Check object and array constraints, retaining exact numeric comparisons.
pub(super) fn json_object(value: &str) -> Result<(), String> {
    let parsed = object(value)?;
    check_arrays(&parsed, true, true, true)
}

fn check_arrays(
    value: &Value,
    homogeneous: bool,
    unique: bool,
    non_null: bool,
) -> Result<(), String> {
    match value {
        Value::Object(object) => {
            for child in object.values() {
                check_arrays(child, homogeneous, unique, non_null)?;
            }
        }
        Value::Array(array) => {
            let mut elements = BTreeSet::new();
            for child in array {
                if non_null && child.is_null() {
                    return Err("JSON array elements must not be null".to_owned());
                }
                if homogeneous
                    && array
                        .first()
                        .is_some_and(|first| json_kind(first) != json_kind(child))
                {
                    return Err("JSON array elements must have the same type".to_owned());
                }
                if unique && !elements.insert(canonical_json(child)?) {
                    return Err("JSON array elements must not repeat".to_owned());
                }
                check_arrays(child, homogeneous, unique, non_null)?;
            }
        }
        _ => {}
    }
    Ok(())
}

const fn json_kind(value: &Value) -> u8 {
    match value {
        Value::Null => 0,
        Value::Bool(_) => 1,
        Value::Number(_) => 2,
        Value::String(_) => 3,
        Value::Array(_) => 4,
        Value::Object(_) => 5,
    }
}

// Sorted object keys and normalized decimal coefficients make equality semantic,
// without floating-point rounding, exponent expansion, or quadratic array scans.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum CanonicalJson {
    Null,
    Bool(bool),
    Number(bool, String, BigInt),
    String(String),
    Array(Vec<Self>),
    Object(BTreeMap<String, Self>),
}

fn canonical_json(value: &Value) -> Result<CanonicalJson, String> {
    Ok(match value {
        Value::Null => CanonicalJson::Null,
        Value::Bool(value) => CanonicalJson::Bool(*value),
        Value::String(value) => CanonicalJson::String(value.clone()),
        Value::Number(number) => {
            let text = number.as_str();
            if text.len() > 10_000 {
                return Err("JSON numeric equality exceeds the decoder resource limit".to_owned());
            }
            let (mantissa, exponent) = text.split_once(['e', 'E']).unwrap_or((text, "0"));
            let exponent = exponent
                .parse::<BigInt>()
                .map_err(|error| format!("invalid JSON numeric exponent: {error}"))?;
            let negative = mantissa.starts_with('-');
            let unsigned = mantissa.strip_prefix('-').unwrap_or(mantissa);
            let (integer, fraction) = unsigned.split_once('.').unwrap_or((unsigned, ""));
            let digits = format!("{integer}{fraction}");
            let leading_trimmed = digits.trim_start_matches('0');
            let significant = leading_trimmed.trim_end_matches('0');
            if significant.is_empty() {
                CanonicalJson::Number(false, "0".to_owned(), BigInt::from(0))
            } else {
                let exponent = exponent - BigInt::from(fraction.len())
                    + BigInt::from(leading_trimmed.len() - significant.len());
                CanonicalJson::Number(negative, significant.to_owned(), exponent)
            }
        }
        Value::Array(array) => {
            CanonicalJson::Array(array.iter().map(canonical_json).collect::<Result<_, _>>()?)
        }
        Value::Object(object) => CanonicalJson::Object(
            object
                .iter()
                .map(|(key, value)| canonical_json(value).map(|value| (key.clone(), value)))
                .collect::<Result<_, _>>()?,
        ),
    })
}

const DATA_UNITS: &[&str] = &[
    "b", "B", "Kb", "KB", "Mb", "MB", "Gb", "GB", "Tb", "TB", "Pb", "PB", "Eb", "EB", "Kib", "KiB",
    "Mib", "MiB", "Gib", "GiB", "Tib", "TiB", "Pib", "PiB", "Eib", "EiB",
];
const TIME_UNITS: &[&str] = &["Year", "Month", "Day", "Hour", "Minute", "Second"];

/// Check unit capitalization, permitted quantities, and data abbreviations.
///
/// Explicit v1.3 examples GB-Hours/MB-Days remain accepted despite the later
/// composite separator sentence; other composites use slash/space.
pub(super) fn unit(value: &str) -> Result<(), String> {
    if value.is_empty() || value.trim() != value || value.contains(" per ") {
        return Err("expected a nonempty unit without surrounding spaces or 'per'".to_owned());
    }
    if value.contains('-') {
        let Some((base, time)) = value.split_once('-') else {
            return Err("invalid unit separator".to_owned());
        };
        if !TIME_UNITS.iter().any(|unit| time == format!("{unit}s")) {
            return Err(
                "hyphen units are limited to the explicit singular-unit/plural-time examples"
                    .to_owned(),
            );
        }
        return unit_component(base);
    }
    for part in value.split('/') {
        if part.is_empty() {
            return Err("empty component in composite unit".to_owned());
        }
        let mut tokens = part.split(' ').peekable();
        if let Some(token) = tokens.peek().copied()
            && token
                .bytes()
                .next()
                .is_some_and(|byte| byte.is_ascii_digit())
        {
            if !token.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err("unit quantities and intervals must be whole numbers".to_owned());
            }
            let _ = tokens.next();
            if tokens.peek().is_none() {
                return Err("unit quantity requires a unit noun".to_owned());
            }
        }
        for token in tokens {
            unit_component(token)?;
        }
    }
    Ok(())
}

fn unit_component(value: &str) -> Result<(), String> {
    if DATA_UNITS.contains(&value) {
        return Ok(());
    }
    let lower = value.to_ascii_lowercase();
    let singular = lower.strip_suffix('s').unwrap_or(&lower);
    if DATA_UNITS.iter().any(|unit| {
        unit.eq_ignore_ascii_case(value) || format!("{unit}s").eq_ignore_ascii_case(value)
    }) || singular.ends_with("byte")
        || singular.ends_with("bit")
        || ["yb", "zb", "yib", "zib", "rb", "qb", "rib", "qib"].contains(&singular)
    {
        return Err(
            "data size units must use the specified case-sensitive abbreviations, at most exa/exbi"
                .to_owned(),
        );
    }
    if TIME_UNITS
        .iter()
        .any(|unit| unit.eq_ignore_ascii_case(singular))
    {
        return if TIME_UNITS.contains(&value)
            || TIME_UNITS.iter().any(|unit| value == format!("{unit}s"))
        {
            Ok(())
        } else {
            Err("time units must use the specified capitalization".to_owned())
        };
    }
    if [
        "yr",
        "yrs",
        "mo",
        "mos",
        "wk",
        "wks",
        "week",
        "hr",
        "hrs",
        "min",
        "mins",
        "sec",
        "secs",
        "millisecond",
        "microsecond",
        "nanosecond",
    ]
    .contains(&singular)
    {
        return Err("time units must be Year, Month, Day, Hour, Minute or Second".to_owned());
    }
    if value.chars().next().is_some_and(char::is_uppercase) {
        Ok(())
    } else {
        Err("new count-based unit nouns must be capitalized".to_owned())
    }
}

use super::{DatasetTable, RequirementLevel, RuleResult, RuleStatus};
use costtorch_core::FocusDataset;

const CAU_DATES: &[&str] = &[
    "BillingPeriodStart",
    "BillingPeriodEnd",
    "ChargePeriodStart",
    "ChargePeriodEnd",
];
const CCT_DATES: &[&str] = &[
    "ContractPeriodStart",
    "ContractPeriodEnd",
    "ContractCommitmentPeriodStart",
    "ContractCommitmentPeriodEnd",
];
const CAU_NUMBERS: &[&str] = &[
    "BilledCost",
    "ContractedCost",
    "ContractedUnitPrice",
    "EffectiveCost",
    "ListCost",
    "ListUnitPrice",
    "ConsumedQuantity",
    "PricingQuantity",
    "PricingCurrencyListUnitPrice",
    "PricingCurrencyContractedUnitPrice",
    "PricingCurrencyEffectiveCost",
    "CommitmentDiscountQuantity",
];
const CCT_NUMBERS: &[&str] = &["ContractCommitmentCost", "ContractCommitmentQuantity"];
const KEY_VALUES: &[&str] = &["Tags", "AllocatedTags", "SkuPriceDetails"];
const JSON_OBJECTS: &[&str] = &["AllocatedMethodDetails", "ContractApplied"];

/// Evaluate one raw attribute requirement, keeping external semantics unknown.
///
/// This explicit rule-ID mapping is part of the coverage inventory. Unowned IDs
/// return None so the caller must expose, rather than silently pass, missing work.
pub fn evaluate_attribute(
    rule_id: &str,
    table: &DatasetTable,
    dataset: FocusDataset,
) -> Option<RuleResult> {
    let mut requirement = if matches!(rule_id, "StringHandling-A-008-C" | "UnitFormat-A-002-O") {
        RequirementLevel::May
    } else if rule_id.ends_with("-O") {
        RequirementLevel::Should
    } else {
        RequirementLevel::Must
    };
    let dates = if dataset == FocusDataset::ContractCommitment {
        CCT_DATES
    } else {
        CAU_DATES
    };
    let numbers = if dataset == FocusDataset::ContractCommitment {
        CCT_NUMBERS
    } else {
        CAU_NUMBERS
    };
    let units: &[&str] = if dataset == FocusDataset::ContractCommitment {
        &["ContractCommitmentUnit"]
    } else {
        &["ConsumedUnit", "PricingUnit", "CommitmentDiscountUnit"]
    };
    let unknown = match rule_id {
        "StringHandling-A-002-O" | "StringHandling-A-003-M" => Some(
            "original producer/end-user values are required to verify preservation of casing and spacing",
        ),
        "StringHandling-A-004-M"
        | "StringHandling-A-005-M"
        | "StringHandling-A-006-M"
        | "StringHandling-A-008-C" => Some(
            "entity change history and earlier billing periods are required; corrections may use changed mutable names",
        ),
        "NullHandling-A-001-C" | "NullHandling-A-002-M" => Some(
            "CSV does not establish whether empty text or a placeholder represents absence; producer null encoding and source evidence are required",
        ),
        "NumericFormat-A-012-M" | "NumericFormat-A-013-O" => {
            Some("published column-definition types, precision and scale are required")
        }
        "CurrencyFormat-A-002-C" => Some(
            "virtual-currency classification and original string values require provider evidence",
        ),
        "DateTimeFormat-A-007-O" | "NumericFormat-A-001-O" | "CurrencyFormat-A-003-O" => {
            Some("custom column type declarations are required to select the applicable fields")
        }
        "JsonObjectFormat-A-009-M" => Some(
            "column-specific JSON shape requirements are evaluated under their individual column rules",
        ),
        "JsonObjectFormat-A-010-M" => {
            Some("the provider's documented custom JSON schemas are required")
        }
        _ => None,
    };
    if let Some(message) = unknown {
        return Some(RuleResult {
            rule_id: rule_id.to_owned(),
            requirement,
            status: RuleStatus::Unknown,
            message: message.to_owned(),
            rows: Vec::new(),
        });
    }
    let columns: &[&str] = match rule_id {
        "DateTimeFormat-A-001-M"
        | "DateTimeFormat-A-002-M"
        | "DateTimeFormat-A-004-M"
        | "DateTimeFormat-A-005-M"
        | "DateTimeFormat-A-006-M" => dates,
        "NumericFormat-A-002-M"
        | "NumericFormat-A-003-M"
        | "NumericFormat-A-004-M"
        | "NumericFormat-A-005-M"
        | "NumericFormat-A-006-M"
        | "NumericFormat-A-007-M"
        | "NumericFormat-A-008-M"
        | "NumericFormat-A-009-M"
        | "NumericFormat-A-010-M"
        | "NumericFormat-A-011-M" => numbers,
        "CurrencyFormat-A-001-C" => &["BillingCurrency"],
        "KeyValueFormat-A-001-M"
        | "KeyValueFormat-A-002-M"
        | "KeyValueFormat-A-003-M"
        | "KeyValueFormat-A-004-M" => KEY_VALUES,
        "JsonObjectFormat-A-001-M"
        | "JsonObjectFormat-A-003-M"
        | "JsonObjectFormat-A-004-M"
        | "JsonObjectFormat-A-006-M"
        | "JsonObjectFormat-A-007-M"
        | "JsonObjectFormat-A-008-M"
        | "JsonObjectFormat-A-011-O" => JSON_OBJECTS,
        "UnitFormat-A-001-O" | "UnitFormat-A-002-O" | "UnitFormat-A-003-M"
        | "UnitFormat-A-004-C" => units,
        "StringHandling-A-007-O" => &[],
        _ => return None,
    };
    // Every v1.3 unit column invokes UnitFormat as a recommendation.
    if rule_id.starts_with("UnitFormat-") {
        requirement = RequirementLevel::Should;
    }
    if rule_id == "StringHandling-A-007-O" {
        return Some(RuleResult {
            rule_id: rule_id.to_owned(),
            requirement,
            status: RuleStatus::Unknown,
            message: "requires the per-row conditional nullability and wire null representation"
                .to_owned(),
            rows: Vec::new(),
        });
    }
    let mut rows = BTreeSet::new();
    let mut messages = BTreeMap::new();
    let mut checked = 0_usize;
    let mut failed = false;
    let mut unresolved = false;
    for (column_index, column) in table.headers.iter().enumerate() {
        if !columns.contains(&column.as_str()) {
            continue;
        }
        for (row_index, row) in table.rows.iter().enumerate() {
            let Some(value) = row.get(column_index) else {
                continue;
            };
            // The strict CSV boundary declares only empty cells as null. Do
            // not trim whitespace or reinterpret a literal NULL string.
            if table.is_null(row_index, column) {
                continue;
            }
            checked += 1;
            if let Err(message) = attribute_value(rule_id, value) {
                if is_resource_limit(&message) {
                    unresolved = true;
                } else {
                    failed = true;
                }
                let _ = rows.insert(row_index + 1);
                let _ = messages.entry(column.clone()).or_insert(message);
            }
        }
    }
    let status = if failed {
        RuleStatus::Failed
    } else if unresolved {
        RuleStatus::Unknown
    } else if checked == 0 {
        RuleStatus::NotApplicable
    } else {
        RuleStatus::Passed
    };
    let message = if messages.is_empty() {
        format!("checked {checked} non-null raw values for {rule_id}")
    } else {
        messages
            .into_iter()
            .map(|(column, reason)| format!("{column}: {reason}"))
            .collect::<Vec<_>>()
            .join("; ")
    };
    Some(RuleResult {
        rule_id: rule_id.to_owned(),
        requirement,
        status,
        message,
        rows: rows.into_iter().take(20).collect(),
    })
}

fn attribute_value(rule_id: &str, value: &str) -> Result<(), String> {
    let check = |valid, message: &str| {
        if valid {
            Ok(())
        } else {
            Err(message.to_owned())
        }
    };
    match rule_id {
        "DateTimeFormat-A-001-M" => check(
            datetime(value).is_ok()
                || DateTime::parse_from_rfc3339(value)
                    .is_ok_and(|date| date.offset().local_minus_utc() == 0),
            "date/time is not represented in UTC",
        ),
        "DateTimeFormat-A-002-M" => check(
            datetime(value).is_ok() || DateTime::parse_from_rfc3339(value).is_ok(),
            "invalid ISO 8601 extended date/time",
        ),
        "DateTimeFormat-A-004-M" => check(
            value.as_bytes().get(10) == Some(&b'T'),
            "date and time must be separated with T",
        ),
        "DateTimeFormat-A-005-M" => check(
            [11, 12, 14, 15, 17, 18]
                .iter()
                .all(|index| value.as_bytes().get(*index).is_some_and(u8::is_ascii_digit))
                && value.as_bytes().get(13) == Some(&b':')
                && value.as_bytes().get(16) == Some(&b':'),
            "hours, minutes and seconds must each have two digits",
        ),
        "DateTimeFormat-A-006-M" => check(value.ends_with('Z'), "date/time must end with Z"),
        "NumericFormat-A-004-M" => check(!value.contains('/'), "fractional notation is forbidden"),
        "NumericFormat-A-006-M" => check(
            !value.contains("E+") && !value.contains("e+"),
            "positive exponent must not include a sign",
        ),
        "NumericFormat-A-010-M" => check(
            !value.starts_with('+'),
            "positive values must not include a sign",
        ),
        "NumericFormat-A-002-M"
        | "NumericFormat-A-003-M"
        | "NumericFormat-A-005-M"
        | "NumericFormat-A-007-M"
        | "NumericFormat-A-008-M"
        | "NumericFormat-A-009-M"
        | "NumericFormat-A-011-M" => numeric(value),
        "CurrencyFormat-A-001-C" => national_currency(value),
        "KeyValueFormat-A-001-M" | "JsonObjectFormat-A-001-M" | "JsonObjectFormat-A-004-M" => {
            object(value).map(|_| ())
        }
        "KeyValueFormat-A-002-M" | "JsonObjectFormat-A-003-M" => parse_json(value).map(|_| ()),
        "KeyValueFormat-A-003-M" | "KeyValueFormat-A-004-M" => key_value(value),
        "JsonObjectFormat-A-006-M" => check_arrays(&object(value)?, true, false, false),
        "JsonObjectFormat-A-007-M" => check_arrays(&object(value)?, false, true, false),
        "JsonObjectFormat-A-008-M" => check_arrays(&object(value)?, false, false, true),
        "JsonObjectFormat-A-011-O" => check(
            json_depth(&object(value)?) <= 3,
            "JSON object exceeds the recommended three nesting levels",
        ),
        "UnitFormat-A-001-O" | "UnitFormat-A-002-O" | "UnitFormat-A-003-M"
        | "UnitFormat-A-004-C" => unit(value),
        _ => Err("unmapped attribute value check".to_owned()),
    }
}

fn json_depth(value: &Value) -> usize {
    match value {
        Value::Object(object) => 1 + object.values().map(json_depth).max().unwrap_or(0),
        Value::Array(array) => 1 + array.iter().map(json_depth).max().unwrap_or(0),
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn datetime_requires_original_utc_extended_representation() {
        for value in ["2024-02-29T12:34:56Z", "2026-01-01T00:00:00Z"] {
            assert!(datetime(value).is_ok(), "{value}");
        }
        for value in [
            "2025-02-29T00:00:00Z",
            "2026-01-01",
            "2026-01-01 00:00:00",
            "2026-01-01T00:00:00+00:00",
            "2026-01-01T01:00:00+01:00",
            "2026-01-01t00:00:00z",
            "2026-01-01T0:00:00Z",
            " 2026-01-01T00:00:00Z",
        ] {
            assert!(datetime(value).is_err(), "{value}");
        }
    }

    #[test]
    fn datetime_accepts_iso_fractional_seconds_without_storage_rounding() {
        // DateTimeFormat requires extended ISO 8601, T, two-digit seconds and Z.
        // It does not prescribe precision. RFC 3339 5.6 is an ISO 8601 profile
        // explicitly retaining fractional seconds in the extended UTC form.
        for value in [
            "2026-01-01T00:00:00.123Z",
            "2026-01-01T00:00:00.1234567890123456789Z",
            "2026-01-01T00:00:00,123Z",
        ] {
            assert!(datetime(value).is_ok(), "{value}");
        }
        assert!(datetime("2026-01-01T00:00:00.Z").is_err());
        assert!(datetime("2026-01-01T00:00:00.1+00:00").is_err());
    }

    #[test]
    fn numeric_accepts_exact_values_without_storage_precision_limits() {
        for value in [
            "-100.2",
            "-3",
            "4",
            "35.2E-7",
            "1.234",
            "12E9",
            "0",
            ".5",
            "999999999999999999999999999999999999999999999999999999.00000000000000000001",
            "1E999999999999999999999999999999999999999999999999",
        ] {
            assert!(numeric(value).is_ok(), "{value}");
        }
        for value in [
            "1 1/2",
            "35.2E+7",
            "35.24 x 10^7",
            "[3,5,8]",
            "sqrt(2)",
            "32 GiB",
            "$32",
            "3,432,342",
            "+333",
            "NaN",
            "Infinity",
            " 1",
            "1 ",
            "1e2",
            "1E",
            "-",
            ".",
            "1.2.3",
            "1E1.1",
        ] {
            assert!(numeric(value).is_err(), "{value}");
        }
    }

    #[test]
    fn currencies_use_membership_not_only_three_uppercase_letters() {
        for value in ["USD", "EUR", "JPY", "XOF", "BGN"] {
            assert!(national_currency(value).is_ok(), "{value}");
        }
        for value in [
            "ZZZ", "usd", "US", "USD ", "Credits", "XTS", "XXX", "XAU", "CHC", "ECV",
        ] {
            assert!(national_currency(value).is_err(), "{value}");
        }
    }

    #[test]
    fn json_parser_preflights_allocations_before_decoding() {
        let array = format!("[{}null]", "null,".repeat(4096));
        let error = parse_json_with_budget(&array, 32 * 1024)
            .map(|_| ())
            .expect_err("a small raw array can exceed the decoded allocation budget");
        assert!(error.contains("allocation preflight"), "{error}");
        assert!(is_resource_limit(&error), "{error}");

        let exact = parse_json_with_budget(
            r#"{"large":9007199254740993.000000000000000001,"exponent":1E2}"#,
            4096,
        )
        .unwrap();
        assert_eq!(
            exact["large"].to_string(),
            "9007199254740993.000000000000000001"
        );
        assert_eq!(exact["exponent"].to_string(), "1E2");
        let duplicate = parse_json_with_budget(r#"{"a":1,"a":2}"#, 4096).unwrap_err();
        assert!(duplicate.contains("duplicate"), "{duplicate}");
        assert!(!is_resource_limit(&duplicate));
    }

    #[test]
    fn json_parser_retains_exact_numbers_and_rejects_nested_duplicate_keys() {
        let parsed = parse_json(r#"{"n":9007199254740993.000000000000000001}"#).unwrap();
        assert_eq!(
            parsed["n"].to_string(),
            "9007199254740993.000000000000000001"
        );
        for value in [
            r#"{"a":1,"a":2}"#,
            r#"{"outer":{"a":1,"\u0061":2}}"#,
            r#"{"rows":[{"a":1,"a":2}]}"#,
        ] {
            let error = parse_json(value).unwrap_err();
            assert!(error.contains("duplicate"), "{error}");
        }
        assert!(parse_json(r#"{"a":1} trailing"#).is_err());
    }

    #[test]
    fn json_reserved_looking_keys_keep_their_object_meaning() {
        let parsed = parse_json(r#"{"$serde_json::private::Number":"12","other":3}"#).unwrap();
        assert_eq!(parsed["$serde_json::private::Number"], "12");
        assert_eq!(parsed["other"], 3);
        assert!(key_value(r#"{"$serde_json::private::Number":"12"}"#).is_ok());
    }

    #[test]
    fn json_numeric_spelling_survives_for_lexical_conformance() {
        for lexeme in ["1E2", "1E+2", "1e2", "1e+2", "-0", "1.00E-2"] {
            let parsed = parse_json(lexeme).unwrap();
            assert_eq!(parsed.to_string(), lexeme);
        }
    }

    #[test]
    fn invalid_numbers_cannot_enter_the_spelling_preserving_path() {
        for invalid in ["01", "1E+", "1.2.3", "-0 trailing", "1,2", "1E2 null"] {
            assert!(parse_json(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn key_value_allows_all_scalar_types_but_no_containers() {
        assert!(key_value(r#"{"text":"yes","count":2,"enabled":true,"empty":null}"#).is_ok());
        for value in [r#"{"a":{}}"#, r#"{"a":[]}"#, "[]", "null", r#""text""#] {
            assert!(key_value(value).is_err(), "{value}");
        }
    }

    #[test]
    fn object_arrays_are_homogeneous_unique_and_never_null() {
        for value in [
            r#"{"Elements":[{"a":1},{"a":2}],"empty":null}"#,
            r#"{"a":[1,2.1],"b":[true,false],"c":[]}"#,
        ] {
            assert!(json_object(value).is_ok(), "{value}");
        }
        for value in [
            r#"{"a":[1,"1"]}"#,
            r#"{"a":[null]}"#,
            r#"{"a":[1,1.0]}"#,
            r#"{"a":[{"x":1,"y":2},{"y":2.0,"x":1.00}]}"#,
            r#"{"a":[{"nested":[true,true]}]}"#,
        ] {
            assert!(json_object(value).is_err(), "{value}");
        }
        assert!(json_object(r#"{"a":[9007199254740992,9007199254740993]}"#).is_ok());
    }

    #[test]
    fn unit_grammar_covers_normative_examples_and_custom_counts() {
        for value in [
            "GB",
            "Seconds",
            "GB-Hours",
            "MB-Days",
            "GB/Hour",
            "PB/Day",
            "1000 Tokens",
            "Units/3 Months",
            "Requests/Day",
            "Widgets",
        ] {
            assert!(unit(value).is_ok(), "{value}");
        }
        for value in [
            "gigabyte-seconds",
            "terabyte",
            "GBs",
            "YB",
            "gb",
            "seconds",
            "1.5 Tokens",
            "Units/1.5 Months",
            "Requests per Day",
            "Widgets ",
        ] {
            assert!(unit(value).is_err(), "{value}");
        }
    }

    #[test]
    fn model_format_dispatch_covers_documented_functions_only() {
        assert_eq!(
            evaluate_format("FormatNumeric", "BilledCost", "10"),
            Some(Ok(()))
        );
        assert_eq!(
            evaluate_format("FormatString", "ResourceName", "  MiXeD  "),
            Some(Ok(()))
        );
        assert_eq!(
            evaluate_format("FormatCurrency", "PricingCurrency", "Tokens"),
            Some(Ok(()))
        );
        assert!(
            evaluate_format("CheckNationalCurrency", "BillingCurrency", "Tokens")
                .unwrap()
                .is_err()
        );
        assert!(
            evaluate_format("JSONFormatNumeric", "ContractApplied", "+1")
                .unwrap()
                .is_err()
        );
        assert!(evaluate_format("SomeUnknownFunction", "BilledCost", "10").is_none());
    }

    #[test]
    fn exact_json_equality_does_not_depend_on_database_exponent_bounds() {
        assert!(
            json_object(r#"{"a":[1e999999999999999999999,10e999999999999999999998]}"#).is_err()
        );
        assert!(json_object(r#"{"a":[0,-0.000e999999999999999999999]}"#).is_err());
        assert!(json_object(r#"{"a":[1e999999999999999999999,11e999999999999999999998]}"#).is_ok());
    }

    #[test]
    fn quantity_alone_is_not_a_unit_and_known_time_aliases_do_not_become_counts() {
        for value in ["1000", "Units/3", "1000 2000 Tokens", "Hrs", "Milliseconds"] {
            assert!(unit(value).is_err(), "{value}");
        }
    }

    #[test]
    fn custom_count_nouns_are_not_restricted_to_a_closed_ascii_alphabet() {
        for value in ["GPU2s", "Modèle", "API_Calls"] {
            assert!(unit(value).is_ok(), "{value}");
        }
    }

    #[test]
    fn parser_resource_limits_are_not_normative_json_failures() {
        let deep = format!("{}0{}", "{\"a\":".repeat(130), "}".repeat(130));
        let table = DatasetTable {
            headers: vec!["ContractApplied".to_owned()],
            rows: vec![vec![deep]],
            wire_types: None,
        };
        let outcome = evaluate_attribute(
            "JsonObjectFormat-A-003-M",
            &table,
            FocusDataset::CostAndUsage,
        )
        .unwrap();
        assert_eq!(outcome.status, RuleStatus::Unknown);
    }

    #[test]
    fn huge_json_exponents_are_lexically_valid_but_equality_is_bounded() {
        let number = format!("1E{}", "9".repeat(10_001));
        assert!(numeric(&number).is_ok());
        let table = DatasetTable {
            headers: vec!["ContractApplied".to_owned()],
            rows: vec![vec![format!("{{\"items\":[{number},2]}}")]],
            wire_types: None,
        };
        let outcome = evaluate_attribute(
            "JsonObjectFormat-A-007-M",
            &table,
            FocusDataset::CostAndUsage,
        )
        .unwrap();
        assert_eq!(outcome.status, RuleStatus::Unknown);
        assert!(outcome.message.contains("resource limit"));
    }

    #[test]
    fn attribute_checks_keep_rule_evidence_and_missing_context_separate() {
        let table =
            DatasetTable::from_csv("BilledCost,ContractApplied\n+1,\"{\"\"a\"\":[1,1.0]}\"\n")
                .unwrap();
        let positive =
            evaluate_attribute("NumericFormat-A-010-M", &table, FocusDataset::CostAndUsage)
                .unwrap();
        assert_eq!(positive.status, RuleStatus::Failed);
        assert_eq!(positive.rows, [1]);
        let fraction =
            evaluate_attribute("NumericFormat-A-004-M", &table, FocusDataset::CostAndUsage)
                .unwrap();
        assert_eq!(fraction.status, RuleStatus::Passed);
        let unique = evaluate_attribute(
            "JsonObjectFormat-A-007-M",
            &table,
            FocusDataset::CostAndUsage,
        )
        .unwrap();
        assert_eq!(unique.status, RuleStatus::Failed);
        let casing =
            evaluate_attribute("StringHandling-A-003-M", &table, FocusDataset::CostAndUsage)
                .unwrap();
        assert_eq!(casing.status, RuleStatus::Unknown);
        assert!(evaluate_attribute("NotARule", &table, FocusDataset::CostAndUsage).is_none());
    }
}
