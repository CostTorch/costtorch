//! Re-encode FOCUS JSON Lines records for the existing CSV ingestion boundary.
//!
//! This changes only the transport encoding. FOCUS column names and values are
//! retained; native provider billing schemas are not mapped or synthesized.

use serde::Deserialize;
use serde::de::{MapAccess, Visitor};
use serde_json::{Value, value::RawValue};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};

use crate::focus13::formats::json_allocation_preflight;
use crate::focus13::{
    DEFAULT_TABLE_ALLOCATION_BYTES, DatasetTable, TableAllocationBudget, WireType,
};

/// A JSON Lines export could not be re-encoded without losing its structure.
#[derive(Debug, thiserror::Error)]
pub enum FocusJsonLinesError {
    /// A line was malformed JSON or repeated a column name.
    #[error("failed to decode FOCUS JSON record on line {line}")]
    Json {
        /// One-based physical input line.
        line: usize,
        /// Underlying JSON decoding error.
        #[source]
        source: serde_json::Error,
    },
    /// A record contained an unsupported FOCUS column value or no columns.
    #[error("invalid FOCUS JSON record on line {line}: {reason}")]
    Shape {
        /// One-based physical input line.
        line: usize,
        /// Safe description of the invalid shape.
        reason: String,
    },
    /// CSV encoding failed, including exceeding the output byte budget.
    #[error("failed to encode FOCUS JSON records as CSV")]
    Csv(#[from] csv::Error),
    /// Final buffered output could not be flushed.
    #[error("failed to finish FOCUS JSON record conversion")]
    Output(#[from] io::Error),
    /// A preflight or retained-table allocation exceeds the decoder's resource limit.
    #[error("FOCUS JSON decoder allocation resource limit: {0}")]
    ResourceLimit(#[source] io::Error),
    /// Prepared text was not valid UTF-8.
    #[error("failed to decode re-encoded FOCUS CSV as UTF-8")]
    Encoding(#[from] std::string::FromUtf8Error),
}

struct JsonRecord(BTreeMap<String, Value>);

impl<'de> Deserialize<'de> for JsonRecord {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserialize_record(deserializer, None)
    }
}

fn deserialize_record<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
    allocation: Option<usize>,
) -> Result<JsonRecord, D::Error> {
    struct RecordVisitor {
        allocation: Option<usize>,
    }
    impl<'de> Visitor<'de> for RecordVisitor {
        type Value = JsonRecord;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a FOCUS record object with unique column names")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut fields = BTreeMap::new();
            while let Some((key, raw)) = map.next_entry::<String, Box<RawValue>>()? {
                if let Some(limit) = self.allocation {
                    json_allocation_preflight(raw.get(), limit)
                        .map_err(serde::de::Error::custom)?;
                }
                let value = crate::focus13::formats::parse_json(raw.get())
                    .map_err(serde::de::Error::custom)?;
                if crate::columns::JSON_COLUMNS.contains(&key.as_str())
                    && let Some(text) = value.as_str()
                    && text.trim_start().starts_with(['{', '['])
                {
                    // Decode the outer string first, then bound its JSON
                    // structure before allocating nested Values/RawValues.
                    if let Some(limit) = self.allocation {
                        json_allocation_preflight(text, limit).map_err(serde::de::Error::custom)?;
                    }
                    let _ = crate::focus13::formats::parse_json(text)
                        .map_err(serde::de::Error::custom)?;
                }
                if fields.insert(key, value).is_some() {
                    return Err(serde::de::Error::custom("duplicate FOCUS column name"));
                }
            }
            Ok(JsonRecord(fields))
        }
    }
    deserializer.deserialize_map(RecordVisitor { allocation })
}

struct BoundedOutput {
    bytes: Vec<u8>,
    limit: usize,
}

struct CountedOutput {
    written: usize,
    limit: usize,
}

impl Write for CountedOutput {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.limit.saturating_sub(self.written) {
            return Err(io::Error::other(
                "re-encoded CSV exceeds the file byte budget",
            ));
        }
        self.written += bytes.len();
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Write for BoundedOutput {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.limit.saturating_sub(self.bytes.len()) {
            return Err(io::Error::other(
                "re-encoded CSV exceeds the file byte budget",
            ));
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Convert one FOCUS JSON object per line into CSV with sorted union headers.
///
/// Exact JSON decimal text survives without floating-point conversion. JSON
/// object columns remain JSON text. An explicit null key contributes a header;
/// both its cell and an absent key become a FOCUS null cell. No missing account,
/// provider, currency, or other scope is inferred. Blank lines are invalid so
/// record ordinals stay aligned with the source. The output is bounded while
/// writing, including expansion from sparse records into a rectangular table.
///
/// # Errors
///
/// Returns an error for malformed JSON, duplicate columns, non-object records,
/// nested values in scalar columns, or output larger than `max_csv_bytes`.
pub fn focus_json_lines_to_csv(
    content: &str,
    max_csv_bytes: usize,
) -> Result<String, FocusJsonLinesError> {
    let headers = collect_headers(content, None)?;
    let mut writer = csv::Writer::from_writer(BoundedOutput {
        bytes: Vec::new(),
        limit: max_csv_bytes,
    });
    writer.write_record(&headers)?;
    for (index, line) in content.lines().enumerate() {
        let record = parse_record(line, index + 1)?;
        let cells = headers.iter().map(|column| match record.0.get(column) {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(value)) => value.clone(),
            Some(value) => canonical_numbers(value).to_string(),
        });
        writer.write_record(cells)?;
    }
    let output = writer
        .into_inner()
        .map_err(csv::IntoInnerError::into_error)?;
    Ok(String::from_utf8(output.bytes)?)
}

/// Decode JSON Lines for strict validation, retaining native types and spelling.
///
/// Unlike compatibility ingestion's canonical CSV, this boundary preserves
/// numeric exponent spelling and distinguishes an empty JSON string from null.
/// The rectangular representation is bounded by its CSV-encoded byte size.
///
/// # Errors
/// Returns an error for invalid JSON, duplicate keys, unsupported nesting,
/// excessive columns, or expanded data larger than `max_csv_bytes`.
pub fn focus_json_lines_to_table(
    content: &str,
    max_csv_bytes: usize,
) -> Result<DatasetTable, FocusJsonLinesError> {
    focus_json_lines_to_table_with_budget(content, max_csv_bytes, DEFAULT_TABLE_ALLOCATION_BYTES)
}

/// Decode strict JSON Lines within an explicit dense-table allocation budget.
///
/// Conservative per-record parsing estimates run before JSON allocation. Dense
/// union-header expansion and string storage are charged before construction.
/// The allocation budget is a decoder resource limit, not a FOCUS requirement.
///
/// # Errors
/// Returns an input error for malformed data or exceeded decoded/allocation budgets.
pub fn focus_json_lines_to_table_with_budget(
    content: &str,
    max_csv_bytes: usize,
    max_allocation_bytes: usize,
) -> Result<DatasetTable, FocusJsonLinesError> {
    for line in content.lines() {
        json_allocation_preflight(line, max_allocation_bytes)
            .map_err(FocusJsonLinesError::ResourceLimit)?;
    }
    let collected = collect_headers(content, Some(max_allocation_bytes))?;
    let row_count = content.lines().count();
    let cells = row_count.checked_mul(collected.len()).ok_or_else(|| {
        FocusJsonLinesError::ResourceLimit(io::Error::other("JSON table allocation size overflow"))
    })?;
    let mut budget = TableAllocationBudget::new(max_allocation_bytes);
    budget
        .charge_items::<String>(collected.len())
        .map_err(FocusJsonLinesError::ResourceLimit)?;
    budget
        .charge_items::<Vec<String>>(row_count)
        .map_err(FocusJsonLinesError::ResourceLimit)?;
    budget
        .charge_items::<Vec<WireType>>(row_count)
        .map_err(FocusJsonLinesError::ResourceLimit)?;
    budget
        .charge_items::<String>(cells)
        .map_err(FocusJsonLinesError::ResourceLimit)?;
    budget
        .charge_items::<WireType>(cells)
        .map_err(FocusJsonLinesError::ResourceLimit)?;
    let mut headers = Vec::with_capacity(collected.len());
    for header in collected {
        // Move the already parsed header, charging its actual String capacity.
        budget
            .charge(header.capacity())
            .map_err(FocusJsonLinesError::ResourceLimit)?;
        headers.push(header);
    }
    let mut writer = csv::Writer::from_writer(CountedOutput {
        written: 0,
        limit: max_csv_bytes,
    });
    writer.write_record(&headers)?;
    let mut rows = Vec::with_capacity(row_count);
    let mut wire_types = Vec::with_capacity(row_count);
    for (index, line) in content.lines().enumerate() {
        json_allocation_preflight(line, budget.remaining())
            .map_err(FocusJsonLinesError::ResourceLimit)?;
        let record = parse_record_with_budget(line, index + 1, Some(budget.remaining()))?;
        let mut row = Vec::with_capacity(headers.len());
        let mut types = Vec::with_capacity(headers.len());
        for column in &headers {
            let value = record.0.get(column).unwrap_or(&Value::Null);
            row.push(match value {
                Value::Null => String::new(),
                Value::String(text) => budget
                    .text(text)
                    .map_err(FocusJsonLinesError::ResourceLimit)?,
                _ => json_cell(value, &mut budget)?,
            });
            types.push(wire_type(value));
        }
        writer.write_record(&row)?;
        rows.push(row);
        wire_types.push(types);
    }
    writer.flush()?;
    Ok(DatasetTable {
        headers,
        rows,
        wire_types: Some(wire_types),
    })
}

fn json_cell(
    value: &Value,
    budget: &mut TableAllocationBudget,
) -> Result<String, FocusJsonLinesError> {
    let mut count = CountedOutput {
        written: 0,
        limit: budget.remaining(),
    };
    serde_json::to_writer(&mut count, value)
        .map_err(|error| FocusJsonLinesError::ResourceLimit(io::Error::other(error)))?;
    budget
        .charge(count.written)
        .map_err(FocusJsonLinesError::ResourceLimit)?;
    let mut bytes = Vec::with_capacity(count.written);
    serde_json::to_writer(&mut bytes, value).map_err(io::Error::other)?;
    Ok(String::from_utf8(bytes)?)
}

fn collect_headers(
    content: &str,
    allocation: Option<usize>,
) -> Result<BTreeSet<String>, FocusJsonLinesError> {
    let mut headers = BTreeSet::new();
    let mut budget = allocation.map(TableAllocationBudget::new);
    for (index, line) in content.lines().enumerate() {
        let remaining = budget.as_ref().map(TableAllocationBudget::remaining);
        if let Some(limit) = remaining {
            json_allocation_preflight(line, limit).map_err(FocusJsonLinesError::ResourceLimit)?;
        }
        let record = parse_record_with_budget(line, index + 1, remaining)?;
        for header in record.0.into_keys() {
            if headers.contains(&header) {
                continue;
            }
            if headers.len() == 512 {
                return Err(FocusJsonLinesError::Shape {
                    line: index + 1,
                    reason: "header union exceeds the 512-column limit".to_string(),
                });
            }
            if let Some(budget) = &mut budget {
                // Header strings coexist with each next parsed record. Include
                // conservative B-tree entry overhead before retaining a new key.
                budget
                    .charge(header.capacity())
                    .and_then(|()| budget.charge(128))
                    .map_err(FocusJsonLinesError::ResourceLimit)?;
            }
            let _ = headers.insert(header);
        }
    }
    if headers.is_empty() {
        return Err(FocusJsonLinesError::Shape {
            line: 1,
            reason: "no FOCUS record columns were found".to_string(),
        });
    }
    Ok(headers)
}

const fn wire_type(value: &Value) -> WireType {
    match value {
        Value::Null => WireType::Null,
        Value::String(_) => WireType::String,
        Value::Number(_) => WireType::Number,
        Value::Bool(_) => WireType::Boolean,
        Value::Object(_) => WireType::Object,
        Value::Array(_) => WireType::Array,
    }
}

// Keep previously shipped canonical CSV bytes for ingestion replay identity.
// Only the strict table above exposes the original scientific notation.
fn canonical_numbers(value: &Value) -> Value {
    match value {
        Value::Number(number) => Value::Number(
            number
                .as_str()
                .parse()
                .expect("validated JSON number is parseable"),
        ),
        Value::Object(object) => Value::Object(
            object
                .iter()
                .map(|(key, value)| (key.clone(), canonical_numbers(value)))
                .collect(),
        ),
        Value::Array(array) => Value::Array(array.iter().map(canonical_numbers).collect()),
        _ => value.clone(),
    }
}

fn parse_record(line: &str, line_number: usize) -> Result<JsonRecord, FocusJsonLinesError> {
    parse_record_with_budget(line, line_number, None)
}

fn parse_record_with_budget(
    line: &str,
    line_number: usize,
    allocation: Option<usize>,
) -> Result<JsonRecord, FocusJsonLinesError> {
    let mut decoder = serde_json::Deserializer::from_str(line);
    let record = deserialize_record(&mut decoder, allocation)
        .and_then(|record| {
            decoder.end()?;
            Ok(record)
        })
        .map_err(|source| FocusJsonLinesError::Json {
            line: line_number,
            source,
        })?;
    for (column, value) in &record.0 {
        let is_json_column = crate::columns::JSON_COLUMNS.contains(&column.as_str());
        let is_extension = column.starts_with("x_");
        if (value.is_array() || value.is_object()) && !is_json_column && !is_extension {
            return Err(FocusJsonLinesError::Shape {
                line: line_number,
                reason: format!("column {column} has an unsupported nested value"),
            });
        }
        if is_json_column
            && !value.is_null()
            && !value.is_string()
            && !crate::columns::matches_json_shape(column, value)
        {
            return Err(FocusJsonLinesError::Shape {
                line: line_number,
                reason: format!("column {column} has the wrong JSON shape"),
            });
        }
    }
    Ok(record)
}

#[cfg(test)]
mod tests {
    use super::{focus_json_lines_to_csv, focus_json_lines_to_table};
    use crate::focus13::WireType;

    #[test]
    fn preserves_exact_decimals_objects_and_union_headers() {
        let jsonl = concat!(
            "{\"ServiceProviderName\":\"Vercel\",\"BilledCost\":9007199254740993.1234567890123456789,\"Tags\":{\"team\":\"a,b\"},\"ContractApplied\":null}\n",
            "{\"ServiceProviderName\":\"Vercel\",\"x_new\":\"later\\nvalue\",\"BilledCost\":0}\n"
        );
        let output = focus_json_lines_to_csv(jsonl, 4096).unwrap();
        let mut reader = csv::Reader::from_reader(output.as_bytes());
        assert_eq!(
            reader.headers().unwrap(),
            &csv::StringRecord::from(vec![
                "BilledCost",
                "ContractApplied",
                "ServiceProviderName",
                "Tags",
                "x_new"
            ])
        );
        let rows: Vec<_> = reader.records().map(Result::unwrap).collect();
        assert_eq!(&rows[0][0], "9007199254740993.1234567890123456789");
        assert_eq!(&rows[0][1], "");
        assert_eq!(&rows[0][3], "{\"team\":\"a,b\"}");
        assert_eq!(&rows[1][3], "");
        assert_eq!(&rows[1][4], "later\nvalue");
    }

    #[test]
    fn rejects_malformed_nonobjects_and_nested_scalar_values() {
        for content in [
            "{",
            "[]",
            "null",
            "{\"BilledCost\":{\"amount\":1}}",
            "{\"Tags\":[]}",
            r#"{"RequesterDetails":{}}"#,
            r#"{"RequesterDetails":42}"#,
            r#"{"SkuPriceEligibility":[]}"#,
        ] {
            assert!(focus_json_lines_to_csv(content, 4096).is_err(), "{content}");
        }
    }

    #[test]
    fn rejects_duplicate_columns_instead_of_silently_overwriting_cost() {
        assert!(focus_json_lines_to_csv("{\"BilledCost\":1,\"BilledCost\":2}", 4096).is_err());
    }

    #[test]
    fn rejects_duplicate_nested_keys_before_normalization_erases_them() {
        for content in [
            r#"{"Tags":{"team":"a","team":"b"}}"#,
            r#"{"ContractApplied":{"Elements":[{"ContractId":"a","ContractId":"b"}]}}"#,
            r#"{"x_context":{"a":1,"a":2}}"#,
            r#"{"Tags":"{\"team\":\"a\",\"team\":\"b\"}"}"#,
        ] {
            let error = focus_json_lines_to_csv(content, 4096).expect_err(content);
            assert!(
                matches!(error, super::FocusJsonLinesError::Json { line: 1, .. }),
                "{error}"
            );
        }
    }

    #[test]
    fn nested_object_keys_preserve_order_and_reserved_looking_names() {
        let input = r#"{"Tags":{"z":1,"$serde_json::private::Number":"12","a":2}}"#;
        let output = focus_json_lines_to_csv(input, 4096).unwrap();
        let mut reader = csv::Reader::from_reader(output.as_bytes());
        let row = reader.records().next().unwrap().unwrap();
        assert_eq!(
            &row[0],
            r#"{"z":1,"$serde_json::private::Number":"12","a":2}"#
        );
    }

    #[test]
    fn strict_table_retains_numeric_notation_and_json_wire_types() {
        let input = concat!(
            "{\"BilledCost\":1E2,\"BillingAccountName\":\"\",\"BillingAccountId\":true,\"Tags\":{\"z\":1E2},\"ResourceId\":null}\n",
            "{\"BilledCost\":1e+2,\"BillingAccountName\":null,\"BillingAccountId\":\"true\"}\n"
        );
        let table = focus_json_lines_to_table(input, 4096).unwrap();
        assert_eq!(table.value(0, "BilledCost"), Some("1E2"));
        assert_eq!(table.value(1, "BilledCost"), Some("1e+2"));
        assert_eq!(table.value(0, "Tags"), Some(r#"{"z":1E2}"#));
        assert_eq!(table.wire_type(0, "BilledCost"), Some(WireType::Number));
        assert_eq!(
            table.wire_type(0, "BillingAccountId"),
            Some(WireType::Boolean)
        );
        assert_eq!(
            table.wire_type(1, "BillingAccountId"),
            Some(WireType::String)
        );
        assert!(!table.is_null(0, "BillingAccountName"));
        assert!(table.is_null(1, "BillingAccountName"));
        assert!(table.is_null(1, "Tags"));
    }

    #[test]
    fn compatibility_csv_keeps_previous_numeric_canonicalization() {
        let output =
            focus_json_lines_to_csv(r#"{"BilledCost":1E2,"Tags":{"a":1E2}}"#, 4096).unwrap();
        let mut reader = csv::Reader::from_reader(output.as_bytes());
        let row = reader.records().next().unwrap().unwrap();
        assert_eq!(&row[0], "1e+2");
        assert_eq!(&row[1], r#"{"a":1e+2}"#);
    }

    #[test]
    fn strict_table_obeys_same_shape_and_resource_boundaries() {
        for input in ["", "[]", "null", "\n{}", r#"{"Tags":{"a":1,"a":2}}"#] {
            assert!(focus_json_lines_to_table(input, 4096).is_err(), "{input}");
        }
        assert!(focus_json_lines_to_table(r#"{"BilledCost":123456}"#, 5).is_err());
    }

    #[test]
    fn limits_expanded_csv_and_preserves_blank_line_ordinals() {
        assert!(focus_json_lines_to_csv("{\"BilledCost\":123}", 5).is_err());
        assert!(focus_json_lines_to_csv("\n{\"BilledCost\":1}\n", 4096).is_err());
        assert!(focus_json_lines_to_csv("", 4096).is_err());
    }

    #[test]
    fn output_is_independent_of_json_property_order() {
        assert_eq!(
            focus_json_lines_to_csv("{\"BilledCost\":1,\"ServiceProviderName\":\"AWS\"}", 4096)
                .unwrap(),
            focus_json_lines_to_csv("{\"ServiceProviderName\":\"AWS\",\"BilledCost\":1}", 4096)
                .unwrap()
        );
    }

    #[test]
    fn preserves_nested_provider_extensions_as_json_text() {
        let output = focus_json_lines_to_csv(
            "{\"BilledCost\":1,\"x_details\":{\"quantity\":9007199254740993},\"x_labels\":[\"a\",\"b\"]}",
            4096,
        )
        .unwrap();
        let mut reader = csv::Reader::from_reader(output.as_bytes());
        let record = reader.records().next().unwrap().unwrap();
        assert_eq!(&record[1], "{\"quantity\":9007199254740993}");
        assert_eq!(&record[2], "[\"a\",\"b\"]");
    }

    #[test]
    fn rejects_header_unions_larger_than_512_columns() {
        let lines: Vec<String> = (0..513)
            .map(|index| format!("{{\"x_{index}\":1}}"))
            .collect();
        let error = focus_json_lines_to_csv(&lines.join("\n"), 1_000_000)
            .expect_err("wide header union should be rejected");
        assert!(error.to_string().contains("512"));
    }
}
