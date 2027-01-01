//! FOCUS CSV properties: versioned fields, nulls, round trips and exact values.

use costtorch_core::FocusRecord;
use costtorch_ingest::focus_csv::parse_focus_csv;
use proptest::prelude::*;
use std::io::Write;

// Keep the file-based parser under test, not just its in-memory counterpart.
fn parse_file(prefix: &str, csv: &str) -> Vec<FocusRecord> {
    let mut file = tempfile::NamedTempFile::with_prefix(prefix).unwrap();
    file.write_all(csv.as_bytes()).unwrap();
    file.flush().unwrap();
    parse_focus_csv(file.path()).unwrap().records
}

// The parser interprets an exact uppercase NULL as an absent CSV field.
// Generate present values for round trips; missing values have separate tests.
fn present(pattern: &'static str) -> impl Strategy<Value = String> {
    pattern.prop_filter("reserved CSV null marker", |value| value != "NULL")
}

proptest! {
    #[test]
    fn proptest_minimal_csv_always_parses(
        provider in present(r"[A-Z][A-Za-z0-9 ]{1,20}"),
        account in r"[0-9]{6,15}",
        year in 2020u32..2030u32,
        month in 1u32..13u32,
        cost in r"[0-9]{1,6}\.[0-9]{1,5}",
    ) {
        let period_start = format!("{year:04}-{month:02}-01 00:00:00");
        let period_end = format!("{year:04}-{month:02}-28 00:00:00");
        let csv = format!(
            "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,ChargeCategory,EffectiveCost\n\
            {provider},{account},USD,{period_start},{period_end},Usage,{cost}\n"
        );
        let records = parse_file("proptest_minimal", &csv);
        prop_assert!(records.len() == 1);
        prop_assert_eq!(&records[0].provider_name, &provider);
        prop_assert_eq!(&records[0].billing_account_id, &account);
        prop_assert!(records[0].effective_cost.is_some());
    }

    #[test]
    fn proptest_serialization_roundtrip(
        provider in present(r"[A-Z][A-Za-z0-9 ]{1,20}"),
        account in r"[0-9]{6,15}",
        cost in r"[0-9]{1,6}\.[0-9]{1,5}",
    ) {
        let csv = format!(
            "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,ChargeCategory,EffectiveCost\n\
            {provider},{account},USD,2024-09-01 00:00:00,2024-10-01 00:00:00,Usage,{cost}\n"
        );
        let records = parse_file("proptest_rt", &csv);
        prop_assert_eq!(records.len(), 1);
        let rec = &records[0];
        let json = serde_json::to_string(rec).unwrap();
        let rec2: FocusRecord = serde_json::from_str(&json).unwrap();
        prop_assert_eq!(&rec2.provider_name, &rec.provider_name);
        prop_assert_eq!(&rec2.billing_account_id, &rec.billing_account_id);
        prop_assert_eq!(rec2.fingerprint_source(), rec.fingerprint_source());
    }

    #[test]
    fn proptest_extended_attributes_from_unknown_columns(
        custom_val in present(r"[a-zA-Z0-9_ ]{1,20}"),
        custom_val2 in present(r"[a-zA-Z0-9_ ]{1,20}"),
    ) {
        let csv = format!(
            "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,ChargeCategory,EffectiveCost,CustomX,CustomY\n\
            AWS,123456789012,USD,2024-09-01 00:00:00,2024-10-01 00:00:00,Usage,1.50,{custom_val},{custom_val2}\n"
        );
        let records = parse_file("proptest_ext", &csv);
        prop_assert!(records.len() == 1);
        let ext = &records[0].extended_attributes;
        prop_assert_eq!(&ext["CustomX"], &custom_val);
        prop_assert_eq!(&ext["CustomY"], &custom_val2);
    }

    #[test]
    fn proptest_tags_json_roundtrip(
        tag_key in r"[a-z][a-z0-9_]{1,10}",
        tag_val in r"[a-z][a-z0-9_]{0,10}",
    ) {
        let tags_json = format!("{{\"{tag_key}\": \"{tag_val}\"}}");
        let mut wtr = csv::Writer::from_writer(Vec::new());
        wtr.write_record(["ProviderName", "BillingAccountId", "BillingCurrency",
            "BillingPeriodStart", "BillingPeriodEnd",
            "ChargeCategory", "EffectiveCost", "Tags"]).unwrap();
        wtr.write_record(["AWS", "123456789012", "USD",
            "2024-09-01 00:00:00", "2024-10-01 00:00:00",
            "Usage", "1.50", &tags_json]).unwrap();
        let csv = String::from_utf8(wtr.into_inner().unwrap()).unwrap();

        let records = parse_file("proptest_tags", &csv);
        prop_assert!(records.len() == 1);
        prop_assert_eq!(records[0].tags.get(&tag_key).unwrap(), &tag_val);
    }

    #[test]
    fn proptest_many_rows(
        n in 1u32..100u32,
        provider in present(r"[A-Z][A-Za-z0-9 ]{1,20}"),
        cost in r"[0-9]{1,4}\.[0-9]{2}",
    ) {
        let mut csv = String::from(
            "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,ChargeCategory,EffectiveCost\n"
        );
        for i in 0..n {
            let row = format!(
                "{provider},{i:012},USD,2024-09-01 00:00:00,2024-10-01 00:00:00,Usage,{cost}\n"
            );
            csv.push_str(&row);
        }
        let records = parse_file("proptest_many", &csv);
        prop_assert_eq!(records.len(), n as usize);
    }

    #[test]
    fn proptest_rfc3339_datetime(
        provider in present(r"[A-Z][A-Za-z0-9 ]{1,20}"),
        account in r"[0-9]{6,15}",
    ) {
        let csv = format!(
            "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,ChargeCategory,EffectiveCost\n\
            {provider},{account},USD,2024-09-01T00:00:00Z,2024-10-01T00:00:00Z,Usage,1.00\n"
        );
        let records = parse_file("proptest_rfc", &csv);
        prop_assert!(records.len() == 1);
    }
}

// FOCUS 1.2 — Charge period property tests

proptest! {
    /// FOCUS 1.2 CSV with ChargePeriodStart/End parses correctly and
    /// populates both billing_period and charge_period fields.
    #[test]
    fn proptest_v12_charge_period_fields(
        provider in present(r"[A-Z][A-Za-z0-9 ]{1,20}"),
        account in r"[0-9]{6,15}",
        cost in r"[0-9]{1,6}\.[0-9]{1,5}",
        charge_start_hour in 0u32..23u32,
        charge_duration in 1u32..6u32,
    ) {
        let end_h = charge_start_hour + charge_duration.min(23 - charge_start_hour);

        let csv = format!(
            "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,ChargeCategory,EffectiveCost,ChargePeriodStart,ChargePeriodEnd\n\
            {provider},{account},USD,2024-09-01 00:00:00,2024-10-01 00:00:00,Usage,{cost},2024-09-15T{charge_start_hour:02}:00:00Z,2024-09-15T{end_h:02}:00:00Z\n"
        );
        let records = parse_file("proptest_v12_cp", &csv);
        prop_assert!(records.len() == 1, "Should parse exactly one record");
        let rec = &records[0];

        // billing_period is always populated (DateTime<Utc>, not Option)
        // charge_period should be populated
        prop_assert!(rec.charge_period_start.is_some(), "charge_period_start should be set");
        prop_assert!(rec.charge_period_end.is_some(), "charge_period_end should be set");

        // charge_period should be different from billing_period (hourly vs monthly)
        let cp_start = rec.charge_period_start.unwrap();
        prop_assert!(cp_start >= rec.billing_period_start, "charge_period_start should be >= billing_period_start");
    }

    /// FOCUS 1.2: charge period with RFC3339 and space-separated datetime formats both parse.
    #[test]
    fn proptest_v12_charge_period_datetime_formats(
        provider in present(r"[A-Z][A-Za-z0-9 ]{1,20}"),
        account in r"[0-9]{6,15}",
        cost in r"[0-9]{1,5}\.[0-9]{2}",
        hour in 0u32..24u32,
    ) {
        // Space-separated format
        let csv_space = format!(
            "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,ChargeCategory,EffectiveCost,ChargePeriodStart,ChargePeriodEnd\n\
            {provider},{account},USD,2024-09-01 00:00:00,2024-10-01 00:00:00,Usage,{cost},2024-09-15 {hour:02}:00:00,2024-09-15 {hour:02}:59:59\n"
        );
        let records_space = parse_file("proptest_v12_space", &csv_space);
        prop_assert!(records_space.len() == 1);
        prop_assert!(records_space[0].charge_period_start.is_some());

        // RFC3339 format
        let csv_rfc = format!(
            "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,ChargeCategory,EffectiveCost,ChargePeriodStart,ChargePeriodEnd\n\
            {provider},{account},USD,2024-09-01T00:00:00Z,2024-10-01T00:00:00Z,Usage,{cost},2024-09-15T{hour:02}:00:00Z,2024-09-15T{hour:02}:59:59Z\n"
        );
        let records_rfc = parse_file("proptest_v12_rfc", &csv_rfc);
        prop_assert!(records_rfc.len() == 1);
        prop_assert!(records_rfc[0].charge_period_start.is_some());
    }

    /// FOCUS 1.2: CSV without ChargePeriodStart/End produces records with None charge_period.
    #[test]
    fn proptest_v12_missing_charge_period_is_none(
        provider in present(r"[A-Z][A-Za-z0-9 ]{1,20}"),
        account in r"[0-9]{6,15}",
        cost in r"[0-9]{1,5}\.[0-9]{2}",
    ) {
        let csv = format!(
            "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,ChargeCategory,EffectiveCost\n\
            {provider},{account},USD,2024-09-01 00:00:00,2024-10-01 00:00:00,Usage,{cost}\n"
        );
        let records = parse_file("proptest_v12_none", &csv);
        prop_assert!(records.len() == 1);
        prop_assert!(records[0].charge_period_start.is_none());
        prop_assert!(records[0].charge_period_end.is_none());
    }

    /// FOCUS 1.2: ChargePeriodStart without ChargePeriodEnd still parses,
    /// with only the start field populated.
    #[test]
    fn proptest_v12_partial_charge_period(
        provider in present(r"[A-Z][A-Za-z0-9 ]{1,20}"),
        account in r"[0-9]{6,15}",
        cost in r"[0-9]{1,5}\.[0-9]{2}",
    ) {
        let csv = format!(
            "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,ChargeCategory,EffectiveCost,ChargePeriodStart\n\
            {provider},{account},USD,2024-09-01 00:00:00,2024-10-01 00:00:00,Usage,{cost},2024-09-15T10:00:00Z\n"
        );
        let records = parse_file("proptest_v12_partial", &csv);
        prop_assert!(records.len() == 1);
        prop_assert!(records[0].charge_period_start.is_some());
        // charge_period_end is None when only start is provided
        prop_assert!(records[0].charge_period_end.is_none());
    }

    /// FOCUS 1.2: Many rows with varying charge periods all parse.
    #[test]
    fn proptest_v12_many_charge_periods(
        n in 1u32..50u32,
        provider in present(r"[A-Z][A-Za-z0-9 ]{1,20}"),
        cost in r"[0-9]{1,4}\.[0-9]{2}",
    ) {
        let mut csv = String::from(
            "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,ChargeCategory,EffectiveCost,ChargePeriodStart,ChargePeriodEnd\n"
        );
        for i in 0..n {
            let row = format!(
                "{provider},{i:012},USD,2024-09-01 00:00:00,2024-10-01 00:00:00,Usage,{cost},2024-09-{day:02}T10:00:00Z,2024-09-{day:02}T11:00:00Z\n",
                day = (i % 28) + 1
            );
            csv.push_str(&row);
        }
        let records = parse_file("proptest_v12_many", &csv);
        prop_assert_eq!(records.len(), n as usize);
        // All records should have charge_period_start
        for rec in records {
            prop_assert!(rec.charge_period_start.is_some(), "charge_period_start should be set for all records");
            prop_assert!(rec.charge_period_end.is_some(), "charge_period_end should be set for all records");
        }
    }
}

// FOCUS 1.3 — ServiceProviderName (no ProviderName/BillingAccountId)

proptest! {
    /// A service provider name does not replace the required billing account.
    #[test]
    fn proptest_v13_service_provider_name_only(
        provider in present(r"[A-Z][A-Za-z0-9 ]{1,20}"),
        cost in r"[0-9]{1,6}\.[0-9]{1,5}",
    ) {
        let csv = format!(
            "ServiceProviderName,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,ChargeCategory,EffectiveCost\n\
            {provider},USD,2024-09-01 00:00:00,2024-10-01 00:00:00,Usage,{cost}\n"
        );
        let records = parse_file("proptest_v13_sp", &csv);
        prop_assert!(records.is_empty(), "Rows without BillingAccountId should be skipped by the Rust parser");
    }

    /// Both names are reserved; the service provider takes precedence.
    #[test]
    fn proptest_v13_both_provider_names(
        provider in present(r"[A-Z][A-Za-z0-9 ]{1,20}"),
        sp_name in present(r"[A-Z][A-Za-z0-9 ]{1,20}"),
        account in r"[0-9]{6,15}",
        cost in r"[0-9]{1,6}\.[0-9]{1,5}",
    ) {
        let csv = format!(
            "ProviderName,ServiceProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,ChargeCategory,EffectiveCost\n\
            {provider},{sp_name},{account},USD,2024-09-01 00:00:00,2024-10-01 00:00:00,Usage,{cost}\n"
        );
        let records = parse_file("proptest_v13_both", &csv);
        prop_assert!(records.len() == 1);
        // ServiceProviderName takes priority when both are present
        prop_assert_eq!(&records[0].provider_name, &sp_name);
        let ext = &records[0].extended_attributes;
        prop_assert!(ext.get("ServiceProviderName").is_none(),
            "ServiceProviderName is a known column, should not appear in extended_attributes");
    }

    /// FOCUS 1.3 Vercel-style: ServiceProviderName with BillingAccountId but no ProviderName.
    /// Tests that ServiceProviderName fallback works in the Rust parser.
    #[test]
    fn proptest_v13_vercel_style_with_billing_account(
        sp_name in present(r"[A-Z][A-Za-z0-9 ]{1,20}"),
        account in r"[0-9]{6,15}",
        cost in r"[0-9]{1,6}\.[0-9]{1,5}",
    ) {
        // Vercel CSV that DOES include BillingAccountId
        let csv = format!(
            "BillingAccountId,ServiceProviderName,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,ChargeCategory,EffectiveCost\n\
            {account},{sp_name},USD,2024-09-01 00:00:00,2024-10-01 00:00:00,Usage,{cost}\n"
        );
        let records = parse_file("proptest_v13_vercel", &csv);
        prop_assert!(records.len() == 1, "ServiceProviderName supplies the provider");
        prop_assert_eq!(&records[0].provider_name, &sp_name);
        prop_assert_eq!(&records[0].billing_account_id, &account);
    }
}

// FOCUS 1.3 — Commitment discount property tests

proptest! {
    /// Commitment discount fields (type, category, status, quantity, unit) parse correctly.
    #[test]
    fn proptest_v13_commitment_discount_fields(
        commit_type in present(r"[A-Za-z ]{3,30}"),
        commit_category in present(r"[A-Za-z ]{3,30}"),
        commit_status in present(r"[A-Za-z ]{3,20}"),
        quantity in r"[0-9]{1,6}",
        unit in present(r"[A-Za-z/ ]{2,20}"),
        cost in r"[0-9]{1,5}\.[0-9]{2}",
    ) {
        let csv = format!(
            "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,ChargeCategory,EffectiveCost,CommitmentDiscountType,CommitmentDiscountCategory,CommitmentDiscountStatus,CommitmentDiscountQuantity,CommitmentDiscountUnit\n\
            AWS,123456789012,USD,2024-09-01 00:00:00,2024-10-01 00:00:00,Usage,{cost},{commit_type},{commit_category},{commit_status},{quantity},{unit}\n"
        );
        let records = parse_file("proptest_commit", &csv);
        prop_assert!(records.len() == 1);
        let rec = &records[0];
        prop_assert_eq!(rec.commitment_discount_type.as_deref(), Some(commit_type.as_str()));
        prop_assert_eq!(rec.commitment_discount_category.as_deref(), Some(commit_category.as_str()));
        prop_assert_eq!(rec.commitment_discount_status.as_deref(), Some(commit_status.as_str()));
        prop_assert!(rec.commitment_discount_quantity.is_some());
        prop_assert_eq!(rec.commitment_discount_unit.as_deref(), Some(unit.as_str()));
    }

    /// Commitment discount fields with NULL/empty values become None.
    #[test]
    fn proptest_v13_commitment_discount_null_values(
        cost in r"[0-9]{1,5}\.[0-9]{2}",
    ) {
        let csv = format!(
            "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,ChargeCategory,EffectiveCost,CommitmentDiscountId,CommitmentDiscountType,CommitmentDiscountCategory\n\
            AWS,123456789012,USD,2024-09-01 00:00:00,2024-10-01 00:00:00,Usage,{cost},NULL,NULL,NULL\n"
        );
        let records = parse_file("proptest_commit_null", &csv);
        prop_assert!(records.len() == 1);
        let rec = &records[0];
        prop_assert!(rec.commitment_discount_id.is_none());
        prop_assert!(rec.commitment_discount_type.is_none());
        prop_assert!(rec.commitment_discount_category.is_none());
    }

    /// Empty commitment discount fields become None.
    #[test]
    fn proptest_v13_commitment_discount_empty_values(
        cost in r"[0-9]{1,5}\.[0-9]{2}",
    ) {
        let csv = format!(
            "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,ChargeCategory,EffectiveCost,CommitmentDiscountId,CommitmentDiscountType\n\
            AWS,123456789012,USD,2024-09-01 00:00:00,2024-10-01 00:00:00,Usage,{cost},,\n"
        );
        let records = parse_file("proptest_commit_empty", &csv);
        prop_assert!(records.len() == 1);
        prop_assert!(records[0].commitment_discount_id.is_none());
        prop_assert!(records[0].commitment_discount_type.is_none());
    }
}

// FOCUS 1.3 — Capacity reservation property tests

proptest! {
    /// Capacity reservation fields (id, name, status) parse correctly.
    #[test]
    fn proptest_v13_capacity_reservation_fields(
        capres_id in r"[a-z0-9-]{3,30}",
        capres_name in present(r"[A-Za-z ]{3,40}"),
        capres_status in r"(Utilized|Unused|Pending|Cancelled)",
        cost in r"[0-9]{1,5}\.[0-9]{2}",
    ) {
        let csv = format!(
            "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,ChargeCategory,EffectiveCost,CapacityReservationId,CapacityReservationName,CapacityReservationStatus\n\
            Azure,az-prod,USD,2024-09-01 00:00:00,2024-10-01 00:00:00,Usage,{cost},{capres_id},{capres_name},{capres_status}\n"
        );
        let records = parse_file("proptest_capres", &csv);
        prop_assert!(records.len() == 1);
        let rec = &records[0];
        prop_assert_eq!(rec.capacity_reservation_id.as_deref(), Some(capres_id.as_str()));
        prop_assert_eq!(rec.capacity_reservation_name.as_deref(), Some(capres_name.as_str()));
        prop_assert_eq!(rec.capacity_reservation_status.as_deref(), Some(capres_status.as_str()));
    }

    /// Empty capacity reservation fields become None.
    #[test]
    fn proptest_v13_capacity_reservation_empty(
        cost in r"[0-9]{1,5}\.[0-9]{2}",
    ) {
        let csv = format!(
            "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,ChargeCategory,EffectiveCost,CapacityReservationId,CapacityReservationName,CapacityReservationStatus\n\
            Azure,az-prod,USD,2024-09-01 00:00:00,2024-10-01 00:00:00,Usage,{cost},,,\n"
        );
        let records = parse_file("proptest_capres_empty", &csv);
        prop_assert!(records.len() == 1);
        prop_assert!(records[0].capacity_reservation_id.is_none());
        prop_assert!(records[0].capacity_reservation_name.is_none());
        prop_assert!(records[0].capacity_reservation_status.is_none());
    }
}

// FOCUS 1.3 — Allocation property tests

proptest! {
    /// Allocation fields (resource_id, resource_name, method_id) parse correctly.
    #[test]
    fn proptest_v13_allocation_fields(
        alloc_id in r"[a-z0-9-]{3,30}",
        alloc_name in present(r"[A-Za-z ]{3,40}"),
        alloc_method in r"(proportional|even|weighted)",
        cost in r"[0-9]{1,5}\.[0-9]{2}",
    ) {
        let csv = format!(
            "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,ChargeCategory,EffectiveCost,AllocatedResourceId,AllocatedResourceName,AllocatedMethodId\n\
            Azure,az-prod,USD,2024-09-01 00:00:00,2024-10-01 00:00:00,Usage,{cost},{alloc_id},{alloc_name},{alloc_method}\n"
        );
        let records = parse_file("proptest_alloc", &csv);
        prop_assert!(records.len() == 1);
        let rec = &records[0];
        prop_assert_eq!(rec.allocated_resource_id.as_deref(), Some(alloc_id.as_str()));
        prop_assert_eq!(rec.allocated_resource_name.as_deref(), Some(alloc_name.as_str()));
        prop_assert_eq!(rec.allocated_method_id.as_deref(), Some(alloc_method.as_str()));
    }

    /// Empty allocation fields become None.
    #[test]
    fn proptest_v13_allocation_empty(
        cost in r"[0-9]{1,5}\.[0-9]{2}",
    ) {
        let csv = format!(
            "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,ChargeCategory,EffectiveCost,AllocatedResourceId,AllocatedResourceName,AllocatedMethodId\n\
            AWS,aws-prod,USD,2024-09-01 00:00:00,2024-10-01 00:00:00,Usage,{cost},,,\n"
        );
        let records = parse_file("proptest_alloc_empty", &csv);
        prop_assert!(records.len() == 1);
        prop_assert!(records[0].allocated_resource_id.is_none());
        prop_assert!(records[0].allocated_resource_name.is_none());
        prop_assert!(records[0].allocated_method_id.is_none());
    }
}

// FOCUS 1.3 — Host provider and sub-account property tests

proptest! {
    /// HostProviderName and SubAccount fields parse correctly.
    #[test]
    fn proptest_v13_host_provider_and_sub_account(
        host_provider in r"[A-Za-z ]{5,40}",
        sub_id in r"[0-9]{5,20}",
        sub_name in r"[a-z-]{3,30}",
        sub_type in r"[A-Za-z]{3,20}",
        cost in r"[0-9]{1,5}\.[0-9]{2}",
    ) {
        let csv = format!(
            "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,ChargeCategory,EffectiveCost,HostProviderName,SubAccountId,SubAccountName,SubAccountType\n\
            Databricks,dbx-001,USD,2024-09-01 00:00:00,2024-10-01 00:00:00,Usage,{cost},{host_provider},{sub_id},{sub_name},{sub_type}\n"
        );
        let records = parse_file("proptest_host_sub", &csv);
        prop_assert!(records.len() == 1);
        let rec = &records[0];
        prop_assert_eq!(rec.host_provider_name.as_deref(), Some(host_provider.as_str()));
        prop_assert_eq!(rec.sub_account_id.as_deref(), Some(sub_id.as_str()));
        prop_assert_eq!(rec.sub_account_name.as_deref(), Some(sub_name.as_str()));
        // SubAccountType is a known FOCUS column but not mapped to FocusRecord;
        // silently dropped by the Rust parser (handled by COPY pipeline).
        let ext = &records[0].extended_attributes;
        prop_assert!(ext.get("SubAccountType").is_none(),
            "SubAccountType is a known column, should not appear in extended_attributes");
    }
}

// FOCUS 1.3 — SKU price details property tests

proptest! {
    /// SkuPriceDetails is a reserved column, not a provider extension.
    #[test]
    fn proptest_v13_sku_price_details_json(
        key1 in r"[a-z_]{3,15}",
        val1 in r"[a-z]{2,10}",
        cost in r"[0-9]{1,5}\.[0-9]{2}",
    ) {
        let details = format!("{{\"{key1}\": \"{val1}\"}}");
        let mut wtr = csv::Writer::from_writer(Vec::new());
        wtr.write_record([
            "ProviderName", "BillingAccountId", "BillingCurrency",
            "BillingPeriodStart", "BillingPeriodEnd",
            "ChargeCategory", "EffectiveCost", "SkuPriceDetails"
        ]).unwrap();
        wtr.write_record([
            "Databricks", "dbx-001", "USD",
            "2024-09-01 00:00:00", "2024-10-01 00:00:00",
            "Usage", &cost, &details
        ]).unwrap();
        let csv = String::from_utf8(wtr.into_inner().unwrap()).unwrap();

        let records = parse_file("proptest_sku", &csv);
        prop_assert!(records.len() == 1);
        // SkuPriceDetails is a known FOCUS column but not mapped to FocusRecord;
        // silently dropped by the Rust parser (handled by COPY pipeline).
        let ext = &records[0].extended_attributes;
        prop_assert!(ext.get("SkuPriceDetails").is_none(),
            "SkuPriceDetails is a known column, should not appear in extended_attributes");
    }
}

// Combined: FOCUS 1.2 + 1.3 fields together

proptest! {
    /// Full FOCUS 1.3 row with 1.2 charge period + 1.3 commitment + allocation parses correctly.
    #[test]
    fn proptest_v13_full_record_with_v12_charge_period(
        provider in present(r"[A-Z][A-Za-z0-9 ]{1,20}"),
        account in r"[0-9]{6,15}",
        cost in r"[0-9]{1,5}\.[0-9]{2}",
        commit_type in r"(Reserved Instance|Savings Plan)",
        capres_status in r"(Utilized|Unused)",
    ) {
        let mut wtr = csv::Writer::from_writer(Vec::new());
        wtr.write_record([
            "ProviderName", "BillingAccountId", "BillingCurrency",
            "BillingPeriodStart", "BillingPeriodEnd",
            "ChargeCategory", "EffectiveCost",
            "ChargePeriodStart", "ChargePeriodEnd",
            "CommitmentDiscountType", "CommitmentDiscountCategory", "CommitmentDiscountStatus",
            "CapacityReservationStatus",
            "Tags"
        ]).unwrap();
        wtr.write_record([
            &provider, &account, "USD",
            "2024-09-01 00:00:00", "2024-10-01 00:00:00",
            "Usage", &cost,
            "2024-09-15T10:00:00Z", "2024-09-15T11:00:00Z",
            &commit_type, "Committed", "Active",
            &capres_status,
            r#"{"env": "prod"}"#
        ]).unwrap();
        let csv = String::from_utf8(wtr.into_inner().unwrap()).unwrap();

        let records = parse_file("proptest_full_v13", &csv);
        prop_assert!(records.len() == 1);
        let rec = &records[0];

        // v1.0 fields
        prop_assert_eq!(&rec.provider_name, &provider);
        prop_assert_eq!(&rec.billing_account_id, &account);
        prop_assert!(rec.effective_cost.is_some());

        // v1.2 fields
        prop_assert!(rec.charge_period_start.is_some());
        prop_assert!(rec.charge_period_end.is_some());

        // v1.3 fields
        prop_assert_eq!(rec.commitment_discount_type.as_deref(), Some(commit_type.as_str()));
        prop_assert_eq!(rec.capacity_reservation_status.as_deref(), Some(capres_status.as_str()));

        // Tags
        prop_assert_eq!(rec.tags.get("env").unwrap(), "prod");

        // Fingerprint determinism
        let fp1 = rec.fingerprint_source();
        let fp2 = rec.fingerprint_source();
        prop_assert_eq!(fp1, fp2);
    }
}

proptest! {
    #[test]
    fn proptest_v15_requester_fields_roundtrip(
        principal in present(r"[A-Za-z0-9._:/-]{1,48}"),
        credential in present(r"[A-Za-z0-9._:/-]{1,48}"),
        service in present(r"[A-Za-z0-9 ,_-]{1,32}"),
        name in ".{1,32}",
    ) {
        let details = serde_json::json!([{"key": "Principal", "value": {"Name": name}}]);
        let mut writer = csv::Writer::from_writer(Vec::new());
        writer.write_record([
            "ServiceProviderName", "BillingAccountId", "BillingCurrency",
            "BillingPeriodStart", "BillingPeriodEnd", "AllocatedServiceName",
            "PrincipalId", "CredentialId", "RequesterDetails",
        ]).unwrap();
        writer.write_record([
            "Provider", "account", "USD", "2024-09-01 00:00:00", "2024-10-01 00:00:00",
            &service, &principal, &credential, &details.to_string(),
        ]).unwrap();
        let csv = String::from_utf8(writer.into_inner().unwrap()).unwrap();
        let records = parse_file("proptest_v15", &csv);
        prop_assert_eq!(records.len(), 1);
        let rec = &records[0];
        prop_assert_eq!(rec.allocated_service_name.as_ref(), Some(&service));
        prop_assert_eq!(rec.principal_id.as_ref(), Some(&principal));
        prop_assert_eq!(rec.credential_id.as_ref(), Some(&credential));
        prop_assert_eq!(rec.requester_details.as_ref(), Some(&details));
    }
}
