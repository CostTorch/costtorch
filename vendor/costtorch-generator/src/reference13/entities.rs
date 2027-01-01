//! Original identity issuance and charge relationships in the bounded fictional world.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{ReferenceError, SourceWorld};

/// Original namespaces, identity assignments and relationships of the authored world.
///
/// This inventory describes its entire fictional issuance history. It does not
/// establish real-provider completeness or immutable names across arbitrary time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceIdentities {
    pub namespaces: Vec<SourceIdentityNamespace>,
    pub entities: Vec<SourceIdentity>,
    pub inventories: Vec<SourceIdentityInventory>,
    pub charge_relations: Vec<SourceChargeRelations>,
}

/// Original authority role, separate even when displayed names are identical.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceAuthorityRole {
    InvoiceIssuer,
    ServiceProvider,
}

/// Original issuing authority and its authored display name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceIdentityNamespace {
    pub source_id: String,
    pub role: SourceAuthorityRole,
    pub display_name: String,
}

/// The entity kinds authored by this reference profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceIdentityKind {
    BillingAccount,
    Resource,
    SubAccount,
    Region,
}

/// True original identity and all of its assigned identifiers in this world.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceIdentity {
    pub source_id: String,
    pub namespace_id: String,
    pub kind: SourceIdentityKind,
    pub assigned_ids: Vec<String>,
    pub original_name: String,
}

/// Explicit completeness boundary; no current-snapshot-to-history inference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceIdentityCoverage {
    CompleteNamespaceHistory,
}

/// Every identity and past identifier assignment for an exact namespace and kind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceIdentityInventory {
    pub namespace_id: String,
    pub kind: SourceIdentityKind,
    pub coverage: SourceIdentityCoverage,
}

/// Original links and provisioning facts for one charge, before FOCUS serialization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceChargeRelations {
    pub charge_id: String,
    pub invoice_issuer_namespace: String,
    pub service_provider_namespace: String,
    pub service_name: String,
    pub billing_account_identity: String,
    pub resource_identity: String,
    pub subaccount_identity: String,
    pub region_identity: String,
    pub host_namespace: String,
    pub resource_provisioning: SourceResourceProvisioning,
    pub resource_identifier_origin: SourceIdentifierOrigin,
    pub customer_selected_host: bool,
    pub host_exposed_by_provider: bool,
}

/// Original method used to provision the fictional resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceResourceProvisioning {
    Interactive,
    Automatic,
}

/// Whether the source resource has only its system-generated identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceIdentifierOrigin {
    SystemGeneratedOnly,
    CustomerAssigned,
}

const ISSUER: &str = "original-reference-issuer";
const PROVIDER: &str = "original-reference-provider";
const ACCOUNT: &str = "original-account-identity";
const RESOURCE: &str = "original-resource-identity";
const SUBACCOUNT: &str = "original-project-identity";
const REGION: &str = "original-region-identity";

pub(super) fn profile(provider: &str, account: &str, resource: &str) -> SourceIdentities {
    let entities = [
        (
            ACCOUNT,
            ISSUER,
            SourceIdentityKind::BillingAccount,
            account,
            "Reference Customer",
        ),
        (
            RESOURCE,
            PROVIDER,
            SourceIdentityKind::Resource,
            resource,
            "Reference VM",
        ),
        (
            SUBACCOUNT,
            PROVIDER,
            SourceIdentityKind::SubAccount,
            "reference-project-001",
            "Reference Project",
        ),
        (
            REGION,
            PROVIDER,
            SourceIdentityKind::Region,
            "reference-region-1",
            "Reference Region One",
        ),
    ]
    .into_iter()
    .map(|(id, namespace, kind, assigned, name)| SourceIdentity {
        source_id: id.to_owned(),
        namespace_id: namespace.to_owned(),
        kind,
        assigned_ids: vec![assigned.to_owned()],
        original_name: name.to_owned(),
    })
    .collect::<Vec<_>>();
    let inventories = entities
        .iter()
        .map(|entity| SourceIdentityInventory {
            namespace_id: entity.namespace_id.clone(),
            kind: entity.kind,
            coverage: SourceIdentityCoverage::CompleteNamespaceHistory,
        })
        .collect();
    SourceIdentities {
        namespaces: vec![
            SourceIdentityNamespace {
                source_id: ISSUER.to_owned(),
                role: SourceAuthorityRole::InvoiceIssuer,
                display_name: provider.to_owned(),
            },
            SourceIdentityNamespace {
                source_id: PROVIDER.to_owned(),
                role: SourceAuthorityRole::ServiceProvider,
                display_name: provider.to_owned(),
            },
        ],
        entities,
        inventories,
        charge_relations: ["reference-charge-001", "reference-charge-002"]
            .into_iter()
            .map(|charge| SourceChargeRelations {
                charge_id: charge.to_owned(),
                invoice_issuer_namespace: ISSUER.to_owned(),
                service_provider_namespace: PROVIDER.to_owned(),
                service_name: "Reference Compute".to_owned(),
                billing_account_identity: ACCOUNT.to_owned(),
                resource_identity: RESOURCE.to_owned(),
                subaccount_identity: SUBACCOUNT.to_owned(),
                region_identity: REGION.to_owned(),
                host_namespace: PROVIDER.to_owned(),
                resource_provisioning: SourceResourceProvisioning::Automatic,
                resource_identifier_origin: SourceIdentifierOrigin::SystemGeneratedOnly,
                customer_selected_host: true,
                host_exposed_by_provider: true,
            })
            .collect(),
    }
}

fn namespace(
    registry: &SourceIdentities,
    id: &str,
    role: SourceAuthorityRole,
) -> Result<Value, ReferenceError> {
    let count = registry
        .namespaces
        .iter()
        .filter(|namespace| namespace.source_id == id && namespace.role == role)
        .count();
    if count != 1 {
        return Err(ReferenceError::EntitySource(format!(
            "unknown or ambiguous issuing namespace {id}"
        )));
    }
    Ok(json!({"kind":role,"source_id":id}))
}
const fn role(kind: SourceIdentityKind) -> SourceAuthorityRole {
    match kind {
        SourceIdentityKind::BillingAccount => SourceAuthorityRole::InvoiceIssuer,
        SourceIdentityKind::Resource
        | SourceIdentityKind::SubAccount
        | SourceIdentityKind::Region => SourceAuthorityRole::ServiceProvider,
    }
}
fn entity_key(
    registry: &SourceIdentities,
    entity: &SourceIdentity,
) -> Result<Value, ReferenceError> {
    Ok(
        json!({"kind":entity.kind,"namespace":namespace(registry,&entity.namespace_id,role(entity.kind))?,"source_id":entity.source_id}),
    )
}
fn related(
    registry: &SourceIdentities,
    id: &str,
    kind: SourceIdentityKind,
) -> Result<(Value, Value), ReferenceError> {
    let matches: Vec<_> = registry
        .entities
        .iter()
        .filter(|entity| entity.source_id == id && entity.kind == kind)
        .collect();
    if matches.len() != 1 {
        return Err(ReferenceError::EntitySource(format!(
            "unknown or ambiguous original entity {id}"
        )));
    }
    let entity = matches[0];
    Ok((
        entity_key(registry, entity)?,
        json!({"assignment":"assigned","value":entity.original_name}),
    ))
}

pub(super) fn evidence(
    world: &SourceWorld,
    instance: &str,
    artifact_hash: &str,
    source_hash: &str,
    scope: &Value,
) -> Result<Value, ReferenceError> {
    let registry = &world.entity_identities;
    let artifact = json!({"reference":"cost_and_usage.csv","sha256":artifact_hash});
    let source = json!({"reference":"source-world.json","sha256":source_hash});
    let namespaces:Vec<_> = registry.namespaces.iter().map(|authority| {
        let supported = |capability:&str| world.capabilities.get(capability).copied();
        json!({"key":{"kind":authority.role,"source_id":authority.source_id},"exported_name":authority.display_name,
            "billing_account_display_names":supported("ACCOUNT_NAMING_SUPPORTED"),"provisioned_resources":supported("BILLING_BASED_ON_PROVISIONED_RESOURCES_SUPPORTED"),
            "subaccounts":supported("SUB_ACCOUNT_SUPPORTED"),"regions":supported("REGION_SUPPORTED"),"document":source})
    }).collect();
    let entities = registry.entities.iter().map(|entity| Ok(json!({"key":entity_key(registry,entity)?,"exported_ids":entity.assigned_ids,"document":source}))).collect::<Result<Vec<_>,ReferenceError>>()?;
    let inventories = registry.inventories.iter().map(|inventory| Ok(json!({"namespace":namespace(registry,&inventory.namespace_id,role(inventory.kind))?,"kind":inventory.kind,"coverage":{"coverage":inventory.coverage,"basis":source}}))).collect::<Result<Vec<_>,ReferenceError>>()?;
    let charges = world.charges.iter().enumerate().map(|(row,charge)| {
        let matches:Vec<_> = registry.charge_relations.iter().filter(|relation| relation.charge_id == charge.id).collect();
        if matches.len() != 1 { return Err(ReferenceError::EntitySource(format!("unknown or ambiguous relationships for original charge {}",charge.id))); }
        let relation = matches[0];
        let (account,account_name) = related(registry,&relation.billing_account_identity,SourceIdentityKind::BillingAccount)?;
        let (resource,resource_name) = related(registry,&relation.resource_identity,SourceIdentityKind::Resource)?;
        let (subaccount,subaccount_name) = related(registry,&relation.subaccount_identity,SourceIdentityKind::SubAccount)?;
        let (region,region_name) = related(registry,&relation.region_identity,SourceIdentityKind::Region)?;
        Ok(json!({"location":{"artifact":artifact,"row":row+1},
            "invoice_issuer":namespace(registry,&relation.invoice_issuer_namespace,SourceAuthorityRole::InvoiceIssuer)?,
            "service_provider":namespace(registry,&relation.service_provider_namespace,SourceAuthorityRole::ServiceProvider)?,"service_name":relation.service_name,
            "billing_account":account,"billing_account_name":account_name,"resource":{"relationship":"related","entity":resource},
            "resource_properties":{"name":resource_name,"provisioned_interactively":matches!(relation.resource_provisioning, SourceResourceProvisioning::Interactive),"only_system_generated_id":matches!(relation.resource_identifier_origin, SourceIdentifierOrigin::SystemGeneratedOnly)},
            "subaccount":{"relationship":"related","entity":subaccount},"subaccount_name":subaccount_name,
            "region":{"relationship":"distinct","entity":region,"name":region_name},
            "hosting":{"infrastructure":{"infrastructure":"identified","provider":namespace(registry,&relation.host_namespace,SourceAuthorityRole::ServiceProvider)?},"customer_selected":relation.customer_selected_host,"provider_exposed":relation.host_exposed_by_provider},"document":source}))
    }).collect::<Result<Vec<_>,ReferenceError>>()?;
    Ok(
        json!({"focus_version":"1.3","collection_scope":scope,"instances":[{"dataset_instance_id":instance,"artifact":artifact}],"namespaces":namespaces,"entities":entities,"inventories":inventories,"charges":charges}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn absent_original_relationships_are_not_fabricated_from_csv_identifiers() {
        let mut world = super::super::source_world();
        world.entity_identities.charge_relations.clear();
        assert!(evidence(&world, "instance", "hash", "source", &json!({})).is_err());
        let mut world = super::super::source_world();
        world.entity_identities.entities[0].source_id = "another identity".to_owned();
        assert!(evidence(&world, "instance", "hash", "source", &json!({})).is_err());
    }
}
