//! Source half-open intervals for every original reference row.

use serde_json::{Value, json};

use super::SourceWorld;

pub(super) fn evidence(
    world: &SourceWorld,
    cost_instance: &str,
    contract_instance: &str,
    cost_hash: &str,
    contract_hash: &str,
    source_hash: &str,
    scope: &Value,
) -> Value {
    let cost = json!({"reference":"cost_and_usage.csv","sha256":cost_hash});
    let contract = json!({"reference":"contract_commitments.csv","sha256":contract_hash});
    let source = json!({"reference":"source-world.json","sha256":source_hash});
    let mut periods = Vec::new();
    for (index, charge) in world.charges.iter().enumerate() {
        periods.push(period(
            &cost,
            index + 1,
            "charge",
            &charge.start,
            &charge.end,
            &source,
        ));
        periods.push(period(
            &cost,
            index + 1,
            "billing",
            &world.invoice.billing_start,
            &world.invoice.billing_end,
            &source,
        ));
    }
    periods.push(period(
        &contract,
        1,
        "contract",
        &world.contract.start,
        &world.contract.end,
        &source,
    ));
    periods.push(period(
        &contract,
        1,
        "contract_commitment",
        &world.commitment.start,
        &world.commitment.end,
        &source,
    ));
    json!({"focus_version":"1.3","collection_scope":scope,"instances":[{"dataset_instance_id":cost_instance,"artifact":cost},{"dataset_instance_id":contract_instance,"artifact":contract}],"periods":periods})
}

fn period(
    artifact: &Value,
    row: usize,
    kind: &str,
    start: &str,
    end: &str,
    source: &Value,
) -> Value {
    json!({"location":{"artifact":artifact,"row":row},"kind":kind,"period":{"inclusive_start":start,"exclusive_end":end},"source":source})
}
