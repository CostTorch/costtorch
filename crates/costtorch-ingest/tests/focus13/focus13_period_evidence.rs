//! Inclusive/exclusive meaning comes from explicit source periods, not timestamps alone.

use super::fixtures::{rule, status};
use costtorch_core::FocusDataset;
use costtorch_ingest::focus13::RuleStatus;
use costtorch_ingest::focus13::invoice_evidence::{
    ArtifactEncoding, EvidenceArtifact, EvidenceDocument, RowLocation,
};
use costtorch_ingest::focus13::period_evidence::{
    self, PeriodKind, SourceInterval, SourcePeriodFact,
};

fn artifact(csv: &str) -> EvidenceArtifact {
    super::fixtures::artifact("periods.csv", ArtifactEncoding::Csv, csv.as_bytes())
}

fn fact(artifact: &EvidenceArtifact, kind: PeriodKind) -> SourcePeriodFact {
    SourcePeriodFact {
        location: RowLocation {
            artifact: artifact.identity().clone(),
            row: 1,
        },
        kind,
        period: SourceInterval {
            inclusive_start: Some("2026-04-01T00:00:00Z".to_owned()),
            exclusive_end: Some("2026-05-01T00:00:00Z".to_owned()),
        },
        source: EvidenceDocument {
            reference: "source/period".to_owned(),
            sha256: "a".repeat(64),
        },
    }
}

#[test]
fn explicit_source_bounds_check_all_four_period_kinds() {
    for (kind, dataset, prefix, column) in [
        (
            PeriodKind::Billing,
            FocusDataset::CostAndUsage,
            "CAU",
            "BillingPeriod",
        ),
        (
            PeriodKind::Charge,
            FocusDataset::CostAndUsage,
            "CAU",
            "ChargePeriod",
        ),
        (
            PeriodKind::Contract,
            FocusDataset::ContractCommitment,
            "CCT",
            "ContractPeriod",
        ),
        (
            PeriodKind::ContractCommitment,
            FocusDataset::ContractCommitment,
            "CCT",
            "ContractCommitmentPeriod",
        ),
    ] {
        let loaded = artifact(&format!(
            "{column}Start,{column}End\n2026-04-01T00:00:00Z,2026-05-01T00:00:00Z\n"
        ));
        let report = period_evidence::evaluate(dataset, &loaded, &[fact(&loaded, kind)]);
        assert_eq!(
            status(&report, &format!("{prefix}-{column}Start-C-004-M")),
            RuleStatus::Passed
        );
        assert_eq!(
            status(&report, &format!("{prefix}-{column}End-C-004-M")),
            RuleStatus::Passed
        );
    }
}

#[test]
fn missing_source_or_one_missing_endpoint_stays_unknown() {
    let loaded =
        artifact("ChargePeriodStart,ChargePeriodEnd\n2026-04-01T00:00:00Z,2026-05-01T00:00:00Z\n");
    let missing = period_evidence::evaluate(FocusDataset::CostAndUsage, &loaded, &[]);
    assert_eq!(
        status(&missing, "CAU-ChargePeriodStart-C-004-M"),
        RuleStatus::Unknown
    );
    let mut source = fact(&loaded, PeriodKind::Charge);
    source.period.exclusive_end = None;
    let partial = period_evidence::evaluate(FocusDataset::CostAndUsage, &loaded, &[source]);
    assert_eq!(
        status(&partial, "CAU-ChargePeriodStart-C-004-M"),
        RuleStatus::Passed
    );
    assert_eq!(
        status(&partial, "CAU-ChargePeriodEnd-C-004-M"),
        RuleStatus::Unknown
    );
}

#[test]
fn a_shifted_bound_fails_without_rounding_long_fractions() {
    let loaded = artifact(
        "ChargePeriodStart,ChargePeriodEnd\n2026-04-01T00:00:00.0000000000000000001Z,2026-05-01T00:00:00Z\n",
    );
    let report = period_evidence::evaluate(
        FocusDataset::CostAndUsage,
        &loaded,
        &[fact(&loaded, PeriodKind::Charge)],
    );
    let start = rule(&report, "CAU-ChargePeriodStart-C-004-M");
    assert_eq!(start.status, RuleStatus::Failed);
    assert_eq!(start.rows, [1]);
    let mut source = fact(&loaded, PeriodKind::Charge);
    source.period.inclusive_start = Some("2026-04-01T00:00:00,000000000000000000100Z".to_owned());
    let equivalent = period_evidence::evaluate(FocusDataset::CostAndUsage, &loaded, &[source]);
    assert_eq!(
        status(&equivalent, "CAU-ChargePeriodStart-C-004-M"),
        RuleStatus::Passed
    );
}

#[test]
fn source_facts_require_exact_artifact_row_and_unique_kind_binding() {
    let loaded =
        artifact("ChargePeriodStart,ChargePeriodEnd\n2026-04-01T00:00:00Z,2026-05-01T00:00:00Z\n");
    let source = fact(&loaded, PeriodKind::Charge);
    for bad in [
        {
            let mut value = source.clone();
            value.location.artifact.sha256 = "b".repeat(64);
            value
        },
        {
            let mut value = source.clone();
            value.location.row = 0;
            value
        },
        {
            let mut value = source.clone();
            value.location.row = 2;
            value
        },
        {
            let mut value = source.clone();
            value.kind = PeriodKind::Contract;
            value
        },
        {
            let mut value = source.clone();
            value.source.reference.clear();
            value
        },
        {
            let mut value = source.clone();
            value.period.exclusive_end = Some("2026-03-01T00:00:00Z".to_owned());
            value
        },
    ] {
        let report = period_evidence::evaluate(FocusDataset::CostAndUsage, &loaded, &[bad]);
        assert_eq!(
            status(&report, "COSTTORCH-PeriodEvidenceShape"),
            RuleStatus::Failed
        );
        assert_ne!(
            status(&report, "CAU-ChargePeriodStart-C-004-M"),
            RuleStatus::Passed
        );
    }
    let duplicate = period_evidence::evaluate(
        FocusDataset::CostAndUsage,
        &loaded,
        &[source.clone(), source],
    );
    assert_eq!(
        status(&duplicate, "COSTTORCH-PeriodEvidenceShape"),
        RuleStatus::Failed
    );
}

#[test]
fn one_source_row_does_not_prove_another_or_duplicate_columns() {
    let loaded = artifact(
        "ChargePeriodStart,ChargePeriodEnd\n2026-04-01T00:00:00Z,2026-05-01T00:00:00Z\n2026-04-01T00:00:00Z,2026-05-01T00:00:00Z\n",
    );
    let report = period_evidence::evaluate(
        FocusDataset::CostAndUsage,
        &loaded,
        &[fact(&loaded, PeriodKind::Charge)],
    );
    assert_eq!(
        status(&report, "CAU-ChargePeriodStart-C-004-M"),
        RuleStatus::Unknown
    );
    let duplicate = artifact(
        "ChargePeriodStart,ChargePeriodStart,ChargePeriodEnd\n2026-04-01T00:00:00Z,wrong,2026-05-01T00:00:00Z\n",
    );
    let report = period_evidence::evaluate(
        FocusDataset::CostAndUsage,
        &duplicate,
        &[fact(&duplicate, PeriodKind::Charge)],
    );
    assert_eq!(
        status(&report, "COSTTORCH-PeriodEvidenceShape"),
        RuleStatus::Failed
    );
}

#[test]
fn an_explicit_empty_half_open_interval_does_not_invent_a_duration_requirement() {
    let loaded =
        artifact("ChargePeriodStart,ChargePeriodEnd\n2026-04-01T00:00:00Z,2026-04-01T00:00:00Z\n");
    let mut source = fact(&loaded, PeriodKind::Charge);
    source
        .period
        .exclusive_end
        .clone_from(&source.period.inclusive_start);
    let report = period_evidence::evaluate(FocusDataset::CostAndUsage, &loaded, &[source]);
    assert_eq!(
        status(&report, "COSTTORCH-PeriodEvidenceShape"),
        RuleStatus::Passed
    );
    assert_eq!(
        status(&report, "CAU-ChargePeriodEnd-C-004-M"),
        RuleStatus::Passed
    );
}

#[test]
fn timestamp_resource_limits_remain_unknown_and_failed_rows_dominate_missing_facts() {
    let ordinary = "ChargePeriodStart,ChargePeriodEnd\n2026-04-01T00:00:00Z,2026-05-01T00:00:00Z\n";
    let loaded = artifact(ordinary);
    let mut source = fact(&loaded, PeriodKind::Charge);
    source.period.inclusive_start = Some(format!("2026-04-01T00:00:00.{}Z", "0".repeat(65_536)));
    let report = period_evidence::evaluate(FocusDataset::CostAndUsage, &loaded, &[source]);
    assert_eq!(
        status(&report, "COSTTORCH-PeriodEvidenceShape"),
        RuleStatus::Unknown
    );
    assert_eq!(
        status(&report, "CAU-ChargePeriodStart-C-004-M"),
        RuleStatus::Unknown
    );
    let enormous = artifact(&format!(
        "ChargePeriodStart,ChargePeriodEnd\n2026-04-01T00:00:00.{}Z,2026-05-01T00:00:00Z\n",
        "0".repeat(65_536)
    ));
    let report = period_evidence::evaluate(
        FocusDataset::CostAndUsage,
        &enormous,
        &[fact(&enormous, PeriodKind::Charge)],
    );
    assert_eq!(
        status(&report, "CAU-ChargePeriodStart-C-004-M"),
        RuleStatus::Unknown
    );
    let mixed = artifact(&(ordinary.to_owned() + "2026-04-02T00:00:00Z,2026-05-01T00:00:00Z\n"));
    let mut source = fact(&mixed, PeriodKind::Charge);
    source.location.row = 2;
    let report = period_evidence::evaluate(FocusDataset::CostAndUsage, &mixed, &[source]);
    let start = rule(&report, "CAU-ChargePeriodStart-C-004-M");
    assert_eq!(start.status, RuleStatus::Failed);
    assert_eq!(start.rows, [2]);
}
