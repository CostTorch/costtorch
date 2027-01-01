//! Invoice facts must bind to original FOCUS artifacts and reconcile independently.

use super::fixtures::{amount, outcome};
use costtorch_ingest::focus13::RuleStatus;
use costtorch_ingest::focus13::invoice_evidence::*;
use sha2::{Digest, Sha256};

const TOTAL: &str = "CAU-BilledCost-C-007-M";
const TOTAL_ALIAS: &str = "CAU-InvoiceId-C-008-M";
const CURRENCY: &str = "CAU-BillingCurrency-C-005-M";
const INCLUSION: &str = "InvoiceHandling-A-001-M";
const SHAPE: &str = "COSTTORCH-InvoiceEvidenceShape";
const HEADERS: &str = "InvoiceId,BillingAccountId,InvoiceIssuerName,BillingCurrency,BilledCost,ChargeClass,BillingPeriodStart,BillingPeriodEnd\n";

fn digest(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}
fn document() -> EvidenceDocument {
    EvidenceDocument {
        reference: "source/evidence".to_owned(),
        sha256: "a".repeat(64),
    }
}
fn complete() -> Coverage {
    Coverage::Complete { basis: document() }
}
fn key(id: &str) -> InvoiceKey {
    InvoiceKey {
        issuer: "Issuer".to_owned(),
        billing_account_id: "Account".to_owned(),
        invoice_id: id.to_owned(),
        billing_currency: "USD".to_owned(),
    }
}
fn artifact(reference: &str, csv: &str) -> EvidenceArtifact {
    super::fixtures::artifact(reference, ArtifactEncoding::Csv, csv.as_bytes())
}
#[track_caller]
fn status(report: &InvoiceEvidenceReport, id: &str) -> RuleStatus {
    outcome(&report.outcomes, id).status
}

fn evidence(rows: &str, invoices: &[(&str, &str)]) -> InvoiceEvidence {
    let loaded = artifact("original.csv", &format!("{HEADERS}{rows}"));
    let identity = loaded.identity().clone();
    let invoices: Vec<_> = invoices
        .iter()
        .map(|(id, total)| SourceInvoice {
            key: key(id),
            state: InvoiceState::Issued,
            payable_amount: amount(total),
            document: document(),
            monetary_lines: Some(vec![InvoiceLine {
                id: "line".to_owned(),
                amount: amount(total),
            }]),
        })
        .collect();
    let charges = (0..loaded.table().rows.len())
        .map(|row| {
            let invoice_id = loaded.table().value(row, "InvoiceId").unwrap();
            let invoice = if invoice_id.is_empty() {
                InvoiceAssociation::NoInvoice
            } else {
                InvoiceAssociation::Invoice {
                    key: key(invoice_id),
                    line_allocation_completeness: complete(),
                    line_allocations: vec![LineAllocation {
                        line_id: "line".to_owned(),
                        amount: amount(loaded.table().value(row, "BilledCost").unwrap()),
                    }],
                }
            };
            ChargeInvoiceFact {
                artifact: identity.clone(),
                row: row + 1,
                invoice,
                payment_recipient: Some(PaymentRecipient::InvoiceIssuer),
            }
        })
        .collect();
    let coverage = invoices
        .iter()
        .map(|invoice| InvoiceCoverage {
            invoice_key: invoice.key.clone(),
            artifacts: vec![identity.clone()],
            completeness: complete(),
        })
        .collect();
    let inventory = Some(InvoiceInventory {
        scope_reference: "All invoices in source statement".to_owned(),
        accounts: vec![InvoiceAccount {
            issuer: "Issuer".to_owned(),
            billing_account_id: "Account".to_owned(),
        }],
        invoice_keys: invoices.iter().map(|invoice| invoice.key.clone()).collect(),
        completeness: complete(),
    });
    InvoiceEvidence {
        artifacts: vec![loaded],
        invoices,
        coverage,
        charges,
        inventory,
    }
}

fn single_invoice(total: &str) -> InvoiceEvidence {
    evidence(
        &format!("a,Account,Issuer,USD,{total},,,\n"),
        &[("a", total)],
    )
}

fn distinct_invoices(count: usize) -> InvoiceEvidence {
    use std::fmt::Write;
    let ids: Vec<_> = (0..count).map(|index| format!("invoice-{index}")).collect();
    let invoices: Vec<_> = ids.iter().map(|id| (id.as_str(), "1")).collect();
    let mut rows = String::new();
    for id in &ids {
        writeln!(rows, "{id},Account,Issuer,USD,1,,,").unwrap();
    }
    evidence(&rows, &invoices)
}

fn set_invoice_currency(input: &mut InvoiceEvidence, currency: &str) {
    currency.clone_into(&mut input.invoices[0].key.billing_currency);
    input.coverage[0].invoice_key = input.invoices[0].key.clone();
    input.inventory.as_mut().unwrap().invoice_keys[0] = input.invoices[0].key.clone();
    if let InvoiceAssociation::Invoice { key, .. } = &mut input.charges[0].invoice {
        currency.clone_into(&mut key.billing_currency);
    }
}

fn replace_artifact(input: &mut InvoiceEvidence, proof: EvidenceArtifact) {
    for charge in &mut input.charges {
        charge.artifact = proof.identity().clone();
    }
    for coverage in &mut input.coverage {
        coverage.artifacts = vec![proof.identity().clone()];
    }
    input.artifacts = vec![proof];
}

#[test]
fn privately_bound_artifacts_reject_hash_substitution_and_preserve_json_types() {
    let raw = b"InvoiceId\noriginal\n";
    assert!(matches!(
        EvidenceArtifact::from_bytes(
            "data.csv".to_owned(),
            ArtifactEncoding::Csv,
            raw,
            &digest(b"InvoiceId\nother\n")
        ),
        Err(ArtifactError::HashMismatch)
    ));
    let raw =
        b"{\"InvoiceId\":\"\",\"BilledCost\":1E2}\n{\"InvoiceId\":null,\"BilledCost\":1e+2}\n";
    let loaded = super::fixtures::artifact("data.ndjson", ArtifactEncoding::JsonLines, raw);
    assert!(!loaded.table().is_null(0, "InvoiceId"));
    assert!(loaded.table().is_null(1, "InvoiceId"));
    assert_eq!(loaded.table().value(0, "BilledCost"), Some("1E2"));
    assert_eq!(loaded.table().value(1, "BilledCost"), Some("1e+2"));
}

#[test]
fn gzip_binding_hashes_original_bytes_and_reads_concatenated_members() {
    use std::io::Write;
    let mut bytes = Vec::new();
    for piece in [b"InvoiceId\na\n".as_slice(), b"b\n"] {
        let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gzip.write_all(piece).unwrap();
        bytes.extend(gzip.finish().unwrap());
    }
    let loaded = super::fixtures::artifact("data.csv.gz", ArtifactEncoding::CsvGzip, &bytes);
    assert_eq!(loaded.table().rows.len(), 2);
    assert!(
        EvidenceArtifact::from_bytes(
            "data.csv.gz".to_owned(),
            ArtifactEncoding::CsvGzip,
            &bytes,
            &digest(b"InvoiceId\na\nb\n")
        )
        .is_err()
    );
}

#[test]
fn exact_totals_do_not_round_large_money_or_offset_distinct_invoice_variances() {
    let input = evidence(
        "a,Account,Issuer,USD,9007199254740993.0000000000000000001,,,\nb,Account,Issuer,USD,9,,,\n",
        &[("a", "9007199254740992.0000000000000000001"), ("b", "10")],
    );
    let report = evaluate(&input);
    assert_eq!(status(&report, TOTAL), RuleStatus::Failed);
    assert_eq!(status(&report, TOTAL_ALIAS), RuleStatus::Failed);
    assert_eq!(report.invoices[0].variance, Some(amount("1")));
    assert_eq!(report.invoices[1].variance, Some(amount("-1")));
    assert_eq!(
        report.invoices[0].locations[0].artifact,
        input.artifacts[0].identity().clone()
    );
    assert_eq!(report.invoices[1].locations[0].row, 2);
}

#[test]
fn exact_invoice_and_monetary_line_coverage_can_establish_inclusion() {
    let input = evidence(
        "a,Account,Issuer,USD,7,,,\na,Account,Issuer,USD,3,,,\n",
        &[("a", "10")],
    );
    let report = evaluate(&input);
    for id in [TOTAL, TOTAL_ALIAS, CURRENCY, INCLUSION] {
        assert_eq!(status(&report, id), RuleStatus::Passed, "{id}");
    }
    assert!(
        report
            .evidence_boundary
            .contains("not independently verified")
    );
}

#[test]
fn partial_scopes_stay_unknown_even_when_total_matches() {
    let mut input = single_invoice("10");
    input.coverage[0].completeness = Coverage::Partial;
    let report = evaluate(&input);
    assert_eq!(status(&report, TOTAL), RuleStatus::Unknown);
    assert_eq!(status(&report, INCLUSION), RuleStatus::Unknown);
    input.coverage.clear();
    assert_eq!(status(&evaluate(&input), TOTAL), RuleStatus::Unknown);
}

#[test]
fn matching_totals_without_source_lines_do_not_prove_all_charges_were_included() {
    let mut input = single_invoice("10");
    input.invoices[0].monetary_lines = None;
    let report = evaluate(&input);
    assert_eq!(status(&report, TOTAL), RuleStatus::Passed);
    assert_eq!(status(&report, INCLUSION), RuleStatus::Unknown);
    input.inventory = None;
    assert_eq!(status(&evaluate(&input), INCLUSION), RuleStatus::Unknown);
}

#[test]
fn offsetting_missing_source_lines_fail_inclusion_despite_equal_invoice_total() {
    let mut input = single_invoice("10");
    input.invoices[0].monetary_lines.as_mut().unwrap().extend([
        InvoiceLine {
            id: "missing-debit".to_owned(),
            amount: amount("5"),
        },
        InvoiceLine {
            id: "missing-credit".to_owned(),
            amount: amount("-5"),
        },
    ]);
    let report = evaluate(&input);
    assert_eq!(status(&report, TOTAL), RuleStatus::Passed);
    assert_eq!(status(&report, INCLUSION), RuleStatus::Failed);
}

#[test]
fn corrections_in_other_periods_are_included_without_invented_month_filters() {
    let input = evidence(
        "a,Account,Issuer,USD,12,,2026-01-01T00:00:00Z,2026-02-01T00:00:00Z\na,Account,Issuer,USD,-2,Correction,2026-03-01T00:00:00Z,2026-04-01T00:00:00Z\n",
        &[("a", "10")],
    );
    let report = evaluate(&input);
    assert_eq!(status(&report, TOTAL), RuleStatus::Passed);
    assert_eq!(report.invoices[0].actual, Some(amount("10")));
}

#[test]
fn invoice_nullability_follows_supplied_association_not_row_guessing() {
    let mut input = evidence(",Account,Issuer,USD,0,,,\n", &[("a", "0")]);
    let report = evaluate(&input);
    assert_eq!(status(&report, "CAU-InvoiceId-C-004-C"), RuleStatus::Passed);
    input.charges[0].invoice = InvoiceAssociation::Invoice {
        key: key("a"),
        line_allocation_completeness: Coverage::Partial,
        line_allocations: Vec::new(),
    };
    input.invoices[0].state = InvoiceState::Provisional;
    let report = evaluate(&input);
    assert_eq!(status(&report, "CAU-InvoiceId-C-005-C"), RuleStatus::Failed);
    assert_eq!(status(&report, "CAU-InvoiceId-C-007-C"), RuleStatus::Failed);
    let mut input = single_invoice("0");
    input.charges[0].invoice = InvoiceAssociation::NoInvoice;
    assert_eq!(
        status(&evaluate(&input), "CAU-InvoiceId-C-004-C"),
        RuleStatus::Failed
    );
}

#[test]
fn missing_charge_facts_do_not_infer_invoice_or_payment_associations() {
    let mut input = single_invoice("10");
    input.charges.clear();
    let report = evaluate(&input);
    for id in [
        TOTAL,
        CURRENCY,
        "CAU-InvoiceId-C-004-C",
        "CAU-InvoiceId-C-005-C",
        "CAU-BilledCost-C-005-C",
    ] {
        assert_eq!(status(&report, id), RuleStatus::Unknown, "{id}");
    }
}

#[test]
fn currency_is_checked_against_source_invoice_without_currency_conversion() {
    let mut input = single_invoice("10");
    set_invoice_currency(&mut input, "EUR");
    let report = evaluate(&input);
    assert_eq!(status(&report, CURRENCY), RuleStatus::Failed);
    assert_eq!(
        report.invoices[0].actual, None,
        "A USD charge cannot become a EUR actual total"
    );
    assert_eq!(report.invoices[0].variance, None);
}

#[test]
fn third_party_payments_require_exact_zero_billed_cost() {
    for (value, expected) in [
        ("0", RuleStatus::Passed),
        ("0.0000000000000000001", RuleStatus::Failed),
    ] {
        let mut input = single_invoice(value);
        input.charges[0].payment_recipient = Some(PaymentRecipient::ThirdParty);
        assert_eq!(
            status(&evaluate(&input), "CAU-BilledCost-C-005-C"),
            expected
        );
    }
}

#[test]
fn duplicate_or_unbound_charge_facts_fail_evidence_consistency() {
    let mut input = single_invoice("10");
    input.charges.push(input.charges[0].clone());
    assert_eq!(status(&evaluate(&input), SHAPE), RuleStatus::Failed);
    let _ = input.charges.pop();
    input.charges[0].artifact.sha256 = "b".repeat(64);
    assert_eq!(status(&evaluate(&input), SHAPE), RuleStatus::Failed);
    input.charges[0].artifact = input.artifacts[0].identity().clone();
    input.charges[0].row = 2;
    assert_eq!(status(&evaluate(&input), SHAPE), RuleStatus::Failed);
}

#[test]
fn unbounded_exact_numbers_are_unresolved_rather_than_rounded_or_expanded() {
    let input = single_invoice("1E100000");
    let report = evaluate(&input);
    assert_eq!(status(&report, TOTAL), RuleStatus::Unknown);
}

#[test]
fn reused_invoice_ids_remain_distinct_across_accounts_issuers_and_currencies() {
    let mut input = evidence(
        "a,Account,Issuer,USD,10,,,\nb,Account,Issuer,USD,20,,,\nc,Account,Issuer,USD,30,,,\nd,Account,Issuer,USD,40,,,\n",
        &[("a", "10"), ("b", "20"), ("c", "30"), ("d", "40")],
    );
    let loaded = artifact(
        "scoped.csv",
        &format!(
            "{HEADERS}same,Account,Issuer,USD,10,,,\nsame,OtherAccount,Issuer,USD,20,,,\nsame,Account,OtherIssuer,USD,30,,,\nsame,Account,Issuer,EUR,40,,,\n"
        ),
    );
    for (index, invoice) in input.invoices.iter_mut().enumerate() {
        invoice.key.invoice_id = "same".to_owned();
        if index == 1 {
            invoice.key.billing_account_id = "OtherAccount".to_owned();
        }
        if index == 2 {
            invoice.key.issuer = "OtherIssuer".to_owned();
        }
        if index == 3 {
            invoice.key.billing_currency = "EUR".to_owned();
        }
        input.coverage[index].invoice_key = invoice.key.clone();
        input.coverage[index].artifacts = vec![loaded.identity().clone()];
        input.charges[index].artifact = loaded.identity().clone();
        if let InvoiceAssociation::Invoice { key, .. } = &mut input.charges[index].invoice {
            *key = invoice.key.clone();
        }
    }
    input.artifacts = vec![loaded];
    let inventory = input.inventory.as_mut().unwrap();
    inventory.invoice_keys = input
        .invoices
        .iter()
        .map(|invoice| invoice.key.clone())
        .collect();
    inventory.accounts.extend([
        InvoiceAccount {
            issuer: "Issuer".to_owned(),
            billing_account_id: "OtherAccount".to_owned(),
        },
        InvoiceAccount {
            issuer: "OtherIssuer".to_owned(),
            billing_account_id: "Account".to_owned(),
        },
    ]);
    let report = evaluate(&input);
    assert_eq!(status(&report, TOTAL), RuleStatus::Passed);
    assert_eq!(status(&report, CURRENCY), RuleStatus::Passed);
    assert_eq!(report.invoices.len(), 4);
    assert_eq!(
        report
            .invoices
            .iter()
            .map(|invoice| invoice.actual.clone().unwrap())
            .collect::<Vec<_>>(),
        [amount("10"), amount("20"), amount("30"), amount("40")]
    );
}

#[test]
fn complete_invoice_scope_can_span_original_artifacts_and_retains_both_locations() {
    let mut input = evidence("a,Account,Issuer,USD,12,,,\n", &[("a", "10")]);
    let second = artifact(
        "later-correction.csv",
        &format!(
            "{HEADERS}a,Account,Issuer,USD,-2,Correction,2026-03-01T00:00:00Z,2026-04-01T00:00:00Z\n"
        ),
    );
    input.coverage[0].artifacts.push(second.identity().clone());
    input.charges.push(ChargeInvoiceFact {
        artifact: second.identity().clone(),
        row: 1,
        invoice: InvoiceAssociation::Invoice {
            key: key("a"),
            line_allocation_completeness: complete(),
            line_allocations: vec![LineAllocation {
                line_id: "line".to_owned(),
                amount: amount("-2"),
            }],
        },
        payment_recipient: Some(PaymentRecipient::InvoiceIssuer),
    });
    input.artifacts.push(second);
    let report = evaluate(&input);
    assert_eq!(status(&report, TOTAL), RuleStatus::Passed);
    assert_eq!(status(&report, INCLUSION), RuleStatus::Passed);
    assert_eq!(report.invoices[0].locations.len(), 2);
    assert_ne!(
        report.invoices[0].locations[0].artifact,
        report.invoices[0].locations[1].artifact
    );
    assert!(
        report.invoices[0]
            .locations
            .iter()
            .all(|location| location.row == 1)
    );
}

#[test]
fn artifact_decode_limits_apply_after_gzip_expansion() {
    use std::io::Write;
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let chunk = vec![b'x'; 1024 * 1024];
    for _ in 0..65 {
        gzip.write_all(&chunk).unwrap();
    }
    let bytes = gzip.finish().unwrap();
    assert!(matches!(
        EvidenceArtifact::from_bytes(
            "large.csv.gz".to_owned(),
            ArtifactEncoding::CsvGzip,
            &bytes,
            &digest(&bytes)
        ),
        Err(ArtifactError::Limit)
    ));
}

#[test]
fn partial_source_line_allocations_do_not_establish_or_disprove_inclusion() {
    for allocation in [Some("10"), Some("5"), None] {
        let mut input = single_invoice("10");
        if let InvoiceAssociation::Invoice {
            line_allocations,
            line_allocation_completeness,
            ..
        } = &mut input.charges[0].invoice
        {
            *line_allocation_completeness = Coverage::Partial;
            *line_allocations = allocation
                .into_iter()
                .map(|value| LineAllocation {
                    line_id: "line".to_owned(),
                    amount: amount(value),
                })
                .collect();
        }
        let report = evaluate(&input);
        assert_eq!(status(&report, TOTAL), RuleStatus::Passed);
        assert_eq!(
            status(&report, INCLUSION),
            RuleStatus::Unknown,
            "{allocation:?}"
        );
    }
}

#[test]
fn provisional_identity_is_independent_of_invoice_currency_validation() {
    let mut input = single_invoice("10");
    input.invoices[0].state = InvoiceState::Provisional;
    set_invoice_currency(&mut input, "EUR");
    let report = evaluate(&input);
    assert_eq!(status(&report, CURRENCY), RuleStatus::Failed);
    assert_eq!(status(&report, "CAU-InvoiceId-C-007-C"), RuleStatus::Passed);
}

#[test]
fn extreme_exponents_and_precision_exceed_arithmetic_budget_without_failures() {
    let large_precision = "1".repeat(10_001);
    for value in [
        "1E999999999999",
        "1E-999999999999",
        large_precision.as_str(),
    ] {
        let input = evidence(
            &format!("a,Account,Issuer,USD,{value},,,\na,Account,Issuer,USD,1E-999999999999,,,\n"),
            &[("a", value)],
        );
        let report = evaluate(&input);
        assert_eq!(status(&report, TOTAL), RuleStatus::Unknown);
        assert_eq!(status(&report, SHAPE), RuleStatus::Unknown);
        assert!(
            report.invoices.is_empty(),
            "resource limits must skip per-invoice evaluation"
        );
        assert!(
            !report
                .outcomes
                .iter()
                .any(|result| result.result.status == RuleStatus::Failed)
        );
    }
}

#[test]
fn source_line_completeness_requires_a_valid_explicit_basis() {
    let mut input = single_invoice("10");
    if let InvoiceAssociation::Invoice {
        line_allocation_completeness,
        ..
    } = &mut input.charges[0].invoice
    {
        *line_allocation_completeness = Coverage::Complete {
            basis: EvidenceDocument {
                reference: String::new(),
                sha256: "a".repeat(64),
            },
        };
    }
    assert_eq!(status(&evaluate(&input), SHAPE), RuleStatus::Failed);
}

#[test]
fn complete_coverage_cannot_omit_visible_matching_invoice_rows() {
    let mut input = single_invoice("10");
    let omitted = artifact(
        "omitted.csv",
        &format!("{HEADERS}a,Account,Issuer,USD,5,,,\n"),
    );
    input.charges.push(ChargeInvoiceFact {
        artifact: omitted.identity().clone(),
        row: 1,
        invoice: InvoiceAssociation::NoInvoice,
        payment_recipient: Some(PaymentRecipient::InvoiceIssuer),
    });
    input.artifacts.push(omitted);
    let report = evaluate(&input);
    assert_eq!(status(&report, SHAPE), RuleStatus::Failed);
    assert_eq!(status(&report, TOTAL), RuleStatus::Unknown);
}

#[test]
fn issued_invoice_inclusion_does_not_require_provisional_source_lines() {
    let mut input = evidence(
        "a,Account,Issuer,USD,10,,,\nb,Account,Issuer,USD,20,,,\n",
        &[("a", "10"), ("b", "20")],
    );
    input.invoices[1].state = InvoiceState::Provisional;
    input.invoices[1].monetary_lines = None;
    let report = evaluate(&input);
    assert_eq!(status(&report, TOTAL), RuleStatus::Passed);
    assert_eq!(status(&report, INCLUSION), RuleStatus::Passed);
    input.invoices[0].state = InvoiceState::Provisional;
    assert_eq!(
        status(&evaluate(&input), INCLUSION),
        RuleStatus::NotApplicable
    );
}

#[test]
fn complete_empty_mapping_for_zero_row_does_not_invent_a_missing_monetary_charge() {
    let mut input = evidence(
        "a,Account,Issuer,USD,10,,,\na,Account,Issuer,USD,0,,,\n",
        &[("a", "10")],
    );
    if let InvoiceAssociation::Invoice {
        line_allocations, ..
    } = &mut input.charges[1].invoice
    {
        line_allocations.clear();
    }
    let report = evaluate(&input);
    assert_eq!(status(&report, TOTAL), RuleStatus::Passed);
    assert_eq!(status(&report, INCLUSION), RuleStatus::Passed);
}

#[test]
fn cloned_verified_handles_share_the_same_immutable_table() {
    let original = artifact("source.csv", "InvoiceId\na\n");
    let cloned = original.clone();
    assert!(std::ptr::eq(original.table(), cloned.table()));
}

#[test]
fn explicit_no_invoice_rows_make_invoice_totals_inapplicable() {
    let mut input = evidence(",Account,Issuer,USD,0,,,\n", &[]);
    for completeness in [complete(), Coverage::Partial] {
        input.inventory.as_mut().unwrap().completeness = completeness.clone();
        let report = evaluate(&input);
        assert_eq!(status(&report, SHAPE), RuleStatus::Passed);
        assert_eq!(status(&report, TOTAL), RuleStatus::NotApplicable);
        assert_eq!(status(&report, TOTAL_ALIAS), RuleStatus::NotApplicable);
        assert_eq!(
            status(&report, INCLUSION),
            if matches!(completeness, Coverage::Partial) {
                RuleStatus::Unknown
            } else {
                RuleStatus::NotApplicable
            }
        );
    }
}

#[test]
fn an_empty_invoice_list_does_not_establish_missing_association_facts() {
    let mut input = evidence(",Account,Issuer,USD,0,,,\n", &[]);
    input.charges.clear();
    assert_eq!(status(&evaluate(&input), TOTAL), RuleStatus::Unknown);
    let mut input = evidence("unexpected,Account,Issuer,USD,0,,,\n", &[]);
    input.charges[0].invoice = InvoiceAssociation::NoInvoice;
    let report = evaluate(&input);
    assert_eq!(status(&report, TOTAL), RuleStatus::Unknown);
    assert_eq!(status(&report, "CAU-InvoiceId-C-004-C"), RuleStatus::Failed);
}

#[test]
fn absent_invoice_column_or_json_empty_string_cannot_prove_no_invoice() {
    for (encoding, raw) in [
        (
            ArtifactEncoding::Csv,
            "BillingAccountId,InvoiceIssuerName,BillingCurrency,BilledCost\nAccount,Issuer,USD,0\n",
        ),
        (
            ArtifactEncoding::JsonLines,
            "{\"InvoiceId\":\"\",\"BillingAccountId\":\"Account\",\"InvoiceIssuerName\":\"Issuer\",\"BillingCurrency\":\"USD\",\"BilledCost\":0}\n",
        ),
    ] {
        let mut input = evidence(",Account,Issuer,USD,0,,,\n", &[]);
        let proof = super::fixtures::artifact("original", encoding, raw.as_bytes());
        input.charges[0].artifact = proof.identity().clone();
        input.artifacts = vec![proof];
        assert_eq!(status(&evaluate(&input), TOTAL), RuleStatus::Unknown);
    }
}

#[test]
fn invoice_cross_product_work_is_bounded_before_totals_are_evaluated() {
    let input = distinct_invoices(512);
    let report = evaluate(&input);
    assert_eq!(status(&report, SHAPE), RuleStatus::Unknown);
    assert!(
        report.invoices.is_empty(),
        "the resource guard must run before per-invoice totals"
    );
    assert!(
        outcome(&report.outcomes, SHAPE)
            .message
            .contains("work budget")
    );
    for id in [TOTAL, TOTAL_ALIAS, INCLUSION, CURRENCY] {
        assert_eq!(status(&report, id), RuleStatus::Unknown, "{id}");
    }
}

#[test]
fn source_line_lookup_products_are_guarded_before_allocation_comparisons() {
    let rows = "a,Account,Issuer,USD,128,,,\n".repeat(128);
    let mut input = evidence(&rows, &[("a", "16384")]);
    input.invoices[0].monetary_lines = Some(
        (0..128)
            .map(|index| InvoiceLine {
                id: format!("line-{index}"),
                amount: amount("128"),
            })
            .collect(),
    );
    for fact in &mut input.charges {
        if let InvoiceAssociation::Invoice {
            line_allocations, ..
        } = &mut fact.invoice
        {
            *line_allocations = (0..128)
                .map(|index| LineAllocation {
                    line_id: format!("line-{index}"),
                    amount: amount("1"),
                })
                .collect();
        }
    }
    let report = evaluate(&input);
    assert_eq!(status(&report, SHAPE), RuleStatus::Unknown);
    assert!(report.invoices.is_empty());
}

#[test]
fn long_compared_header_names_count_towards_invoice_work_budget() {
    let mut input = single_invoice("1");
    let raw = format!(
        "{}{}\na,Account,Issuer,USD,1,,,,\n",
        HEADERS.trim_end(),
        ",".to_owned() + &"x".repeat(100_000)
    );
    let proof = artifact("original.csv", &raw);
    replace_artifact(&mut input, proof);
    let report = evaluate(&input);
    assert_eq!(status(&report, SHAPE), RuleStatus::Unknown);
    assert!(report.invoices.is_empty());
}

fn standard_width_thousand_row_evidence(description: &str) -> InvoiceEvidence {
    const STANDARD_HEADERS: &str = "AllocatedMethodId,AllocatedMethodDetails,AllocatedResourceId,AllocatedResourceName,AllocatedTags,AvailabilityZone,BilledCost,BillingAccountId,BillingAccountName,BillingAccountType,BillingCurrency,BillingPeriodEnd,BillingPeriodStart,CapacityReservationId,CapacityReservationStatus,ChargeCategory,ChargeClass,ChargeDescription,ChargeFrequency,ChargePeriodEnd,ChargePeriodStart,CommitmentDiscountCategory,CommitmentDiscountId,CommitmentDiscountName,CommitmentDiscountQuantity,CommitmentDiscountStatus,CommitmentDiscountType,CommitmentDiscountUnit,ConsumedQuantity,ConsumedUnit,ContractApplied,ContractedCost,ContractedUnitPrice,EffectiveCost,HostProviderName,InvoiceId,InvoiceIssuerName,ListCost,ListUnitPrice,PricingCategory,PricingCurrency,PricingCurrencyContractedUnitPrice,PricingCurrencyEffectiveCost,PricingCurrencyListUnitPrice,PricingQuantity,PricingUnit,ProviderName,PublisherName,RegionId,RegionName,ResourceId,ResourceName,ResourceType,ServiceProviderName,ServiceCategory,ServiceName,ServiceSubcategory,SkuId,SkuMeter,SkuPriceDetails,SkuPriceId,SubAccountId,SubAccountName,SubAccountType,Tags,x_SourceChargeId";
    let mut input = evidence(
        &"a,Account,Issuer,USD,1,,,\n".repeat(1000),
        &[("a", "1000")],
    );
    let headers: Vec<_> = STANDARD_HEADERS.split(',').collect();
    assert_eq!(headers.len(), 66);
    let mut writer = csv::Writer::from_writer(Vec::new());
    writer.write_record(&headers).unwrap();
    for row in 0..input.artifacts[0].table().rows.len() {
        writer
            .write_record(headers.iter().map(|column| {
                if *column == "ChargeDescription" {
                    description
                } else {
                    input.artifacts[0]
                        .table()
                        .value(row, column)
                        .unwrap_or_default()
                }
            }))
            .unwrap();
    }
    replace_artifact(
        &mut input,
        super::fixtures::artifact(
            "original.csv",
            ArtifactEncoding::Csv,
            &writer.into_inner().unwrap(),
        ),
    );
    input
}

#[test]
fn standard_width_thousand_row_invoice_reconciles_with_complete_source_evidence() {
    let report = evaluate(&standard_width_thousand_row_evidence(""));
    for id in [SHAPE, TOTAL, TOTAL_ALIAS, INCLUSION, CURRENCY] {
        assert_eq!(status(&report, id), RuleStatus::Passed, "{id}");
    }
    assert_eq!(report.invoices[0].actual, Some(amount("1000")));
    assert_eq!(report.invoices[0].locations.len(), 1000);
}

#[test]
fn unrelated_cell_bytes_are_inspected_without_becoming_invoice_key_comparisons() {
    let input = standard_width_thousand_row_evidence(&"Description".repeat(410));
    let report = evaluate(&input);
    assert_eq!(status(&report, SHAPE), RuleStatus::Passed);
    assert_eq!(status(&report, TOTAL), RuleStatus::Passed);
    assert_eq!(status(&report, INCLUSION), RuleStatus::Passed);
}

#[test]
fn long_original_invoice_key_cells_count_as_repeated_comparison_work() {
    for column in [
        "InvoiceId",
        "InvoiceIssuerName",
        "BillingAccountId",
        "BillingCurrency",
    ] {
        let mut input = distinct_invoices(32);
        let table = input.artifacts[0].table();
        let position = table
            .headers
            .iter()
            .position(|name| name == column)
            .unwrap();
        let mut records = table.rows.clone();
        records[0][position] = "X".repeat(1024 * 1024);
        let mut writer = csv::Writer::from_writer(Vec::new());
        writer.write_record(&table.headers).unwrap();
        for row in records {
            writer.write_record(&row).unwrap();
        }
        replace_artifact(
            &mut input,
            super::fixtures::artifact(
                "original.csv",
                ArtifactEncoding::Csv,
                &writer.into_inner().unwrap(),
            ),
        );
        let report = evaluate(&input);
        assert_eq!(status(&report, SHAPE), RuleStatus::Unknown, "{column}");
        assert!(report.invoices.is_empty(), "{column}");
        assert_eq!(status(&report, TOTAL), RuleStatus::Unknown, "{column}");
    }
}
