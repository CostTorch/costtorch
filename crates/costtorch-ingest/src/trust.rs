//! Versioned export declarations and accepted-source normalization evidence.
//!
//! Header hints, provider context, and conserved totals are observations, never
//! provider semantic certification. Historical evidence is stored with the
//! immutable completed delivery, not retroactively regenerated on replay.

use std::collections::{BTreeMap, BTreeSet};

use bigdecimal::BigDecimal;
use costtorch_core::{FocusDataset, FocusVersion, decimal::PgDecimal};
use futures_util::TryStreamExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::PgConnection;

use crate::error::IngestError;

// Alphabetical by metric: the persisted proof order is part of the wire contract.
const MONEY: [(&str, &str); 4] = [
    ("BilledCost", "billed_cost"),
    ("ContractedCost", "contracted_cost"),
    ("EffectiveCost", "effective_cost"),
    ("ListCost", "list_cost"),
];

/// Caller-declared, versioned export context; this does not certify semantics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportProfile {
    /// Registered profile: `generic_focus`, `aws_focus`, `azure_focus`, or `gcp_focus`.
    pub id: String,
    /// Registered provider-context contract revision (currently 1).
    pub version: String,
    /// Explicit dataset declaration, distinct from header inference.
    pub dataset: String,
    /// Explicit FOCUS version, distinct from the heuristic header model hint.
    pub focus_version: String,
}

impl ExportProfile {
    pub(crate) fn validate(&self) -> Result<(), IngestError> {
        if !["generic_focus", "aws_focus", "azure_focus", "gcp_focus"].contains(&self.id.as_str())
            || self.version != "1"
            || self.dataset != "cost_and_usage"
            || !["1.0", "1.1", "1.2", "1.3", "1.4", "1.5"].contains(&self.focus_version.as_str())
        {
            return Err(IngestError::InvalidDelivery(
                "unsupported export profile, revision, dataset, or FOCUS version".to_owned(),
            ));
        }
        Ok(())
    }

    fn accepts_provider(&self, provider: &str) -> bool {
        match self.id.as_str() {
            "aws_focus" => {
                ["aws", "amazon web services"].contains(&provider.to_ascii_lowercase().as_str())
            }
            "azure_focus" => ["azure", "microsoft", "microsoft azure"]
                .contains(&provider.to_ascii_lowercase().as_str()),
            "gcp_focus" => ["gcp", "google", "google cloud", "google cloud platform"]
                .contains(&provider.to_ascii_lowercase().as_str()),
            "generic_focus" => true,
            _ => false,
        }
    }
}

/// Reproducible observations frozen in the completed delivery outcome.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryTrust {
    version: String,
    validation_version: String,
    normalization_version: String,
    pub(crate) declaration: Option<ExportProfile>,
    inferred_dataset: String,
    header_model_hint: String,
    provider_semantics_verified: bool,
    schema_sha256: String,
    headers: Vec<String>,
    previous_delivery_id: Option<i64>,
    schema_added: Vec<String>,
    schema_removed: Vec<String>,
    findings: Vec<String>,
    reconciliation_basis: String,
    excluded_rejected_rows: String,
    monetary_reconciliation: Vec<MonetaryProof>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct MonetaryProof {
    metric: String,
    currency: String,
    input_rows: String,
    observed_rows: String,
    accepted_source_sum: Option<String>,
    normalized_sum: Option<String>,
}

#[derive(Default, PartialEq, Eq)]
struct SourceTotal {
    rows: i64,
    observed: i64,
    sum: Option<BigDecimal>,
}

pub(crate) fn observe(
    headers: &[String],
    declaration: Option<ExportProfile>,
    previous: Option<(i64, DeliveryTrust)>,
    rejected: u64,
) -> Result<DeliveryTrust, IngestError> {
    if let Some(profile) = &declaration {
        profile.validate()?;
    }
    let sorted: BTreeSet<_> = headers.iter().cloned().collect();
    if sorted.len() != headers.len() || sorted.len() > 512 {
        return Err(IngestError::InvalidDelivery(
            "CSV headers must be unique and contain at most 512 columns".to_owned(),
        ));
    }
    let schema = serde_json::to_vec(&sorted).map_err(|error| {
        IngestError::InvalidDelivery(format!("cannot encode schema evidence: {error}"))
    })?;
    let mut evidence = DeliveryTrust {
        version: "1".into(),
        validation_version: crate::pipeline::VALIDATION_VERSION.into(),
        normalization_version: crate::pipeline::NORMALIZATION_VERSION.into(),
        declaration,
        inferred_dataset: FocusDataset::detect_from_headers(headers).to_string(),
        header_model_hint: FocusVersion::detect_from_headers(headers).to_string(),
        provider_semantics_verified: false,
        schema_sha256: hex::encode(Sha256::digest(schema)),
        headers: sorted.into_iter().collect(),
        previous_delivery_id: previous.as_ref().map(|(id, _)| *id),
        schema_added: Vec::new(),
        schema_removed: Vec::new(),
        findings: Vec::new(),
        reconciliation_basis: "accepted_source_rows_by_billing_currency".into(),
        excluded_rejected_rows: rejected.to_string(),
        monetary_reconciliation: Vec::new(),
    };
    if let Some((_, prior)) = previous {
        let current: BTreeSet<_> = evidence.headers.iter().cloned().collect();
        let old: BTreeSet<_> = prior.headers.into_iter().collect();
        evidence.schema_added = current.difference(&old).cloned().collect();
        evidence.schema_removed = old.difference(&current).cloned().collect();
        if !evidence.schema_added.is_empty() || !evidence.schema_removed.is_empty() {
            evidence.findings.push("schema_drift".into());
        }
        if evidence.declaration != prior.declaration {
            evidence.findings.push("export_contract_changed".into());
        }
    }
    Ok(evidence)
}

#[derive(Default)]
pub(crate) struct RowAmounts([Option<BigDecimal>; MONEY.len()]);

impl RowAmounts {
    pub(crate) fn record(&mut self, column: &str, value: PgDecimal) {
        if let Some(index) = MONEY.iter().position(|&(name, _)| name == column) {
            self.0[index] = Some(value.into_inner());
        }
    }
}

#[derive(Default)]
struct Totals {
    currencies: BTreeMap<String, [SourceTotal; MONEY.len()]>,
}

impl Totals {
    fn add(&mut self, currency: String, amounts: RowAmounts) {
        for (total, amount) in self
            .currencies
            .entry(currency)
            .or_default()
            .iter_mut()
            .zip(amounts.0)
        {
            total.rows += 1;
            if let Some(amount) = amount {
                total.observed += 1;
                *total.sum.get_or_insert_default() += amount;
            }
        }
    }
}

/// Accumulate raw, accepted values before COPY. The SQL transform is checked
/// independently, even when it changes the currency or drops a null.
#[derive(Default)]
pub(crate) struct AcceptedSource {
    totals: Totals,
    provider_mismatch: bool,
}

impl AcceptedSource {
    pub(crate) fn record(
        &mut self,
        currency: &str,
        provider: &str,
        profile: Option<&ExportProfile>,
        amounts: RowAmounts,
    ) -> Result<(), IngestError> {
        self.provider_mismatch |= profile.is_some_and(|p| !p.accepts_provider(provider));
        self.totals.add(currency.to_owned(), amounts);
        if self.totals.currencies.len() > 64 {
            return Err(IngestError::InvalidDelivery(
                "monetary evidence is limited to 64 billing currencies per delivery".into(),
            ));
        }
        Ok(())
    }
}

pub(crate) async fn reconcile(
    conn: &mut PgConnection,
    source: AcceptedSource,
    evidence: &mut DeliveryTrust,
) -> Result<(), IngestError> {
    let mut totals = source.totals.currencies;
    if source.provider_mismatch {
        evidence.findings.push("provider_profile_mismatch".into());
    }
    // Stream individual finite NUMERIC values. PostgreSQL SUM itself can exceed
    // its numeric bound even when every stored row is representable.
    let mut candidates = sqlx::query_as::<_, (String, Option<BigDecimal>, Option<BigDecimal>, Option<BigDecimal>, Option<BigDecimal>)>(
        "SELECT billing_currency,billed_cost,contracted_cost,effective_cost,list_cost FROM cost_lines_candidate_tmp"
    ).fetch(&mut *conn);
    let mut normalized = Totals::default();
    while let Some((currency, billed, contracted, effective, list)) = candidates
        .try_next()
        .await
        .map_err(|source| IngestError::DatabaseError {
            operation: "stream normalized monetary candidates",
            source,
        })?
    {
        normalized.add(currency, RowAmounts([billed, contracted, effective, list]));
        if normalized.currencies.len() > 64 {
            return Err(IngestError::InvalidDelivery(
                "normalized monetary evidence exceeded its currency budget".into(),
            ));
        }
    }
    for (currency, sums) in normalized.currencies {
        let original = totals.remove(&currency).ok_or_else(|| {
            IngestError::InvalidDelivery("normalization introduced an unobserved currency".into())
        })?;
        for (((_, metric), source), sum) in MONEY.into_iter().zip(original).zip(sums) {
            if source != sum {
                return Err(IngestError::InvalidDelivery(
                    "normalization did not conserve accepted monetary values and null coverage"
                        .into(),
                ));
            }
            evidence.monetary_reconciliation.push(MonetaryProof {
                metric: metric.into(),
                currency: currency.clone(),
                input_rows: sum.rows.to_string(),
                observed_rows: sum.observed.to_string(),
                accepted_source_sum: source.sum.map(|value| value.normalized().to_string()),
                normalized_sum: sum.sum.map(|value| value.normalized().to_string()),
            });
        }
    }
    if !totals.is_empty() {
        return Err(IngestError::InvalidDelivery(
            "normalization omitted accepted monetary rows".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v15_profiles_do_not_override_older_header_hints() {
        for id in ["generic_focus", "aws_focus", "azure_focus", "gcp_focus"] {
            let profile = ExportProfile {
                id: id.into(),
                version: "1".into(),
                dataset: "cost_and_usage".into(),
                focus_version: "1.5".into(),
            };
            let evidence = observe(&["SkuPriceId".into()], Some(profile), None, 0).unwrap();
            assert_eq!(evidence.header_model_hint, "1.0");
            assert_eq!(evidence.inferred_dataset, "cost_and_usage");
        }
    }

    #[test]
    fn profiles_fail_closed_and_schema_hash_is_order_independent() {
        for (id, version, dataset, focus) in [
            ("unknown", "1", "cost_and_usage", "1.0"),
            ("aws_focus", "2", "cost_and_usage", "1.0"),
            ("aws_focus", "1", "invoice_detail", "1.0"),
            ("aws_focus", "1", "cost_and_usage", "2.0"),
        ] {
            assert!(
                ExportProfile {
                    id: id.into(),
                    version: version.into(),
                    dataset: dataset.into(),
                    focus_version: focus.into()
                }
                .validate()
                .is_err()
            );
        }
        let first = observe(&["BilledCost".into(), "ProviderName".into()], None, None, 0).unwrap();
        let second = observe(&["ProviderName".into(), "BilledCost".into()], None, None, 0).unwrap();
        assert_eq!(first.schema_sha256, second.schema_sha256);
        assert!(observe(&["BilledCost".into(), "BilledCost".into()], None, None, 0).is_err());
    }

    #[tokio::test]
    #[ignore = "requires PostgreSQL database"]
    async fn changed_money_or_null_coverage_cannot_complete_normalization() {
        let pool = costtorch_test_utils::setup_pool("trust_candidate_mismatch").await;
        let mut transaction = pool.begin().await.unwrap();
        let _ = sqlx::query("CREATE TEMP TABLE cost_lines_candidate_tmp(billing_currency text, billed_cost numeric,effective_cost numeric,list_cost numeric,contracted_cost numeric) ON COMMIT DROP").execute(&mut *transaction).await.unwrap();
        for (effective, expected) in [(Some("0.124"), "0.125"), (None, "0")] {
            let _ = sqlx::query("TRUNCATE cost_lines_candidate_tmp")
                .execute(&mut *transaction)
                .await
                .unwrap();
            let _ = sqlx::query("INSERT INTO cost_lines_candidate_tmp VALUES ('USD',0.3,$1::text::numeric,NULL,NULL)")
                .bind(effective).execute(&mut *transaction).await.unwrap();
            let mut amounts = RowAmounts::default();
            amounts.record("BilledCost", "0.3".parse().unwrap());
            amounts.record("EffectiveCost", expected.parse().unwrap());
            let mut source = AcceptedSource::default();
            source.record("USD", "AWS", None, amounts).unwrap();
            let mut evidence = observe(&[], None, None, 0).unwrap();
            assert!(
                matches!(
                    reconcile(&mut transaction, source, &mut evidence).await,
                    Err(IngestError::InvalidDelivery(message)) if message.contains("conserve")
                ),
                "expected {expected}, normalized {effective:?}"
            );
        }
    }
}
