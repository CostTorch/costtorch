//! Generated references leave some rules unresolved even when all sidecars bind.
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::Path;

pub fn run(directory: &Path) -> Value {
    let output = super::costtorch()
        .arg("validate-collection")
        .arg(directory.join("collection.json"))
        .env_remove("DATABASE_URL")
        .output()
        .unwrap();
    assert!(
        !output.status.success(),
        "Unrelated source families remain unresolved"
    );
    super::report(&output)
}

pub fn status<'a>(report: &'a Value, dataset: &str, id: &str) -> &'a Value {
    &report["artifacts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|artifact| artifact["report"]["dataset"] == dataset)
        .unwrap_or_else(|| panic!("missing dataset {dataset}"))["report"]["results"]
        .as_array()
        .unwrap()
        .iter()
        .find(|rule| rule["rule_id"] == id)
        .unwrap_or_else(|| panic!("missing {dataset} rule {id}"))["status"]
}

fn replace_hash(value: &mut Value, prior: &str, updated: &str) {
    match value {
        Value::String(text) if text == prior => updated.clone_into(text),
        Value::Array(values) => values
            .iter_mut()
            .for_each(|item| replace_hash(item, prior, updated)),
        Value::Object(values) => values
            .values_mut()
            .for_each(|item| replace_hash(item, prior, updated)),
        _ => {}
    }
}

// Rebind only the changed export bytes. Independently authored facts stay intact.
pub fn alter_export(directory: &Path, column: &str, change: impl Fn(&mut String)) {
    let bytes = std::fs::read(directory.join("cost_and_usage.csv")).unwrap();
    let prior = hex::encode(Sha256::digest(&bytes));
    let mut reader = csv::Reader::from_reader(bytes.as_slice());
    let headers = reader.headers().unwrap().clone();
    let index = headers.iter().position(|header| header == column).unwrap();
    let mut writer = csv::Writer::from_writer(Vec::new());
    writer.write_record(&headers).unwrap();
    for record in reader.records() {
        let mut row: Vec<_> = record.unwrap().iter().map(str::to_owned).collect();
        change(&mut row[index]);
        writer.write_record(row).unwrap();
    }
    let bytes = writer.into_inner().unwrap();
    let updated = hex::encode(Sha256::digest(&bytes));
    std::fs::write(directory.join("cost_and_usage.csv"), bytes).unwrap();
    for name in [
        "collection.json",
        "invoice-evidence.json",
        "period-evidence.json",
        "catalog-evidence.json",
        "tag-evidence.json",
        "entity-evidence.json",
        "charge-evidence.json",
        "contract-evidence.json",
    ] {
        let path = directory.join(name);
        let mut value: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        replace_hash(&mut value, &prior, &updated);
        std::fs::write(path, serde_json::to_vec(&value).unwrap()).unwrap();
    }
}
