//! Invoice evidence for the complete authored reference world.

use serde_json::{Value, json};

use super::SourceWorld;

/// Bind original export rows to the world's independently authored invoice lines.
pub(super) fn evidence(
    world: &SourceWorld,
    instance_id: &str,
    artifact_sha256: &str,
    source_sha256: &str,
    scope: &Value,
) -> Value {
    let artifact = json!({"reference":"cost_and_usage.csv","sha256":artifact_sha256});
    let document = json!({"reference":"source-world.json","sha256":source_sha256});
    let complete = json!({"coverage":"complete","basis":document});
    let invoice_key = json!({
        "issuer":world.invoice.issuer,
        "billing_account_id":world.invoice.account_id,
        "invoice_id":world.invoice.id,
        "billing_currency":world.invoice.currency,
    });
    let lines: Vec<_> = world
        .charges
        .iter()
        .map(|charge| json!({"id":charge.id,"amount":charge.billed_amount}))
        .collect();
    let charges: Vec<_> = world
        .charges
        .iter()
        .enumerate()
        .map(|(index, charge)| {
            json!({
                "artifact":artifact,
                "row":index + 1,
                "invoice":{
                    "association":"invoice",
                    "key":invoice_key,
                    "line_allocations":[{"line_id":charge.id,"amount":charge.billed_amount}],
                    "line_allocation_completeness":complete,
                },
                "payment_recipient":"invoice_issuer",
            })
        })
        .collect();
    json!({
        "focus_version":"1.3",
        "collection_scope":scope,
        "instances":[{"dataset_instance_id":instance_id,"artifact":artifact}],
        "invoices":[{
            "key":invoice_key,
            "state":"issued",
            "payable_amount":world.invoice.amount,
            "document":document,
            "monetary_lines":lines,
        }],
        "coverage":[{"invoice_key":invoice_key,"artifacts":[artifact],"completeness":complete}],
        "charges":charges,
        "inventory":{
            "scope_reference":"entire-fictional-reference-profile",
            "accounts":[{"issuer":world.invoice.issuer,"billing_account_id":world.invoice.account_id}],
            "invoice_keys":[invoice_key],
            "completeness":complete,
        },
    })
}
