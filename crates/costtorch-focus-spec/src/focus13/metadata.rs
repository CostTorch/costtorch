//! Validate the normative FOCUS 1.3 metadata independently of the tabular model.
//!
//! The pinned inventory preserves all 146 normative statements from 33 metadata
//! sections. FOCUS does not prescribe one metadata transport; this boundary takes
//! an assembled JSON object with the standard section names. Delivery references,
//! provider capabilities, and lifecycle facts are separate validation context.

use std::collections::{BTreeMap, BTreeSet};
use std::str::FromStr;
use std::sync::OnceLock;

use bigdecimal::BigDecimal;
use costtorch_core::FocusDataset;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::collection::CompleteDatasetInstance;
use super::evidence::checked;
use super::{DatasetTable, RequirementLevel, RuleResult, RuleStatus, formats};

/// Evidence that cannot be inferred from a single metadata document or CSV.
///
/// These facts select checks; none is an instruction to mark a rule as passed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MetadataContext {
    /// Schema ID referenced by the artifact's delivery metadata or sidecar.
    pub artifact_schema_id: Option<String>,
    /// Complete inventory of datasets the generator declares it supports.
    pub supported_dataset_ids: Option<Vec<String>>,
    /// Time-series classification keyed by `DatasetInstanceId`.
    pub time_series: BTreeMap<String, bool>,
    /// Provider-declared planned removals, keyed by `SchemaId`. An absent key is unknown.
    pub planned_removals: BTreeMap<String, Vec<String>>,
    /// Known renames in a schema revision, mapping new names to previous names.
    pub renamed_columns: BTreeMap<String, BTreeMap<String, String>>,
    /// Encodings required to read columns, keyed by `SchemaId` then `ColumnName`.
    pub required_encodings: BTreeMap<String, BTreeMap<String, String>>,
    /// Whether the supplied Schema collection is the complete schema history.
    pub complete_schema_history: bool,
}

/// Outcome of binding an artifact to the schema explicitly referenced by its delivery context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SchemaResolution {
    /// The referenced schema has an unambiguous dataset and column association.
    Resolved(ResolvedSchema),
    /// Metadata or the artifact's actual schema reference was not supplied.
    Unavailable(String),
    /// Supplied metadata contradicts or cannot establish the declared association.
    Invalid(String),
    /// Validity could not be determined within the JSON decoder's resource budget.
    Limited(String),
}

/// A schema numeric bound, preserving absence, invalidity and resource limitations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SchemaBound {
    /// The column has no declared bound.
    Missing,
    /// An exact, nonnegative integer bound.
    Value(BigDecimal),
    /// The supplied bound is not a nonnegative integer JSON number.
    Invalid(String),
    /// The supplied numeric bound exceeds the arithmetic resource budget.
    Limited(String),
}

/// Immutable schema information derived only from an explicitly bound metadata document.
///
/// Structural resolution does not certify metadata lifecycle or source semantics,
/// nor does it infer that a column's declared type matches FOCUS requirements.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedSchema {
    schema_id: String,
    dataset_instance_id: String,
    columns: BTreeMap<String, ResolvedColumn>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ResolvedColumn {
    data_type: String,
    string_max_length: SchemaBound,
}

impl ResolvedSchema {
    /// Actual schema reference supplied for this artifact.
    #[must_use]
    pub fn schema_id(&self) -> &str {
        &self.schema_id
    }

    /// Dataset instance uniquely associated with the referenced schema.
    #[must_use]
    pub fn dataset_instance_id(&self) -> &str {
        &self.dataset_instance_id
    }

    /// Original declared type spelling, without normalizing aliases.
    #[must_use]
    pub fn data_type(&self, column: &str) -> Option<&str> {
        self.columns
            .get(column)
            .map(|value| value.data_type.as_str())
    }

    /// Exact length declaration for a column, retaining its evidence state.
    #[must_use]
    pub fn string_max_length(&self, column: &str) -> SchemaBound {
        self.columns
            .get(column)
            .map_or(SchemaBound::Missing, |value| {
                value.string_max_length.clone()
            })
    }
}

/// Resolve only an explicit artifact-to-schema association; header similarity is not evidence.
///
/// Metadata validation remains independent and must still be run: this operation
/// establishes structural binding, not full metadata or artifact conformance.
#[must_use]
pub fn resolve_schema(
    raw_json: Option<&str>,
    table: &DatasetTable,
    dataset: FocusDataset,
    context: &MetadataContext,
) -> SchemaResolution {
    let Some(raw) = raw_json else {
        return SchemaResolution::Unavailable("Metadata evidence was not supplied".to_owned());
    };
    let metadata = match formats::parse_json(raw) {
        Ok(value) if value.is_object() => value,
        Ok(_) => return SchemaResolution::Invalid("Metadata JSON must be an object".to_owned()),
        Err(error) if formats::is_resource_limit(&error) => {
            return SchemaResolution::Limited(error);
        }
        Err(error) => return SchemaResolution::Invalid(error),
    };
    let Some(reference) = &context.artifact_schema_id else {
        return SchemaResolution::Unavailable(
            "The artifact's actual SchemaId reference was not supplied".to_owned(),
        );
    };
    match resolve_schema_document(&metadata, table, dataset, reference) {
        Ok(schema) => SchemaResolution::Resolved(schema),
        Err(message) => SchemaResolution::Invalid(message),
    }
}

fn resolve_schema_document(
    metadata: &Value,
    table: &DatasetTable,
    dataset: FocusDataset,
    reference: &str,
) -> Result<ResolvedSchema, String> {
    if !matches!(
        dataset,
        FocusDataset::CostAndUsage | FocusDataset::ContractCommitment
    ) {
        return Err("The selected dataset is not defined by FOCUS 1.3".to_owned());
    }
    let schemas = objects(metadata, "Schema")?;
    let schema = unique_match(schemas, "SchemaId", reference).ok_or_else(|| {
        "The artifact's SchemaId must reference exactly one schema object".to_owned()
    })?;
    if text(schema, "FocusVersion") != Some("1.3") {
        return Err("The referenced schema must declare FocusVersion 1.3".to_owned());
    }
    let instance_id = text(schema, "DatasetInstanceId").ok_or_else(|| {
        "The referenced schema must declare a string DatasetInstanceId".to_owned()
    })?;
    let instances = objects(metadata, "DatasetInstance")?;
    let instance = unique_match(instances, "DatasetInstanceId", instance_id).ok_or_else(|| {
        "The referenced schema must identify exactly one dataset instance".to_owned()
    })?;
    if text(instance, "FocusDatasetId") != Some(dataset_id(dataset)) {
        return Err(
            "The referenced dataset instance does not match the artifact's declared dataset"
                .to_owned(),
        );
    }
    let definitions = objects(schema, "ColumnDefinition")?;
    if !exact_names(schema, table) {
        return Err("ColumnDefinition must name each artifact header exactly once, with no extra columns or duplicate headers".to_owned());
    }
    let mut columns = BTreeMap::new();
    for column in definitions {
        let name = text(column, "ColumnName")
            .ok_or_else(|| "ColumnDefinition must declare a string ColumnName".to_owned())?;
        let data_type =
            text(column, "DataType").ok_or_else(|| format!("{name}.DataType must be a string"))?;
        let _ = columns.insert(
            name.to_owned(),
            ResolvedColumn {
                data_type: data_type.to_owned(),
                string_max_length: schema_bound(column.get("StringMaxLength")),
            },
        );
    }
    Ok(ResolvedSchema {
        schema_id: reference.to_owned(),
        dataset_instance_id: instance_id.to_owned(),
        columns,
    })
}

fn schema_bound(value: Option<&Value>) -> SchemaBound {
    let Some(value) = value else {
        return SchemaBound::Missing;
    };
    if json_number_limited(value) {
        return SchemaBound::Limited(
            "The declared numeric bound exceeds the arithmetic resource budget".to_owned(),
        );
    }
    match json_integer(value) {
        Some(number) if number >= 0 => SchemaBound::Value(number),
        _ => SchemaBound::Invalid(
            "The declared bound must be a nonnegative integer JSON number".to_owned(),
        ),
    }
}

#[derive(Debug, Deserialize)]
struct Inventory {
    rules: Vec<MetadataRule>,
}

#[derive(Debug, Deserialize)]
struct MetadataRule {
    rule_id: String,
    requirement: RequirementLevel,
    statement: String,
    scope: Scope,
    field: String,
    check: Check,
    condition: Condition,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Scope {
    Root,
    DataGenerator,
    Instances,
    Schemas,
    Columns,
    Recencies,
    Sectors,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Check {
    Present,
    Optional,
    String,
    Integer,
    Boolean,
    Datetime,
    Object,
    Objects,
    Strings,
    NoNullObjects,
    NotNull,
    Guid,
    InstanceUnique,
    DatasetId,
    SupportedDatasets,
    InstanceSchemaCoverage,
    InstanceReference,
    RecencyUnique,
    ExactColumns,
    Nonempty,
    SectorBounds,
    PublishedVersion,
    ArtifactVersion,
    ExactSchema,
    ArtifactReference,
    GeneratorVersionChange,
    SchemaHistory,
    Deprecated,
    Programmatic,
    External,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Condition {
    Always,
    IfPresent,
    DecimalColumn,
    StringColumn,
    TagsColumn,
    NonTimeSeries,
    TimeSeries,
    DeprecatedColumn,
    RenamedColumn,
    EncodingRequired,
}

fn inventory() -> &'static Inventory {
    static INVENTORY: OnceLock<Inventory> = OnceLock::new();
    INVENTORY.get_or_init(|| {
        serde_json::from_str(include_str!(
            "../../../../specifications/focus/1.3/metadata-requirements.json"
        ))
        .expect("the checked-in FOCUS metadata inventory must deserialize")
    })
}

#[derive(Debug)]
struct Node<'a> {
    value: &'a Value,
    path: String,
    // The owning schema for a column or recency for a sector; otherwise the node itself.
    owner: &'a Value,
}

struct Validation<'a> {
    metadata: &'a Value,
    selected: Option<&'a Value>,
    table: &'a DatasetTable,
    dataset: FocusDataset,
    context: &'a MetadataContext,
    instances: &'a [CompleteDatasetInstance],
}

#[derive(Debug)]
struct Evaluation {
    status: RuleStatus,
    message: String,
    rows: Vec<usize>,
}

impl Evaluation {
    fn new(status: RuleStatus, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
            rows: Vec::new(),
        }
    }

    fn checked(valid: bool, message: impl Into<String>) -> Self {
        Self::new(checked(valid), message)
    }

    fn unknown(message: impl Into<String>) -> Self {
        Self::new(RuleStatus::Unknown, message)
    }

    fn not_applicable(message: impl Into<String>) -> Self {
        Self::new(RuleStatus::NotApplicable, message)
    }
}

/// Validate standard metadata without inferring unavailable provider context.
#[must_use]
pub fn validate_metadata(
    raw_json: Option<&str>,
    table: &DatasetTable,
    dataset: FocusDataset,
) -> Vec<RuleResult> {
    validate_metadata_with_context(raw_json, table, dataset, &MetadataContext::default())
}

/// Validate standard metadata plus explicit artifact and provider context.
///
/// Unavailable metadata is unknown; missing required sections in supplied
/// metadata fail. Optional Recency may be absent. Historical,
/// delivery, and documentation requirements remain unknown when the supplied
/// evidence cannot establish them. A reference URL is never treated as proof.
#[must_use]
pub fn validate_metadata_with_context(
    raw_json: Option<&str>,
    table: &DatasetTable,
    dataset: FocusDataset,
    context: &MetadataContext,
) -> Vec<RuleResult> {
    validate_metadata_with_instances(raw_json, table, dataset, context, &[])
}

/// Validate metadata against explicitly bound complete artifacts in one collection.
///
/// Pass all loaded instances, including the current artifact. Tables are borrowed;
/// no record data is copied. A sibling schema is checked only when an artifact
/// explicitly references it. Missing companion evidence remains unknown. An empty
/// slice checks only the current artifact's explicit schema reference.
///
/// Column coverage follows the pinned FOCUS 1.3 `ColumnDefinition` requirements;
/// `FocusVersion` is compared with this validator's selected version, 1.3. A match
/// establishes version agreement, not full conformance of the referenced artifact.
#[must_use]
pub fn validate_metadata_with_instances(
    raw_json: Option<&str>,
    table: &DatasetTable,
    dataset: FocusDataset,
    context: &MetadataContext,
    instances: &[CompleteDatasetInstance],
) -> Vec<RuleResult> {
    let (metadata, parse_error) = match raw_json.map(formats::parse_json) {
        Some(Ok(value)) if value.is_object() => (value, None),
        Some(Ok(_)) => (
            Value::Null,
            Some("metadata JSON must be an object".to_owned()),
        ),
        Some(Err(error)) => (Value::Null, Some(error)),
        None => (Value::Null, None),
    };
    let limited = parse_error
        .as_deref()
        .filter(|error| formats::is_resource_limit(error));
    let validation = Validation {
        metadata: &metadata,
        selected: select_schema(&metadata, table, dataset, context),
        table,
        dataset,
        context,
        instances,
    };
    let mut results = Vec::with_capacity(inventory().rules.len());
    for rule in &inventory().rules {
        let evaluation = if raw_json.is_none() {
            Evaluation::unknown(
                "Metadata evidence was not supplied; FOCUS permits independent delivery of metadata.",
            )
        } else if let Some(error) = limited {
            Evaluation::unknown(format!("Metadata could not be evaluated: {error}"))
        } else {
            evaluate_rule(rule, &validation)
        };
        results.push(RuleResult {
            rule_id: rule.rule_id.clone(),
            requirement: rule.requirement,
            status: evaluation.status,
            message: if limited.is_some() {
                evaluation.message
            } else {
                format!("{} {}", rule.statement, evaluation.message)
            },
            rows: evaluation.rows,
        });
    }
    let status = if limited.is_some() {
        RuleStatus::Unknown
    } else {
        RuleStatus::Failed
    };
    if let Some(error) = parse_error {
        results.push(RuleResult {
            rule_id: "META-Input-JSON".to_owned(),
            requirement: RequirementLevel::Must,
            status,
            message: error,
            rows: Vec::new(),
        });
    }
    results
}

fn evaluate_rule(rule: &MetadataRule, validation: &Validation<'_>) -> Evaluation {
    let metadata = validation.metadata;
    if rule.rule_id.starts_with("META-Recency") && metadata.get("Recency").is_none() {
        return Evaluation::not_applicable("Optional Recency metadata was not supplied");
    }
    let check = |node: Node<'_>| {
        applicability(rule, &node, validation.context)
            .unwrap_or_else(|| evaluate(rule, &node, validation))
    };
    let missing = || Evaluation::unknown("The containing metadata object is missing or invalid");
    let (field, nested) = match rule.scope {
        Scope::Root => return check(Node::new(metadata, "Metadata")),
        Scope::DataGenerator => {
            return metadata
                .get("DataGenerator")
                .map_or_else(missing, |value| check(Node::new(value, "DataGenerator")));
        }
        Scope::Instances => ("DatasetInstance", None),
        Scope::Schemas => ("Schema", None),
        Scope::Recencies => ("Recency", None),
        Scope::Columns => ("Schema", Some("ColumnDefinition")),
        Scope::Sectors => ("Recency", Some("TimeSectors")),
    };
    let Some(items) = metadata.get(field).and_then(Value::as_array) else {
        return missing();
    };
    if items.is_empty() {
        return Evaluation::not_applicable("The containing collection has no objects");
    }
    let mut evaluations = Vec::new();
    for (index, owner) in items.iter().enumerate() {
        let path = format!("{field}[{index}]");
        if let Some(child) = nested {
            for (i, value) in children(owner, child).iter().enumerate() {
                evaluations.push(check(Node {
                    value,
                    owner,
                    path: format!("{path}.{child}[{i}]"),
                }));
            }
        } else {
            evaluations.push(check(Node::new(owner, path)));
        }
    }
    if evaluations.is_empty() {
        missing()
    } else {
        combine(&evaluations)
    }
}

fn evaluate_schema_artifacts(
    rule: &MetadataRule,
    node: &Node<'_>,
    validation: &Validation<'_>,
) -> Evaluation {
    let metadata = validation.metadata;
    let Some(schema_id) = text(node.value, "SchemaId") else {
        return node.checked(false, "has no string SchemaId for artifact binding");
    };
    if referenced_schema(metadata, schema_id).is_none() {
        return node.checked(false, "has an ambiguous SchemaId");
    }
    let missing = || {
        Evaluation::unknown(format!(
            "{} requires an artifact with an explicit SchemaId reference",
            node.path
        ))
    };
    let instances = validation.instances;
    if instances.is_empty() {
        if validation.context.artifact_schema_id.as_deref() != Some(schema_id) {
            return missing();
        }
        return evaluate_bound_schema(
            rule,
            node,
            metadata,
            validation.table,
            validation.dataset,
            None,
        );
    }
    let mut evaluations = Vec::new();
    for instance in instances {
        if instance.context.metadata.artifact_schema_id.as_deref() != Some(schema_id) {
            continue;
        }
        let id = &instance.dataset_instance_id;
        if instances
            .iter()
            .filter(|candidate| candidate.dataset_instance_id == *id)
            .nth(1)
            .is_some()
        {
            evaluations.push(Evaluation::checked(
                false,
                format!(
                    "{} has multiple loaded artifacts for DatasetInstanceId {id}",
                    node.path
                ),
            ));
        } else {
            evaluations.push(evaluate_bound_schema(
                rule,
                node,
                metadata,
                &instance.table,
                instance.dataset,
                Some(id),
            ));
        }
    }
    if evaluations.is_empty() {
        missing()
    } else {
        combine(&evaluations)
    }
}

fn evaluate_bound_schema(
    rule: &MetadataRule,
    node: &Node<'_>,
    metadata: &Value,
    table: &DatasetTable,
    dataset: FocusDataset,
    actual_instance_id: Option<&str>,
) -> Evaluation {
    let Some(instance_id) = text(node.value, "DatasetInstanceId") else {
        return node.checked(false, "has no string DatasetInstanceId");
    };
    if actual_instance_id.is_some_and(|actual| actual != instance_id) {
        return node.checked(
            false,
            "references a different DatasetInstanceId than the loaded artifact",
        );
    }
    if instance_dataset(metadata, instance_id) != Some(dataset_id(dataset)) {
        return node.checked(false, "must identify exactly one metadata dataset instance matching the loaded artifact's dataset");
    }
    if !matches!(
        dataset,
        FocusDataset::CostAndUsage | FocusDataset::ContractCommitment
    ) {
        return node.checked(false, "references a dataset outside FOCUS 1.3");
    }
    if matches!(rule.check, Check::ExactColumns) {
        node.checked(
            exact_names(node.value, table),
            "column definitions must match the explicitly bound artifact headers exactly once",
        )
    } else {
        node.checked(
            text(node.value, "FocusVersion") == Some("1.3"),
            "version must agree with the bound artifact's selected validator version 1.3; full artifact conformance is checked independently",
        )
    }
}

fn combine(evaluations: &[Evaluation]) -> Evaluation {
    let status = super::engine::combine_and(evaluations.iter().map(|item| item.status));
    let mut rows: Vec<_> = evaluations
        .iter()
        .filter(|item| item.status == status)
        .flat_map(|item| item.rows.iter().copied())
        .collect();
    rows.sort_unstable();
    rows.dedup();
    rows.truncate(20);
    let message = evaluations
        .iter()
        .filter(|item| item.status == status)
        .take(3)
        .map(|item| item.message.as_str())
        .collect::<Vec<_>>()
        .join("; ");
    Evaluation {
        status,
        message,
        rows,
    }
}

fn text<'a>(object: &'a Value, field: &str) -> Option<&'a str> {
    object.get(field).and_then(Value::as_str)
}

fn objects<'a>(parent: &'a Value, field: &str) -> Result<&'a [Value], String> {
    parent
        .get(field)
        .and_then(Value::as_array)
        .filter(|items| items.iter().all(Value::is_object))
        .map(Vec::as_slice)
        .ok_or_else(|| format!("{field} must be a collection of objects"))
}

// Traversal is best-effort: separate structure rules diagnose missing or malformed arrays.
fn children<'a>(parent: &'a Value, field: &str) -> &'a [Value] {
    parent
        .get(field)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

fn unique_match<'a>(items: &'a [Value], field: &str, id: &str) -> Option<&'a Value> {
    let mut matches = items.iter().filter(|item| text(item, field) == Some(id));
    let first = matches.next()?;
    matches.next().is_none().then_some(first)
}

fn instance_dataset<'a>(metadata: &'a Value, id: &str) -> Option<&'a str> {
    let instance = unique_match(
        children(metadata, "DatasetInstance"),
        "DatasetInstanceId",
        id,
    )?;
    text(instance, "FocusDatasetId")
}

fn referenced_schema<'a>(metadata: &'a Value, id: &str) -> Option<&'a Value> {
    unique_match(children(metadata, "Schema"), "SchemaId", id)
}

// Collection association checks only declared identities. Artifact validation
// independently checks missing metadata, schema structure and column agreement.
pub(super) fn association(instance: &CompleteDatasetInstance) -> RuleStatus {
    let Some(raw) = instance.metadata.as_deref() else {
        return RuleStatus::NotApplicable;
    };
    let metadata = match formats::parse_json(raw) {
        Ok(metadata) => metadata,
        Err(error) if formats::is_resource_limit(&error) => return RuleStatus::Unknown,
        Err(_) => return RuleStatus::Failed,
    };
    let id = instance.dataset_instance_id.as_str();
    if !matches!(
        instance.dataset,
        FocusDataset::CostAndUsage | FocusDataset::ContractCommitment
    ) || instance_dataset(&metadata, id) != Some(dataset_id(instance.dataset))
    {
        return RuleStatus::Failed;
    }
    let reference = instance.context.metadata.artifact_schema_id.as_deref();
    checked(reference.is_none_or(|reference| {
        referenced_schema(&metadata, reference).and_then(|schema| text(schema, "DatasetInstanceId"))
            == Some(id)
    }))
}

impl<'a> Node<'a> {
    fn new(value: &'a Value, path: impl Into<String>) -> Self {
        Self {
            value,
            owner: value,
            path: path.into(),
        }
    }

    fn checked(&self, valid: bool, message: &str) -> Evaluation {
        Evaluation::checked(valid, format!("{} {message}", self.path))
    }

    fn schema_key(&self) -> &str {
        text(self.owner, "SchemaId").unwrap_or("")
    }

    fn column_name(&self) -> &str {
        text(self.value, "ColumnName").unwrap_or("")
    }
}

fn declared_type(node: &Node<'_>) -> Option<String> {
    text(node.value, "DataType").map(str::to_ascii_lowercase)
}

fn planned_removal(node: &Node<'_>, context: &MetadataContext) -> Option<bool> {
    if text(node.owner, "FocusVersion") == Some("1.3")
        && matches!(node.column_name(), "ProviderName" | "PublisherName")
    {
        return Some(true);
    }
    context
        .planned_removals
        .get(node.schema_key())
        .map(|columns| columns.iter().any(|name| name == node.column_name()))
}

fn applicability(
    rule: &MetadataRule,
    node: &Node<'_>,
    context: &MetadataContext,
) -> Option<Evaluation> {
    let present = node.value.get(&rule.field).is_some();
    let applicable = match rule.condition {
        Condition::Always => return None,
        Condition::IfPresent => Some(present),
        Condition::DecimalColumn => {
            declared_type(node).map(|value| matches!(value.as_str(), "decimal" | "numeric"))
        }
        Condition::StringColumn => declared_type(node).map(|value| value == "string"),
        Condition::TagsColumn => text(node.value, "ColumnName").map(|name| name == "Tags"),
        // A supplied field needs validation even without the external declaration
        // that would otherwise determine whether it was required.
        _ if present => return None,
        Condition::TimeSeries | Condition::NonTimeSeries => text(node.owner, "DatasetInstanceId")
            .and_then(|id| context.time_series.get(id))
            .map(|time_series| *time_series == matches!(rule.condition, Condition::TimeSeries)),
        Condition::DeprecatedColumn => planned_removal(node, context),
        Condition::RenamedColumn => context
            .renamed_columns
            .get(node.schema_key())
            .map(|columns| columns.contains_key(node.column_name())),
        Condition::EncodingRequired => context
            .required_encodings
            .get(node.schema_key())
            .map(|columns| columns.contains_key(node.column_name())),
    };
    match applicable {
        Some(true) => None,
        Some(false) => Some(Evaluation::not_applicable(format!(
            "{} does not meet the requirement's condition",
            node.path
        ))),
        None => Some(Evaluation::unknown(format!(
            "{} requires an explicit {:?} declaration",
            node.path, rule.condition
        ))),
    }
}

const fn dataset_id(dataset: FocusDataset) -> &'static str {
    match dataset {
        FocusDataset::CostAndUsage => "CostAndUsage",
        FocusDataset::ContractCommitment => "ContractCommitment",
        FocusDataset::BillingPeriod => "BillingPeriod",
        FocusDataset::InvoiceDetail => "InvoiceDetail",
        FocusDataset::SkuPrice => "SkuPrice",
    }
}

fn valid_dataset_id(value: &Value) -> bool {
    matches!(value.as_str(), Some("CostAndUsage" | "ContractCommitment"))
}

fn instance_ids(metadata: &Value) -> Vec<&str> {
    children(metadata, "DatasetInstance")
        .iter()
        .filter_map(|instance| text(instance, "DatasetInstanceId"))
        .collect()
}

fn names(schema: &Value) -> Vec<&str> {
    children(schema, "ColumnDefinition")
        .iter()
        .filter_map(|column| text(column, "ColumnName"))
        .collect()
}

fn exact_names(schema: &Value, table: &DatasetTable) -> bool {
    let columns = names(schema);
    let unique: BTreeSet<_> = columns.iter().copied().collect();
    let headers: BTreeSet<_> = table.headers.iter().map(String::as_str).collect();
    columns.len() == table.headers.len() && unique.len() == columns.len() && unique == headers
}

fn select_schema<'a>(
    metadata: &'a Value,
    table: &DatasetTable,
    dataset: FocusDataset,
    context: &MetadataContext,
) -> Option<&'a Value> {
    if let Some(reference) = &context.artifact_schema_id {
        return referenced_schema(metadata, reference);
    }
    let schemas = children(metadata, "Schema");
    let instances: BTreeSet<_> = children(metadata, "DatasetInstance")
        .iter()
        .filter(|instance| text(instance, "FocusDatasetId") == Some(dataset_id(dataset)))
        .filter_map(|instance| text(instance, "DatasetInstanceId"))
        .collect();
    let candidates: Vec<_> = schemas
        .iter()
        .filter(|schema| {
            text(schema, "DatasetInstanceId").is_some_and(|id| instances.contains(id))
                && text(schema, "FocusVersion") == Some("1.3")
        })
        .collect();
    if candidates.len() == 1 {
        return Some(candidates[0]);
    }
    let mut matching = candidates
        .into_iter()
        .filter(|schema| exact_names(schema, table));
    let first = matching.next()?;
    matching.next().is_none().then_some(first)
}

fn evaluate(rule: &MetadataRule, node: &Node<'_>, validation: &Validation<'_>) -> Evaluation {
    let Validation {
        metadata,
        selected,
        table,
        dataset,
        context,
        ..
    } = *validation;
    let value = node.value.get(&rule.field);
    let path = format!("{}.{}", node.path, rule.field);
    let checked = |valid| Evaluation::checked(valid, path.clone());
    let array = value.and_then(Value::as_array);
    match rule.check {
        Check::Present => checked(value.is_some()),
        Check::Optional => Evaluation::new(
            if value.is_some() {
                RuleStatus::Passed
            } else {
                RuleStatus::NotApplicable
            },
            path,
        ),
        Check::String => checked(value.is_some_and(Value::is_string)),
        Check::Integer => {
            if value.is_some_and(json_number_limited) {
                Evaluation::unknown(format!("{path} exceeds the arithmetic resource budget"))
            } else {
                checked(value.is_some_and(|value| json_integer(value).is_some()))
            }
        }
        Check::Boolean => checked(value.is_some_and(Value::is_boolean)),
        Check::Datetime => checked(
            value
                .and_then(Value::as_str)
                .is_some_and(|value| formats::datetime(value).is_ok()),
        ),
        Check::Object => checked(value.is_some_and(Value::is_object)),
        Check::Objects => checked(array.is_some_and(|items| items.iter().all(Value::is_object))),
        Check::Strings => checked(array.is_some_and(|items| items.iter().all(Value::is_string))),
        Check::NoNullObjects => {
            checked(array.is_some_and(|items| !items.iter().any(Value::is_null)))
        }
        Check::NotNull => checked(value.is_some_and(|value| !value.is_null())),
        Check::Guid => checked(value.and_then(Value::as_str).is_some_and(is_guid)),
        Check::InstanceUnique => {
            let ids = instance_ids(metadata);
            let distinct: BTreeSet<_> = ids.iter().copied().collect();
            checked(
                ids.len() == distinct.len()
                    && (!matches!(rule.scope, Scope::Schemas)
                        || value
                            .and_then(Value::as_str)
                            .is_some_and(|id| distinct.contains(id))),
            )
        }
        Check::DatasetId => {
            if matches!(rule.scope, Scope::Root) {
                checked(array.is_some_and(|instances| {
                    instances.iter().all(|instance| {
                        instance.get("FocusDatasetId").is_some_and(valid_dataset_id)
                    })
                }))
            } else {
                checked(value.is_some_and(valid_dataset_id))
            }
        }
        Check::SupportedDatasets => {
            let available: BTreeSet<_> = children(metadata, "DatasetInstance")
                .iter()
                .filter_map(|instance| text(instance, "FocusDatasetId"))
                .collect();
            if !available.contains(dataset_id(dataset)) {
                return checked(false);
            }
            context.supported_dataset_ids.as_ref().map_or_else(
                || Evaluation::unknown("Complete supported dataset inventory is required"),
                |required| {
                    checked(required.iter().all(|id| {
                        available.contains(id.as_str())
                            && matches!(id.as_str(), "CostAndUsage" | "ContractCommitment")
                    }))
                },
            )
        }
        Check::InstanceSchemaCoverage => {
            let schemas = children(metadata, "Schema");
            checked(instance_ids(metadata).into_iter().all(|id| {
                schemas
                    .iter()
                    .any(|schema| text(schema, "DatasetInstanceId") == Some(id))
            }))
        }
        Check::InstanceReference => {
            let ids = instance_ids(metadata);
            checked(array.is_some_and(|items| {
                items.iter().all(|item| {
                    text(item, "DatasetInstanceId").is_some_and(|id| {
                        ids.iter().filter(|candidate| **candidate == id).count() == 1
                    })
                })
            }))
        }
        Check::RecencyUnique => {
            let items = children(metadata, "Recency");
            let ids: Vec<_> = items
                .iter()
                .filter_map(|item| text(item, "DatasetInstanceId"))
                .collect();
            checked(ids.len() == ids.iter().collect::<BTreeSet<_>>().len())
        }
        Check::ExactColumns | Check::ArtifactVersion => {
            evaluate_schema_artifacts(rule, node, validation)
        }
        Check::Nonempty => checked(array.is_some_and(|items| !items.is_empty())),
        Check::SectorBounds => {
            let start = text(node.value, "TimeSectorStart").and_then(parse_datetime);
            let end = text(node.value, "TimeSectorEnd").and_then(parse_datetime);
            checked(start.zip(end).is_some_and(|(start, end)| end > start))
        }
        Check::PublishedVersion => checked(value.and_then(Value::as_str).is_some_and(|value| {
            matches!(
                value,
                "0.5" | "1.0-preview" | "1.0" | "1.1" | "1.2" | "1.3" | "1.4"
            )
        })),
        Check::ExactSchema => selected.map_or_else(
            || Evaluation::unknown("Artifact SchemaId is needed to select its schema"),
            |schema| check_schema_values(schema, table),
        ),
        Check::ArtifactReference => match (&context.artifact_schema_id, selected) {
            (Some(_), Some(schema)) => {
                let id = text(schema, "DatasetInstanceId");
                checked(
                    children(metadata, "DatasetInstance")
                        .iter()
                        .any(|instance| {
                            text(instance, "DatasetInstanceId") == id
                                && text(instance, "FocusDatasetId") == Some(dataset_id(dataset))
                        }),
                )
            }
            (Some(_), None) => checked(false),
            (None, _) => Evaluation::unknown(
                "Supply the artifact's actual SchemaId reference from delivery metadata",
            ),
        },
        Check::GeneratorVersionChange => check_generator_version(node, metadata, context),
        Check::SchemaHistory => check_schema_history(metadata, context),
        Check::Deprecated => {
            let required = planned_removal(node, context);
            if rule.requirement == RequirementLevel::Should
                && value.and_then(Value::as_bool) != Some(true)
            {
                return Evaluation::not_applicable("Deprecated is not true");
            }
            match required {
                Some(true) => checked(value.and_then(Value::as_bool) == Some(true)),
                Some(false) if rule.requirement == RequirementLevel::Should => {
                    checked(value.and_then(Value::as_bool) != Some(true))
                }
                Some(false) => {
                    Evaluation::not_applicable("Column is not deprecated or planned for removal")
                }
                None => Evaluation::unknown(format!(
                    "{} requires the generator's column deprecation plan",
                    node.path
                )),
            }
        }
        Check::Programmatic => checked(metadata.is_object()),
        Check::External => check_external(rule, node, metadata, context),
    }
}

fn is_guid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
}

fn parse_datetime(value: &str) -> Option<(String, String)> {
    formats::datetime(value).ok()?;
    // The validated UTC calendar prefix sorts chronologically. Removing only
    // trailing fractional zeroes preserves exact ordering at any precision and
    // treats either ISO decimal separator and zero fractions equivalently.
    let fraction = if value.len() > 20 {
        value[20..value.len() - 1].trim_end_matches('0')
    } else {
        ""
    };
    Some((value[..19].to_owned(), fraction.to_owned()))
}

fn check_schema_values(schema: &Value, table: &DatasetTable) -> Evaluation {
    if !exact_names(schema, table) {
        return Evaluation::checked(
            false,
            "ColumnDefinition must name every artifact column exactly once, including custom columns",
        );
    }
    let mut results = Vec::new();
    for (index, row) in table.rows.iter().enumerate() {
        if row.len() != table.headers.len() {
            let mut result = Evaluation::checked(
                false,
                format!(
                    "Artifact row {} has a different field count from its schema",
                    index + 1
                ),
            );
            result.rows.push(index + 1);
            results.push(result);
        }
    }
    for column in children(schema, "ColumnDefinition") {
        let Some(name) = text(column, "ColumnName") else {
            continue;
        };
        let Some(index) = table.headers.iter().position(|header| header == name) else {
            continue;
        };
        let Some(kind) = text(column, "DataType") else {
            results.push(Evaluation::checked(
                false,
                format!("{name} has no DataType"),
            ));
            continue;
        };
        let kind = kind.to_ascii_lowercase();
        let known_type = matches!(
            kind.as_str(),
            "string"
                | "integer"
                | "decimal"
                | "numeric"
                | "boolean"
                | "json"
                | "datetime"
                | "date/time"
        );
        if !known_type {
            results.push(Evaluation::unknown(format!(
                "{name}: provider DataType {kind} requires a documented type mapping"
            )));
            continue;
        }
        if !name.starts_with("x_") {
            let expected = if crate::columns::NUMERIC_COLUMNS.contains(&name) {
                "decimal"
            } else if crate::columns::DATETIME_COLUMNS.contains(&name) {
                "datetime"
            } else if matches!(
                name,
                "Tags"
                    | "AllocatedTags"
                    | "AllocatedMethodDetails"
                    | "ContractApplied"
                    | "SkuPriceDetails"
            ) {
                "json"
            } else {
                "string"
            };
            let matches = kind == expected
                || (expected == "decimal" && kind == "numeric")
                || (expected == "datetime" && kind == "date/time");
            if !matches {
                results.push(Evaluation::checked(
                    false,
                    format!("{name} declares {kind}; FOCUS defines {expected}"),
                ));
                continue;
            }
        }
        for (row_index, row) in table.rows.iter().enumerate() {
            let Some(raw) = row.get(index) else {
                continue;
            };
            if table.is_null(row_index, name) {
                continue;
            }
            if table.wire_type(row_index, name) == Some(super::WireType::String)
                && possible_numeric_encoding(raw, &kind)
            {
                let mut result = Evaluation::unknown(format!(
                    "{name} row {} is a numeric JSON string; its declared logical type requires encoding evidence",
                    row_index + 1
                ));
                result.rows.push(row_index + 1);
                results.push(result);
                continue;
            }
            let wire_type_matches = table
                .wire_type(row_index, name)
                .is_none_or(|wire| match kind.as_str() {
                    "string" | "datetime" | "date/time" => wire == super::WireType::String,
                    "decimal" | "numeric" | "integer" => wire == super::WireType::Number,
                    "boolean" => wire == super::WireType::Boolean,
                    _ => true,
                });
            if wire_type_matches && schema_value_limited(raw, &kind, column) {
                let mut result = Evaluation::unknown(format!(
                    "{name} row {} exceeds the schema check's arithmetic or JSON decoder resource budget",
                    row_index + 1
                ));
                result.rows.push(row_index + 1);
                results.push(result);
                continue;
            }
            let valid = wire_type_matches
                && match kind.as_str() {
                    "string" => within_bound(
                        column.get("StringMaxLength"),
                        u64::try_from(raw.chars().count()).unwrap_or(u64::MAX),
                    ),
                    "integer" => {
                        formats::numeric(raw).is_ok()
                            && raw
                                .parse::<BigDecimal>()
                                .is_ok_and(|number| number.is_integer())
                    }
                    "decimal" | "numeric" => {
                        formats::numeric(raw).is_ok() && numeric_bounds(raw, column)
                    }
                    "datetime" | "date/time" => formats::datetime(raw).is_ok(),
                    "json" => formats::parse_json(raw).is_ok(),
                    "boolean" => matches!(raw.as_str(), "true" | "false"),
                    _ => false,
                };
            if !valid {
                let mut result = Evaluation::checked(
                    false,
                    format!(
                        "{name} row {} exceeds or contradicts its declared {kind} schema",
                        row_index + 1
                    ),
                );
                result.rows.push(row_index + 1);
                results.push(result);
            }
        }
        for bound in ["NumberScale", "NumericPrecision", "StringMaxLength"] {
            if column.get(bound).is_some_and(json_number_limited) {
                results.push(Evaluation::unknown(format!(
                    "{name}.{bound} exceeds the arithmetic resource budget"
                )));
            } else if column
                .get(bound)
                .is_some_and(|value| json_integer(value).is_none_or(|number| number < 0))
            {
                results.push(Evaluation::checked(
                    false,
                    format!("{name}.{bound} must represent a nonnegative bound"),
                ));
            }
        }
    }
    if results.is_empty() {
        Evaluation::checked(
            true,
            "Artifact values fit the selected schema's exact columns, data types and declared bounds",
        )
    } else {
        combine(&results)
    }
}

fn numeric_bounds(raw: &str, column: &Value) -> bool {
    let Ok(number) = BigDecimal::from_str(raw) else {
        return false;
    };
    let (coefficient, scale) = number.as_bigint_and_exponent();
    let digits = coefficient.to_string().trim_start_matches('-').len();
    let precision = u64::try_from(digits)
        .unwrap_or(u64::MAX)
        .saturating_add(scale.unsigned_abs() * u64::from(scale < 0));
    within_bound(
        column.get("NumberScale"),
        if scale <= 0 { 0 } else { scale.unsigned_abs() },
    ) && within_bound(column.get("NumericPrecision"), precision)
}

fn possible_numeric_encoding(raw: &str, kind: &str) -> bool {
    if !matches!(kind, "decimal" | "numeric" | "integer") {
        return false;
    }
    let normalized = raw
        .strip_prefix('+')
        .unwrap_or(raw)
        .replace('e', "E")
        .replace("E+", "E");
    formats::numeric(&normalized).is_ok()
        && (kind != "integer"
            || bounded_decimal(&normalized).is_none_or(|number| number.is_integer()))
}

fn bounded_decimal(raw: &str) -> Option<BigDecimal> {
    if raw.len() > 10_000 {
        return None;
    }
    BigDecimal::from_str(raw)
        .ok()
        .filter(|number| number.as_bigint_and_exponent().1.unsigned_abs() <= 10_000)
}

fn json_number_limited(value: &Value) -> bool {
    value
        .as_number()
        .is_some_and(|number| bounded_decimal(&number.to_string()).is_none())
}

fn schema_value_limited(raw: &str, kind: &str, column: &Value) -> bool {
    match kind {
        "decimal" | "numeric" | "integer" if formats::numeric(raw).is_ok() => {
            bounded_decimal(raw).is_none()
                || ["NumberScale", "NumericPrecision"]
                    .iter()
                    .any(|bound| column.get(*bound).is_some_and(json_number_limited))
        }
        "string" => column
            .get("StringMaxLength")
            .is_some_and(json_number_limited),
        "json" => formats::parse_json(raw).is_err_and(|error| formats::is_resource_limit(&error)),
        _ => false,
    }
}

fn json_integer(value: &Value) -> Option<BigDecimal> {
    let number = value.as_number()?;
    bounded_decimal(&number.to_string()).filter(BigDecimal::is_integer)
}

fn within_bound(bound: Option<&Value>, actual: u64) -> bool {
    bound.is_none_or(|value| json_integer(value).is_some_and(|maximum| maximum >= actual))
}

fn prior_schema<'a>(node: &Node<'_>, metadata: &'a Value) -> Option<&'a Value> {
    let current = node.owner;
    let instance = text(current, "DatasetInstanceId")?;
    let date = text(current, "CreationDate").and_then(parse_datetime)?;
    children(metadata, "Schema")
        .iter()
        .filter_map(|schema| {
            if text(schema, "DatasetInstanceId") != Some(instance) {
                return None;
            }
            let prior_date = text(schema, "CreationDate").and_then(parse_datetime)?;
            (prior_date < date).then_some((prior_date, schema))
        })
        .max_by(|(first, _), (second, _)| first.cmp(second))
        .map(|(_, schema)| schema)
}

fn check_generator_version(
    node: &Node<'_>,
    metadata: &Value,
    context: &MetadataContext,
) -> Evaluation {
    let Some(previous) = prior_schema(node, metadata) else {
        return if context.complete_schema_history {
            Evaluation::not_applicable("First schema revision has no predecessor")
        } else {
            Evaluation::unknown(
                "Complete previous schema history is required to check generator version changes",
            )
        };
    };
    if previous.get("FocusVersion") == node.value.get("FocusVersion") {
        return Evaluation::not_applicable(
            "FocusVersion did not change from the preceding supplied schema",
        );
    }
    Evaluation::checked(
        previous.get("DataGeneratorVersion") != node.value.get("DataGeneratorVersion"),
        "A FOCUS version transition must change DataGeneratorVersion",
    )
}

fn check_schema_history(metadata: &Value, context: &MetadataContext) -> Evaluation {
    let mut definitions = BTreeMap::new();
    for schema in children(metadata, "Schema") {
        if let Some(id) = text(schema, "SchemaId")
            && let Some(previous) = definitions.insert(id, schema)
            && previous != schema
        {
            return Evaluation::checked(
                false,
                "One SchemaId identifies conflicting schema definitions",
            );
        }
    }
    // A complete list of schema versions alone does not show that every artifact
    // transition used a new schema. That requires historical artifact references.
    let message = if context.complete_schema_history {
        "Schema identities are consistent; artifact history is still needed to verify every schema transition"
    } else {
        "Complete schema and artifact history are required to verify every schema transition"
    };
    Evaluation::unknown(message)
}

fn check_external(
    rule: &MetadataRule,
    node: &Node<'_>,
    metadata: &Value,
    context: &MetadataContext,
) -> Evaluation {
    if rule.field == "PreviousColumnName" {
        let actual = text(node.value, "PreviousColumnName");
        if rule.rule_id.ends_with("004") {
            if let Some(previous) = prior_schema(node, metadata) {
                return Evaluation::checked(
                    actual.is_some_and(|name| names(previous).contains(&name)),
                    "PreviousColumnName must exist in the preceding schema",
                );
            }
        } else if let Some(columns) = context.renamed_columns.get(node.schema_key()) {
            return Evaluation::checked(
                columns
                    .get(node.column_name())
                    .is_some_and(|expected| actual == Some(expected.as_str())),
                "PreviousColumnName belongs only to the schema revision that performs the rename",
            );
        }
    }
    Evaluation::unknown(
        "Provider documentation, original values, or independently checked historical/delivery evidence is required",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::focus13::RuleStatus;
    use serde_json::{Value, json};

    fn table() -> DatasetTable {
        DatasetTable::from_csv("BilledCost,Tags,x_Note\n12.30,{},hello\n").unwrap()
    }

    fn metadata() -> Value {
        json!({
            "DataGenerator": {"DataGenerator": "CostTorch synthetic tests"},
            "DatasetInstance": [{
                "DatasetInstanceId": "bb4ff00b-7a84-4c8e-8be7-1d057bef7eaf",
                "DatasetInstanceName": "Synthetic cost and usage",
                "FocusDatasetId": "CostAndUsage"
            }],
            "Schema": [{
                "SchemaId": "bcab57c8-af50-42f2-8bc8-c7e0d218f55e",
                "DatasetInstanceId": "bb4ff00b-7a84-4c8e-8be7-1d057bef7eaf",
                "CreationDate": "2026-04-01T00:00:00Z",
                "FocusVersion": "1.3",
                "ColumnDefinition": [
                    {"ColumnName":"BilledCost","DataType":"Decimal","NumberScale":2,"NumericPrecision":4},
                    {"ColumnName":"Tags","DataType":"JSON","ProviderTagPrefixes":[]},
                    {"ColumnName":"x_Note","DataType":"String","StringMaxLength":5}
                ]
            }]
        })
    }

    fn results(value: &Value) -> Vec<RuleResult> {
        validate_metadata(
            Some(&value.to_string()),
            &table(),
            FocusDataset::CostAndUsage,
        )
    }

    fn schema_context() -> MetadataContext {
        MetadataContext {
            artifact_schema_id: Some("bcab57c8-af50-42f2-8bc8-c7e0d218f55e".to_owned()),
            ..MetadataContext::default()
        }
    }

    fn resolved(value: &Value) -> ResolvedSchema {
        match resolve_schema(
            Some(&value.to_string()),
            &table(),
            FocusDataset::CostAndUsage,
            &schema_context(),
        ) {
            SchemaResolution::Resolved(schema) => schema,
            outcome => panic!("expected resolved schema, got {outcome:?}"),
        }
    }

    #[test]
    fn resolved_schema_requires_actual_reference_and_preserves_original_declarations() {
        assert!(matches!(
            resolve_schema(
                Some(&metadata().to_string()),
                &table(),
                FocusDataset::CostAndUsage,
                &MetadataContext::default()
            ),
            SchemaResolution::Unavailable(_)
        ));
        let mut value = metadata();
        value["Schema"][0]["ColumnDefinition"][0]["DataType"] = json!("NUMERIC");
        let schema = resolved(&value);
        assert_eq!(
            schema.schema_id(),
            schema_context().artifact_schema_id.unwrap()
        );
        assert_eq!(
            schema.dataset_instance_id(),
            "bb4ff00b-7a84-4c8e-8be7-1d057bef7eaf"
        );
        assert_eq!(schema.data_type("BilledCost"), Some("NUMERIC"));
        assert_eq!(schema.data_type("absent"), None);
        assert_eq!(
            schema.string_max_length("x_Note"),
            SchemaBound::Value(BigDecimal::from(5))
        );
        assert_eq!(schema.string_max_length("BilledCost"), SchemaBound::Missing);
        // Structural binding cannot bless a wrong logical declaration.
        value["Schema"][0]["ColumnDefinition"][0]["DataType"] = json!("String");
        assert_eq!(resolved(&value).data_type("BilledCost"), Some("String"));
        assert!(results(&value).iter().any(
            |result| result.rule_id == "META-Schema-009" && result.status == RuleStatus::Failed
        ));
    }

    #[test]
    fn resolved_schema_rejects_wrong_version_dataset_and_ambiguous_identities() {
        for mutation in 0..6 {
            let mut value = metadata();
            match mutation {
                0 => value["Schema"][0]["FocusVersion"] = json!("1.4"),
                1 => value["DatasetInstance"][0]["FocusDatasetId"] = json!("ContractCommitment"),
                2 => value["Schema"][0]["DatasetInstanceId"] = json!("missing"),
                3 => value["Schema"][0]["SchemaId"] = json!("different"),
                4 => {
                    let duplicate = value["Schema"][0].clone();
                    value["Schema"].as_array_mut().unwrap().push(duplicate);
                }
                _ => {
                    let duplicate = value["DatasetInstance"][0].clone();
                    value["DatasetInstance"]
                        .as_array_mut()
                        .unwrap()
                        .push(duplicate);
                }
            }
            assert!(
                matches!(
                    resolve_schema(
                        Some(&value.to_string()),
                        &table(),
                        FocusDataset::CostAndUsage,
                        &schema_context()
                    ),
                    SchemaResolution::Invalid(_)
                ),
                "{mutation}"
            );
        }
    }

    #[test]
    fn resolved_schema_requires_unique_exact_column_headers_and_typed_definitions() {
        for mutation in 0..4 {
            let mut value = metadata();
            match mutation {
                0 => value["Schema"][0]["ColumnDefinition"][0]["ColumnName"] = json!("unknown"),
                1 => value["Schema"][0]["ColumnDefinition"][0]["ColumnName"] = json!("Tags"),
                2 => value["Schema"][0]["ColumnDefinition"][0]["DataType"] = Value::Null,
                _ => value["Schema"][0]["ColumnDefinition"][0] = Value::Null,
            }
            assert!(
                matches!(
                    resolve_schema(
                        Some(&value.to_string()),
                        &table(),
                        FocusDataset::CostAndUsage,
                        &schema_context()
                    ),
                    SchemaResolution::Invalid(_)
                ),
                "{mutation}"
            );
        }
        let mut duplicate_headers = table();
        duplicate_headers.headers[0] = "Tags".to_owned();
        assert!(matches!(
            resolve_schema(
                Some(&metadata().to_string()),
                &duplicate_headers,
                FocusDataset::CostAndUsage,
                &schema_context()
            ),
            SchemaResolution::Invalid(_)
        ));
    }

    #[test]
    fn resolved_schema_bound_states_preserve_exact_large_integers_and_budget_limits() {
        let mut value = metadata();
        for bound in [json!(-1), json!(1.2), json!("5"), Value::Null] {
            value["Schema"][0]["ColumnDefinition"][2]["StringMaxLength"] = bound;
            assert!(matches!(
                resolved(&value).string_max_length("x_Note"),
                SchemaBound::Invalid(_)
            ));
        }
        value["Schema"][0]["ColumnDefinition"][2]["StringMaxLength"] =
            serde_json::from_str("100000000000000000000000000000001").unwrap();
        assert_eq!(
            resolved(&value).string_max_length("x_Note"),
            SchemaBound::Value(BigDecimal::from_str("100000000000000000000000000000001").unwrap())
        );
        value["Schema"][0]["ColumnDefinition"][2]["StringMaxLength"] =
            serde_json::from_str("1e999999999999999999999").unwrap();
        assert!(matches!(
            resolved(&value).string_max_length("x_Note"),
            SchemaBound::Limited(_)
        ));
    }

    #[test]
    fn resolved_schema_distinguishes_unavailable_invalid_and_limited_metadata() {
        assert!(matches!(
            resolve_schema(
                None,
                &table(),
                FocusDataset::CostAndUsage,
                &schema_context()
            ),
            SchemaResolution::Unavailable(_)
        ));
        for raw in ["{}", "[]", "{", r#"{"Schema":[],"Schema":[]}"#] {
            assert!(matches!(
                resolve_schema(
                    Some(raw),
                    &table(),
                    FocusDataset::CostAndUsage,
                    &schema_context()
                ),
                SchemaResolution::Invalid(_)
            ));
        }
        let deep = format!("{}0{}", "{\"a\":".repeat(130), "}".repeat(130));
        assert!(matches!(
            resolve_schema(
                Some(&deep),
                &table(),
                FocusDataset::CostAndUsage,
                &schema_context()
            ),
            SchemaResolution::Limited(_)
        ));
    }

    #[test]
    fn native_json_numeric_strings_require_encoding_evidence() {
        for (kind, raw) in [("Decimal", "1.23"), ("Integer", "123")] {
            let schema = json!({"ColumnDefinition":[{"ColumnName":"x_Quantity","DataType":kind}]});
            let mut table = DatasetTable {
                headers: vec!["x_Quantity".to_owned()],
                rows: vec![vec![raw.to_owned()]],
                wire_types: Some(vec![vec![super::super::WireType::String]]),
            };
            assert_eq!(
                check_schema_values(&schema, &table).status,
                RuleStatus::Unknown
            );
            table.rows[0][0] = "not-a-number".to_owned();
            assert_eq!(
                check_schema_values(&schema, &table).status,
                RuleStatus::Failed
            );
        }
    }

    #[test]
    fn metadata_timestamp_ordering_keeps_every_fractional_digit() {
        for (start, end) in [
            (
                "2026-04-01T00:00:00.1234567891Z",
                "2026-04-01T00:00:00.1234567892Z",
            ),
            (
                "2026-04-01T00:00:00,1234567891Z",
                "2026-04-01T00:00:00.1234567892Z",
            ),
        ] {
            assert!(parse_datetime(start).unwrap() < parse_datetime(end).unwrap());
        }
        assert_eq!(
            parse_datetime("2026-04-01T00:00:00Z"),
            parse_datetime("2026-04-01T00:00:00.000Z")
        );
        assert!(parse_datetime("2026-02-30T00:00:00.123456789123Z").is_none());
        let mut value = metadata();
        let mut previous = value["Schema"][0].clone();
        previous["SchemaId"] = json!("20c791ed-fdaf-4cda-a012-1e7f1fa22278");
        previous["CreationDate"] = json!("2026-04-01T00:00:00.1234567891Z");
        previous["FocusVersion"] = json!("1.2");
        previous["DataGeneratorVersion"] = json!("first");
        value["Schema"][0]["CreationDate"] = json!("2026-04-01T00:00:00.1234567892Z");
        value["Schema"][0]["DataGeneratorVersion"] = json!("first");
        value["Schema"].as_array_mut().unwrap().push(previous);
        assert_eq!(
            status(&value, "META-Schema-DataGeneratorVersion-005"),
            RuleStatus::Failed
        );
    }

    #[test]
    fn schema_arithmetic_and_json_decoder_limits_remain_unknown() {
        let schema = json!({"ColumnDefinition":[{"ColumnName":"BilledCost","DataType":"Decimal"}]});
        for raw in [
            "1E999999999999999999999",
            "1E-999999999999999999999",
            "1E10001",
        ] {
            let table = DatasetTable::from_csv(&format!("BilledCost\n{raw}\n")).unwrap();
            assert_eq!(
                check_schema_values(&schema, &table).status,
                RuleStatus::Unknown
            );
        }
        let schema = json!({"ColumnDefinition":[{"ColumnName":"Tags","DataType":"JSON"}]});
        let table = DatasetTable {
            headers: vec!["Tags".to_owned()],
            rows: vec![vec![format!(
                "{}0{}",
                "{\"a\":".repeat(130),
                "}".repeat(130)
            )]],
            wire_types: None,
        };
        assert_eq!(
            check_schema_values(&schema, &table).status,
            RuleStatus::Unknown
        );
        let mut value = metadata();
        value["Schema"][0]["ColumnDefinition"][0]["NumericPrecision"] =
            serde_json::from_str("1e999999999999999999999").unwrap();
        let outcomes = results(&value);
        assert!(
            !outcomes
                .iter()
                .any(|result| result.status == RuleStatus::Failed),
            "{outcomes:#?}"
        );
        assert!(
            outcomes
                .iter()
                .any(|result| result.status == RuleStatus::Unknown
                    && result.message.contains("resource"))
        );
    }

    #[test]
    fn decoder_limits_leave_metadata_unresolved() {
        let raw = format!("{}0{}", "{\"a\":".repeat(130), "}".repeat(130));
        let results = validate_metadata(Some(&raw), &table(), FocusDataset::CostAndUsage);
        assert!(
            results
                .iter()
                .all(|result| result.status == RuleStatus::Unknown)
        );
        assert!(
            results
                .iter()
                .any(|result| result.rule_id == "META-Input-JSON")
        );
    }

    #[test]
    fn unavailable_metadata_is_unknown_but_supplied_absence_fails() {
        let results = validate_metadata(None, &table(), FocusDataset::CostAndUsage);
        assert!(
            results
                .iter()
                .all(|result| result.status == RuleStatus::Unknown)
        );
        let results = validate_metadata(Some("{}"), &table(), FocusDataset::CostAndUsage);
        assert!(results.iter().any(|result| {
            result.rule_id == "META-DataGenerator-001" && result.status == RuleStatus::Failed
        }));
        assert!(results.iter().any(|result| {
            result.rule_id == "META-Schema-001" && result.status == RuleStatus::Failed
        }));
    }

    #[test]
    fn well_formed_metadata_retains_unresolved_external_requirements() {
        let results = results(&metadata());
        assert!(
            !results
                .iter()
                .any(|result| result.status == RuleStatus::Failed),
            "{results:#?}"
        );
        assert!(
            results
                .iter()
                .any(|result| result.status == RuleStatus::Unknown)
        );
    }

    #[test]
    fn schema_bounds_use_exact_arbitrary_size_integers() {
        let mut value = metadata();
        value["Schema"][0]["ColumnDefinition"][0]["NumericPrecision"] =
            serde_json::from_str("100000000000000000000000000000000000000").unwrap();
        let results = results(&value);
        assert!(
            !results
                .iter()
                .any(|result| result.status == RuleStatus::Failed),
            "{results:#?}"
        );
    }

    #[test]
    fn schema_checks_exact_columns_and_declared_numeric_bounds() {
        let mut value = metadata();
        value["Schema"][0]["ColumnDefinition"][0]["NumberScale"] = json!(1);
        let outcomes = results(&value);
        assert!(
            outcomes
                .iter()
                .any(|result| result.status == RuleStatus::Failed
                    && result.message.contains("BilledCost")),
            "{outcomes:#?}"
        );
        value["Schema"][0]["ColumnDefinition"][0]["NumberScale"] = json!(2);
        let _ = value["Schema"][0]["ColumnDefinition"]
            .as_array_mut()
            .unwrap()
            .pop();
        assert!(
            results(&value)
                .iter()
                .any(|result| result.status == RuleStatus::Failed)
        );
    }
    fn status(value: &Value, id: &str) -> RuleStatus {
        results(value)
            .into_iter()
            .find(|result| result.rule_id == id)
            .unwrap()
            .status
    }

    #[test]
    fn inventory_covers_every_normative_metadata_statement_once() {
        let results = results(&metadata());
        assert_eq!(results.len(), 146);
        assert_eq!(
            results
                .iter()
                .map(|result| &result.rule_id)
                .collect::<BTreeSet<_>>()
                .len(),
            146
        );
        assert!(
            !results
                .iter()
                .any(|result| result.status == RuleStatus::Unsupported)
        );
    }

    #[test]
    fn optional_empty_recency_has_no_missing_child_objects() {
        let mut value = metadata();
        value["Recency"] = json!([]);
        value["RecencyLastUpdated"] = json!("2026-04-02T00:00:00Z");
        assert_eq!(
            status(&value, "META-Recency-DatasetInstanceLastUpdated-001"),
            RuleStatus::NotApplicable
        );
    }

    #[test]
    fn schema_detects_malformed_artifact_row_widths() {
        let mut table = table();
        let _ = table.rows[0].pop();
        let results = validate_metadata(
            Some(&metadata().to_string()),
            &table,
            FocusDataset::CostAndUsage,
        );
        assert!(
            results
                .iter()
                .any(|result| result.rule_id == "META-Schema-009"
                    && result.status == RuleStatus::Failed
                    && result.rows == [1])
        );
    }

    #[test]
    fn schema_uses_wire_type_evidence_and_literal_null_is_not_absence() {
        let mut table = table();
        table.wire_types = Some(vec![vec![
            crate::focus13::WireType::String,
            crate::focus13::WireType::Object,
            crate::focus13::WireType::String,
        ]]);
        let results = validate_metadata(
            Some(&metadata().to_string()),
            &table,
            FocusDataset::CostAndUsage,
        );
        assert!(
            results
                .iter()
                .any(|result| result.rule_id == "META-Schema-009"
                    && result.status == RuleStatus::Unknown)
        );
        table.wire_types = None;
        table.rows[0][0] = "NULL".to_owned();
        let results = validate_metadata(
            Some(&metadata().to_string()),
            &table,
            FocusDataset::CostAndUsage,
        );
        assert!(results.iter().any(
            |result| result.rule_id == "META-Schema-009" && result.status == RuleStatus::Failed
        ));
    }

    #[test]
    fn invalid_and_duplicate_key_json_cannot_become_valid_metadata() {
        for raw in ["[]", "{", r#"{"DataGenerator":{},"DataGenerator":{}}"#] {
            let results = validate_metadata(Some(raw), &table(), FocusDataset::CostAndUsage);
            assert!(
                results
                    .iter()
                    .any(|result| result.rule_id == "META-Input-JSON"
                        && result.status == RuleStatus::Failed)
            );
        }
    }

    #[test]
    fn null_collection_members_and_null_required_sections_fail() {
        let mut value = metadata();
        value["Schema"] = json!([null]);
        assert_eq!(status(&value, "META-Schema-005"), RuleStatus::Failed);
        value["Schema"] = Value::Null;
        assert_eq!(status(&value, "META-Schema-003"), RuleStatus::Failed);
    }

    #[test]
    fn dataset_and_schema_relationships_require_existing_unique_instances() {
        let mut value = metadata();
        value["Schema"][0]["DatasetInstanceId"] = json!("missing-instance");
        assert_eq!(status(&value, "META-Schema-006"), RuleStatus::Failed);
        value["DatasetInstance"][0]["FocusDatasetId"] = json!("InvoiceDetail");
        assert_eq!(
            status(&value, "META-DatasetInstance-FocusDatasetId-004"),
            RuleStatus::Failed
        );
        let duplicate = value["DatasetInstance"][0].clone();
        value["DatasetInstance"]
            .as_array_mut()
            .unwrap()
            .push(duplicate);
        assert_eq!(
            status(&value, "META-DatasetInstance-DatasetInstanceId-004"),
            RuleStatus::Failed
        );
    }

    #[test]
    fn schema_type_and_string_length_must_match_the_actual_artifact() {
        let mut value = metadata();
        value["Schema"][0]["ColumnDefinition"][0]["DataType"] = json!("String");
        assert_eq!(status(&value, "META-Schema-009"), RuleStatus::Failed);
        value = metadata();
        value["Schema"][0]["ColumnDefinition"][2]["StringMaxLength"] = json!(4);
        assert_eq!(status(&value, "META-Schema-009"), RuleStatus::Failed);
        value["Schema"][0]["ColumnDefinition"][2]["StringMaxLength"] = json!(-1);
        assert_eq!(status(&value, "META-Schema-009"), RuleStatus::Failed);
    }

    #[test]
    fn tags_require_prefix_declaration_and_provider_columns_are_deprecated() {
        let mut value = metadata();
        let _ = value["Schema"][0]["ColumnDefinition"][1]
            .as_object_mut()
            .unwrap()
            .remove("ProviderTagPrefixes");
        assert_eq!(
            status(
                &value,
                "META-Schema-ColumnDefinition-ProviderTagPrefixes-001"
            ),
            RuleStatus::Failed
        );
        value["Schema"][0]["ColumnDefinition"][2]["ColumnName"] = json!("ProviderName");
        assert_eq!(
            status(&value, "META-Schema-ColumnDefinition-Deprecated-001"),
            RuleStatus::Failed
        );
        assert_eq!(
            status(&value, "META-Schema-ColumnDefinition-Deprecated-005"),
            RuleStatus::Failed
        );
    }

    fn recency(value: &mut Value) {
        value["RecencyLastUpdated"] = json!("2026-04-02T00:00:00Z");
        value["Recency"] = json!([{
            "DatasetInstanceId": "bb4ff00b-7a84-4c8e-8be7-1d057bef7eaf",
            "DatasetInstanceLastUpdated": "2026-04-02T00:00:00Z",
            "TimeSectors": [{
                "TimeSectorStart": "2026-04-01T00:00:00Z",
                "TimeSectorEnd": "2026-04-02T00:00:00Z",
                "TimeSectorLastUpdated": "2026-04-02T00:00:00Z",
                "TimeSectorComplete": false
            }]
        }]);
    }

    #[test]
    fn recency_is_optional_but_its_supplied_fields_are_checked() {
        assert!(
            results(&metadata())
                .iter()
                .filter(|result| result.rule_id.starts_with("META-Recency"))
                .all(|result| result.status == RuleStatus::NotApplicable)
        );
        let mut value = metadata();
        recency(&mut value);
        value["Recency"][0]["TimeSectors"][0]["TimeSectorEnd"] = json!("2026-04-01T00:00:00Z");
        assert_eq!(
            status(&value, "META-Recency-TimeSectors-TimeSectorEnd-006"),
            RuleStatus::Failed
        );
        value["RecencyLastUpdated"] = json!("2026-04-02T00:00:00+00:00");
        assert_eq!(
            status(&value, "META-Recency-RecencyLastUpdated-004"),
            RuleStatus::Failed
        );
    }

    #[test]
    fn absent_conditional_recency_fields_need_explicit_time_series_classification() {
        let mut value = metadata();
        recency(&mut value);
        let _ = value["Recency"][0]
            .as_object_mut()
            .unwrap()
            .remove("TimeSectors");
        let context = MetadataContext {
            time_series: BTreeMap::from([(
                "bb4ff00b-7a84-4c8e-8be7-1d057bef7eaf".to_owned(),
                true,
            )]),
            ..MetadataContext::default()
        };
        let results = validate_metadata_with_context(
            Some(&value.to_string()),
            &table(),
            FocusDataset::CostAndUsage,
            &context,
        );
        assert!(
            results
                .iter()
                .any(|result| result.rule_id == "META-Recency-TimeSectors-001"
                    && result.status == RuleStatus::Failed)
        );
        assert!(results.iter().any(|result| result.rule_id
            == "META-Recency-DatasetInstanceComplete-001"
            && result.status == RuleStatus::NotApplicable));
    }

    #[test]
    fn artifact_schema_reference_is_checked_and_never_inferred_as_proof() {
        assert_eq!(status(&metadata(), "META-Schema-008"), RuleStatus::Unknown);
        let context = MetadataContext {
            artifact_schema_id: Some("not-a-schema".to_owned()),
            ..MetadataContext::default()
        };
        let results = validate_metadata_with_context(
            Some(&metadata().to_string()),
            &table(),
            FocusDataset::CostAndUsage,
            &context,
        );
        assert!(results.iter().any(
            |result| result.rule_id == "META-Schema-008" && result.status == RuleStatus::Failed
        ));
    }

    #[test]
    fn known_artifact_schema_and_supported_datasets_resolve_only_their_checks() {
        let context = MetadataContext {
            artifact_schema_id: Some("bcab57c8-af50-42f2-8bc8-c7e0d218f55e".to_owned()),
            supported_dataset_ids: Some(vec![
                "CostAndUsage".to_owned(),
                "ContractCommitment".to_owned(),
            ]),
            ..MetadataContext::default()
        };
        let results = validate_metadata_with_context(
            Some(&metadata().to_string()),
            &table(),
            FocusDataset::CostAndUsage,
            &context,
        );
        assert!(results.iter().any(
            |result| result.rule_id == "META-Schema-008" && result.status == RuleStatus::Passed
        ));
        assert!(
            results
                .iter()
                .any(|result| result.rule_id == "META-DatasetInstance-004"
                    && result.status == RuleStatus::Failed)
        );
        assert!(
            results
                .iter()
                .any(|result| result.rule_id == "META-Schema-010"
                    && result.status == RuleStatus::Unknown)
        );
    }

    #[test]
    fn multiple_schema_versions_may_reference_the_same_instance() {
        let mut value = metadata();
        let mut previous = value["Schema"][0].clone();
        previous["SchemaId"] = json!("20c791ed-fdaf-4cda-a012-1e7f1fa22278");
        previous["CreationDate"] = json!("2026-03-01T00:00:00Z");
        previous["FocusVersion"] = json!("1.2");
        previous["DataGeneratorVersion"] = json!("first");
        value["Schema"][0]["DataGeneratorVersion"] = json!("first");
        value["Schema"].as_array_mut().unwrap().push(previous);
        assert_eq!(
            status(&value, "META-Schema-DatasetInstanceId-004"),
            RuleStatus::Passed
        );
        assert_eq!(
            status(&value, "META-Schema-DataGeneratorVersion-005"),
            RuleStatus::Failed
        );
    }
}
