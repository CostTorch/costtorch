//! Catalog evidence authored from source facts, independently of CSV cells.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::{SourceUnit, SourceWorld};

pub(super) fn evidence(
    world: &SourceWorld,
    instance: &str,
    artifact_hash: &str,
    source_hash: &str,
    scope: &Value,
) -> Value {
    let artifact = json!({"reference":"cost_and_usage.csv","sha256":artifact_hash});
    let source = json!({"reference":"source-world.json","sha256":source_hash});
    let key = json!({"provider":world.provider.name,"sku_price_id":world.catalog.price_id});
    let mut units = BTreeMap::new();
    let _ = units.insert(
        world.catalog.pricing_unit_definition.label.clone(),
        unit(
            &world.provider.name,
            &world.catalog.pricing_unit_definition,
            &source,
        ),
    );
    let mut properties = BTreeMap::new();
    for (name, property) in &world.catalog.numeric_properties {
        let _ = units.insert(
            property.unit.label.clone(),
            unit(&world.provider.name, &property.unit, &source),
        );
        let _=properties.insert(name.clone(),json!({"type":"numeric","value":property.value,"source_unit":property.unit.label,"per_pricing_quantity":property.per_pricing_quantity,"custom_output_unit":null}));
    }
    for (name, value) in [
        ("InstanceType", &world.catalog.instance_type),
        ("OperatingSystem", &world.catalog.operating_system),
    ] {
        let _ = properties.insert(name.to_owned(), json!({"type":"text","value":value}));
    }
    let rates:Vec<_>=world.catalog.rate_revisions.iter().map(|rate| {
        json!({"price":key,"revision_id":rate.revision_id,"validity":{"start":rate.start,"end":rate.end},"applicability":rate.applicability,"quotes":[{"amount":rate.amount,"currency":rate.currency,"unit":rate.pricing_unit}],"document":source})
    }).collect();
    let charges:Vec<_>=world.charges.iter().enumerate().map(|(index,charge)| {
        json!({"artifact":artifact,"row":index+1,"price":key,"billing_account_id":charge.account_id,"contract_id":null,"resource_id":charge.resource_id,"service_name":world.catalog.service_name,"period":{"start":charge.start,"end":charge.end},"billing_currency":world.invoice.currency,"pricing_currency":world.catalog.currency,"list_rate_revision":charge.list_rate_revision,"contracted_rate":charge.contracted_rate})
    }).collect();
    json!({
        "focus_version":"1.3","collection_scope":scope,
        "instances":[{"dataset_instance_id":instance,"artifact":artifact}],
        "prices":[{"key":key,"sku_id":world.catalog.sku_id,"service_name":world.catalog.service_name,"pricing_unit":world.catalog.pricing_unit,"properties":properties,"property_coverage":{"coverage":"complete","basis":source},"document":source}],
        "rates":rates,"units":units.into_values().collect::<Vec<_>>(),
        "policies":[{"provider":world.provider.name,"publishes_discount_exclusive_unit_prices":world.capabilities.get("PUBLIC_PRICE_LIST_SUPPORTED"),"negotiated_pricing":world.capabilities.get("NEGOTIATED_PRICING_SUPPORTED"),"document":source}],
        "charges":charges,
    })
}

fn unit(provider: &str, definition: &SourceUnit, source: &Value) -> Value {
    json!({"provider":provider,"label":definition.label,"dimension":definition.dimension,"scale_to_base":definition.scale_to_base,"document":source})
}
