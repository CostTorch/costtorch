//! Input allocation limits apply before dense records are retained.

use std::fmt::Write;

use costtorch_ingest::focus_jsonl::focus_json_lines_to_table_with_budget;
use costtorch_ingest::focus13::{DatasetTable, WireType};

#[test]
fn csv_allocation_preflight_rejects_delimiter_expansion_before_record_parsing() {
    let content = format!("{}\n", ",".repeat(4096));
    let error = DatasetTable::from_csv_with_budget(&content, 1024)
        .map(|_| ())
        .expect_err("must enforce CSV preflight budget");
    assert!(error.to_string().contains("allocation"));
    assert!(error.to_string().contains("preflight"));
}

#[test]
fn csv_raw_byte_size_does_not_bound_empty_field_table_allocation() {
    let content = format!("A,B,C,D\n{}", ",,,\n".repeat(128));
    assert!(content.len() < 1024);
    assert!(DatasetTable::from_csv_with_budget(&content, 4096).is_err());
    let table = DatasetTable::from_csv_with_budget(&content, 64 * 1024).unwrap();
    assert_eq!(table.rows.len(), 128);
    assert_eq!(table.rows[127].len(), 4);
}

#[test]
fn sparse_jsonl_union_is_charged_before_dense_cells_are_allocated() {
    let first: serde_json::Map<_, _> = (0..512)
        .map(|index| (format!("x_{index}"), serde_json::Value::Null))
        .collect();
    let content = format!(
        "{}\n{}",
        serde_json::Value::Object(first),
        "{\"x_0\":null}\n".repeat(128)
    );
    assert!(content.len() < 16 * 1024);
    let error = focus_json_lines_to_table_with_budget(&content, 1024 * 1024, 256 * 1024)
        .map(|_| ())
        .expect_err("must enforce dense table budget");
    assert!(error.to_string().contains("allocation"));
    assert!(!error.to_string().contains("preflight"));
}

#[test]
fn bounded_decoders_preserve_original_fields_and_exact_wire_values() {
    let csv = "Id,Amount,Note\nNULL,9007199254740993.000000001,\"a,b\n雪\"\n";
    let table = DatasetTable::from_csv_with_budget(csv, 4096).unwrap();
    assert_eq!(
        table.rows[0],
        ["NULL", "9007199254740993.000000001", "a,b\n雪"]
    );
    let jsonl = "{\"Amount\":9007199254740993.000000001,\"Id\":\"\",\"Note\":null}\n{\"Amount\":1E2,\"Id\":null}\n";
    let table = focus_json_lines_to_table_with_budget(jsonl, 4096, 4096).unwrap();
    assert_eq!(table.value(0, "Amount"), Some("9007199254740993.000000001"));
    assert_eq!(table.value(1, "Amount"), Some("1E2"));
    assert_eq!(table.wire_type(0, "Id"), Some(WireType::String));
    assert_eq!(table.wire_type(1, "Id"), Some(WireType::Null));
    assert!(DatasetTable::from_csv_with_budget(csv, 0).is_err());
    assert!(focus_json_lines_to_table_with_budget(jsonl, 4096, 0).is_err());
}

#[test]
fn large_json_records_are_preflighted_before_value_arrays_are_parsed() {
    let content = format!("{{\"x_values\":[{}]}}", "null,".repeat(4096) + "null");
    let error = focus_json_lines_to_table_with_budget(&content, 1024 * 1024, 32 * 1024)
        .map(|_| ())
        .expect_err("must enforce JSON record preflight");
    assert!(error.to_string().contains("preflight"));
}

#[test]
fn serialized_json_object_strings_cannot_bypass_nested_parser_preflight() {
    let object = format!("{{\"values\":[{}]}}", "null,".repeat(4096) + "null");
    let content = serde_json::json!({"Tags":object}).to_string();
    let error = focus_json_lines_to_table_with_budget(&content, 1024 * 1024, 256 * 1024)
        .map(|_| ())
        .expect_err("must preflight serialized JSON too");
    assert!(format!("{error:?}").contains("allocation preflight"));
}

#[test]
fn json_header_union_reserves_parser_room_as_names_accumulate() {
    let mut content = String::new();
    for index in 0..32 {
        writeln!(content, "{{\"x_{}_{index}\":null}}", "a".repeat(512)).unwrap();
    }
    let error = focus_json_lines_to_table_with_budget(&content, 64 * 1024, 4096)
        .map(|_| ())
        .expect_err("header collection must share the parser allocation budget");
    assert!(format!("{error:?}").contains("allocation preflight"));
}
