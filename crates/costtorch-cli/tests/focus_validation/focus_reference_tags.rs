//! Reference tag source facts detect output mutations independently of artifact hashes.

use super::reference::{alter_export, run, status};
use serde_json::{Value, json};

fn alter_tag(path: &std::path::Path, mode: usize) {
    alter_export(path, "Tags", |value| {
        let mut tags: Value = serde_json::from_str(value).unwrap();
        match mode {
            0 => {
                let _ = tags.as_object_mut().unwrap().remove("Environment");
            }
            1 => tags["Owner"] = json!("REFERENCE TEAM"),
            2 => tags["Environment"] = json!("Sandbox"),
            _ => tags["costtorch:Managed"] = json!("true"),
        }
        *value = tags.to_string();
    });
}

#[test]
fn generated_tag_sidecar_resolves_only_its_closed_semantics_and_retains_unknowns() {
    let dir = tempfile::tempdir().unwrap();
    costtorch_generate::reference13::generate(dir.path()).unwrap();
    let report = run(dir.path());
    assert_eq!(report["status"], "incomplete");
    for id in [
        "CAU-Tags-C-004-M",
        "CAU-Tags-C-005-M",
        "CAU-Tags-C-008-M",
        "CAU-Tags-C-010-C",
        "CAU-Tags-C-012-M",
        "CAU-Tags-C-016-C",
        "CAU-Tags-C-017-M",
    ] {
        assert_eq!(status(&report, "CostAndUsage", id), "passed", "{id}");
    }
    assert_eq!(
        status(&report, "CostAndUsage", "CAU-Tags-C-015-C"),
        "not_applicable"
    );
    assert_eq!(
        status(&report, "CostAndUsage", "CAU-Tags-C-009-O"),
        "unknown"
    );
    let path = dir.path().join("collection.json");
    let mut collection: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let _ = collection.as_object_mut().unwrap().remove("tag_evidence");
    std::fs::write(path, serde_json::to_vec(&collection).unwrap()).unwrap();
    assert_eq!(
        status(&run(dir.path()), "CostAndUsage", "CAU-Tags-C-005-M"),
        "unknown"
    );
}

#[test]
fn original_tag_histories_reject_dropped_altered_unfinalized_and_false_valueless_output() {
    for (mode, id) in [
        (0, "CAU-Tags-C-004-M"),
        (1, "CAU-Tags-C-010-C"),
        (2, "CAU-Tags-C-005-M"),
        (3, "CAU-Tags-C-008-M"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        costtorch_generate::reference13::generate(dir.path()).unwrap();
        alter_tag(dir.path(), mode);
        let report = run(dir.path());
        assert_eq!(report["status"], "non_conformant", "mode {mode}");
        assert_eq!(status(&report, "CostAndUsage", id), "failed", "mode {mode}");
        if mode == 0 {
            assert_eq!(
                status(&report, "CostAndUsage", "CAU-Tags-C-005-M"),
                "passed"
            );
        }
        if mode == 2 {
            assert_eq!(
                status(&report, "CostAndUsage", "CAU-Tags-C-010-C"),
                "passed"
            );
        }
    }
}
