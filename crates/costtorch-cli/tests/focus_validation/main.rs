//! Database-free FOCUS CLI validation and reference cases.

use serde_json::Value;
use std::path::Path;
use std::process::Output;

mod focus_catalog_validation;
mod focus_charge_validation;
mod focus_collection_validation;
mod focus_contract_validation;
mod focus_entity_validation;
mod focus_invoice_validation;
mod focus_period_validation;
mod focus_reference_charges;
mod focus_reference_contracts;
mod focus_reference_invoice;
mod focus_reference_tags;
mod focus_tag_validation;
mod focus_validation;
mod reference;

fn costtorch() -> std::process::Command {
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_costtorch"));
    // Libtest already runs these CPU-bound validation subprocesses in parallel.
    let _ = command
        .env("TOKIO_WORKER_THREADS", "1")
        .env_remove("OTEL_EXPORTER_OTLP_ENDPOINT");
    command
}

fn run_collection(path: &Path) -> Output {
    costtorch()
        .args(["--config", "/no/costtorch/config", "validate-collection"])
        .arg(path.join("collection.json"))
        .env("DATABASE_URL", "invalid, must not be used")
        .output()
        .unwrap()
}

fn report(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|e| {
        panic!(
            "missing report: {e}: {}",
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

fn status<'a>(report: &'a Value, artifact: usize, id: &str) -> &'a str {
    report["artifacts"][artifact]["report"]["results"]
        .as_array()
        .unwrap()
        .iter()
        .find(|rule| rule["rule_id"] == id)
        .unwrap_or_else(|| panic!("missing rule {id} in artifact {artifact}"))["status"]
        .as_str()
        .unwrap()
}
