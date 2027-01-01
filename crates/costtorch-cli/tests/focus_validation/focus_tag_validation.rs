//! The CLI must not use tag proofs bound to unrelated scope or original bytes.
use super::run_collection;
use serde_json::{Value, json};

fn read(path: &std::path::Path) -> Value {
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}
#[test]
fn tag_sidecar_hash_and_duplicate_keys_are_input_errors() {
    for mode in 0..2 {
        let dir = tempfile::tempdir().unwrap();
        costtorch_generate::reference13::generate(dir.path()).unwrap();
        let path = dir.path().join("tag-evidence.json");
        let mut source = read(&path);
        let raw = if mode == 0 {
            source["instances"][0]["artifact"]["sha256"] = json!("0".repeat(64));
            source.to_string()
        } else {
            source.to_string().replace(
                "\"focus_version\":\"1.3\"",
                "\"focus_version\":\"1.3\",\"focus_version\":\"1.3\"",
            )
        };
        std::fs::write(path, raw).unwrap();
        let output = run_collection(dir.path());
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(if mode == 0 {
                "artifact"
            } else {
                "duplicate"
            })
        );
    }
}
#[test]
fn tag_scope_mismatch_is_reported_without_promoting_normative_leaves() {
    let dir = tempfile::tempdir().unwrap();
    costtorch_generate::reference13::generate(dir.path()).unwrap();
    let path = dir.path().join("tag-evidence.json");
    let mut source = read(&path);
    source["collection_scope"]["scope_id"] = json!("other");
    source["registry"]["scope"]["scope_id"] = json!("other");
    std::fs::write(path, source.to_string()).unwrap();
    let output = run_collection(dir.path());
    let report: Value = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&output.stderr)));
    assert!(
        report["results"]
            .as_array()
            .unwrap()
            .iter()
            .any(|rule| rule["rule_id"] == "COSTTORCH-TagCollectionBinding"
                && rule["status"] == "failed")
    );
    let artifact = report["artifacts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|artifact| artifact["report"]["dataset"] == "CostAndUsage")
        .unwrap();
    assert!(
        artifact["report"]["results"]
            .as_array()
            .unwrap()
            .iter()
            .any(|rule| rule["rule_id"] == "CAU-Tags-C-005-M" && rule["status"] == "unknown")
    );
}
