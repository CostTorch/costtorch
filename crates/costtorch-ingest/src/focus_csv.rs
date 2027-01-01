//! Parse FOCUS Cost and Usage CSV data into [`FocusRecord`] values.
//!
//! Unknown columns with nonempty, non-`NULL` values become extended attributes.
//! This tolerant parser skips malformed billing rows. The COPY pipeline applies
//! separate loadability checks; a parsed record is not proof of conformance.

use bigdecimal::BigDecimal;
use chrono::{DateTime, Utc};
use costtorch_core::decimal::PgDecimal;
use costtorch_core::{FocusRecord, FocusVersion};
use std::collections::HashMap;
use std::path::Path;

use crate::error::IngestError;
use crate::validator::{ValidationWarning, validate_record};

/// Headers reserved by the parser and COPY pipeline, including legacy spellings.
/// Some are recognized for staging only and have no field on `FocusRecord`.
pub(crate) static KNOWN_FOCUS_COLUMNS: &[&str] = &[
    "ProviderName",
    "BillingAccountId",
    "BillingAccountName",
    "BillingAccountType",
    "BillingPeriodStart",
    "BillingPeriodEnd",
    "BillingCurrency",
    "ServiceName",
    "ServiceCategory",
    "ServiceSubcategory",
    "ServiceSubCategory",
    "SkuId",
    "SkuPriceId",
    "ResourceId",
    "ResourceName",
    "ResourceType",
    "RegionId",
    "RegionName",
    "AvailabilityZone",
    "ChargeCategory",
    "ChargeClass",
    "ChargeDescription",
    "ChargeFrequency",
    "PricingCategory",
    "PricingQuantity",
    "PricingUnit",
    "PricingCurrency",
    "PricingCurrencyEffectiveCost",
    "ContractedCost",
    "ContractedUnitPrice",
    "EffectiveCost",
    "ListCost",
    "ListUnitPrice",
    "BilledCost",
    "PublicOnDemandCost",
    "PublicOnDemandUnitPrice",
    "ConsumedQuantity",
    "ConsumedUnit",
    "CommitmentDiscountId",
    "CommitmentDiscountName",
    "CommitmentDiscountType",
    "CommitmentDiscountCategory",
    "CommitmentDiscountStatus",
    "InvoiceIssuerName",
    "PublisherName",
    "HostProviderName",
    "InvoiceId",
    "SubAccountId",
    "SubAccountName",
    "Id",
    "Tags",
    "ChargePeriodStart",
    "ChargePeriodEnd",
    "BillingPeriodType",
    "EffectiveUnitPrice",
    "CommitmentDiscountQuantity",
    "CommitmentDiscountUnit",
    "CapacityReservationId",
    "CapacityReservationName",
    "CapacityReservationStatus",
    "AllocatedResourceId",
    "AllocatedResourceName",
    "AllocatedMethodId",
    "ServiceProviderName",
    "SkuMeter",
    "SkuPriceDetails",
    "SubAccountType",
    "PricingCurrencyContractedUnitPrice",
    "PricingCurrencyListUnitPrice",
    "AllocatedTags",
    "AllocatedMethodDetails",
    "ContractApplied",
    "CommitmentProgramEligibilityDetails",
    "InvoiceDetailId",
    "AllocatedServiceName",
    "CredentialId",
    "PrincipalId",
    "RequesterDetails",
];

/// These are extensions on legacy usage exports, not Cost and Usage columns.
pub(crate) const PRICE_ONLY_COLUMNS: &[&str] = &[
    "ContractId",
    "PricingCurrencyCategory",
    "PricingRegionId",
    "PricingServiceName",
    "PurchaseDurationType",
    "PurchasePaymentModel",
    "QuantityTierMaximum",
    "QuantityTierMinimum",
    "SkuPriceCreated",
    "SkuPriceDescription",
    "SkuPriceEffectiveEnd",
    "SkuPriceEffectiveStart",
    "SkuPriceEligibility",
    "SkuPriceLastUpdated",
    "UnitPrice",
    "UnitPriceType",
];

/// Parsed FOCUS data with semantic validation warnings.
#[derive(Debug)]
pub struct ParsedFocusData {
    /// Successfully parsed records.
    pub records: Vec<FocusRecord>,
    /// Non-blocking semantic validation warnings.
    pub warnings: Vec<ValidationWarning>,
}

impl ParsedFocusData {
    /// Return `true` when there are no validation warnings.
    pub const fn is_clean(&self) -> bool {
        self.warnings.is_empty()
    }
}

/// Parse a FOCUS CSV file. Invalid billing rows are logged and skipped;
/// semantic warnings on accepted rows are returned with the records.
///
/// # Errors
/// Returns an error if the file cannot be opened or CSV decoding fails.
pub fn parse_focus_csv(path: &Path) -> Result<ParsedFocusData, IngestError> {
    let file = std::fs::File::open(path).map_err(|source| IngestError::ReadError {
        path: path.to_path_buf(),
        source,
    })?;
    parse_reader(file, path.display())
}

/// Parse CSV text with the same row and warning policy as [`parse_focus_csv`].
///
/// # Errors
/// Returns an error if CSV decoding fails.
pub fn parse_focus_csv_from_string(content: &str) -> Result<ParsedFocusData, IngestError> {
    parse_reader(content.as_bytes(), "request body")
}

fn parse_reader(
    input: impl std::io::Read,
    origin: impl std::fmt::Display,
) -> Result<ParsedFocusData, IngestError> {
    let mut reader = csv::ReaderBuilder::new().flexible(true).from_reader(input);

    let headers = reader
        .headers()
        .map_err(|source| IngestError::CsvError {
            operation: format!("read CSV headers from {origin}"),
            source,
        })?
        .clone();

    let mut parser = RecordParser::new(headers.iter());
    let mut records = Vec::new();
    for (idx, result) in reader.records().enumerate() {
        let row = result.map_err(|source| IngestError::CsvError {
            operation: format!("read CSV row {} from {origin}", idx + 2),
            source,
        })?;
        if let Some(record) = parser.parse(&row, idx + 2) {
            records.push(record);
        }
    }
    Ok(ParsedFocusData {
        records,
        warnings: parser.finish(),
    })
}

/// Keep only header positions and diagnostics between rows. Dry runs drop
/// each parsed record immediately; callers requesting data collect it.
pub(crate) struct RecordParser<'a> {
    positions: HashMap<&'a str, Vec<usize>>,
    extensions: Vec<(usize, &'a str)>,
    warnings: Vec<ValidationWarning>,
    parsed: usize,
}

impl<'a> RecordParser<'a> {
    pub(crate) fn new(headers: impl Iterator<Item = &'a str>) -> Self {
        let headers: Vec<_> = headers.collect();
        let version = FocusVersion::detect_from_headers(&headers);
        tracing::info!(%version, columns = headers.len(), "Inferred FOCUS header model hint");
        let mut positions: HashMap<&str, Vec<usize>> = HashMap::new();
        let mut extensions = Vec::new();
        for (index, name) in headers.into_iter().enumerate() {
            if KNOWN_FOCUS_COLUMNS.contains(&name) {
                positions.entry(name).or_default().push(index);
            } else {
                extensions.push((index, name));
            }
        }
        Self {
            positions,
            extensions,
            warnings: Vec::new(),
            parsed: 0,
        }
    }

    pub(crate) fn parse(&mut self, row: &csv::StringRecord, number: usize) -> Option<FocusRecord> {
        let fields = Fields {
            row,
            positions: &self.positions,
        };
        let record = fields
            .parse(&self.extensions)
            .inspect_err(
                |error| tracing::warn!(row = number, %error, "Skipping malformed FOCUS row"),
            )
            .ok()?;
        let warnings = validate_record(&record, number);
        for w in &warnings {
            tracing::warn!(row = w.row, rule = %w.rule, "FOCUS semantic validation warning: {}", w.message);
        }
        self.warnings.extend(warnings);
        self.parsed += 1;
        Some(record)
    }

    pub(crate) fn finish(self) -> Vec<ValidationWarning> {
        if !self.warnings.is_empty() {
            tracing::info!(
                warnings = self.warnings.len(),
                records = self.parsed,
                "FOCUS semantic validation complete"
            );
        }
        self.warnings
    }
}

fn present(value: &str) -> bool {
    !value.is_empty() && value != "NULL"
}

/// Parse a datetime string in FOCUS or RFC 3339 format.
fn parse_datetime_str(val: &str) -> Option<DateTime<Utc>> {
    chrono::NaiveDateTime::parse_from_str(val, "%Y-%m-%d %H:%M:%S")
        .map(|dt| dt.and_utc())
        .ok()
        .or_else(|| {
            DateTime::parse_from_rfc3339(val)
                .map(|dt| dt.with_timezone(&Utc))
                .ok()
        })
}

struct Fields<'a> {
    row: &'a csv::StringRecord,
    positions: &'a HashMap<&'a str, Vec<usize>>,
}

impl Fields<'_> {
    fn field(&self, key: &str) -> Option<&str> {
        // The last supplied column wins, even if empty. Short rows can omit a later duplicate.
        let positions = self.positions.get(key)?;
        let supplied = positions.partition_point(|&index| index < self.row.len());
        self.row
            .get(*positions[..supplied].last()?)
            .filter(|v| present(v))
    }

    fn required(&self, key: &str) -> Result<&str, IngestError> {
        self.field(key)
            .ok_or_else(|| IngestError::ParseError(format!("Missing required field: {key}")))
    }

    fn text(&self, key: &str) -> Option<String> {
        self.field(key).map(str::to_owned)
    }

    fn coalesce(&self, keys: &[&str]) -> Option<String> {
        keys.iter().find_map(|key| self.text(key))
    }

    fn required_date(&self, key: &str) -> Result<DateTime<Utc>, IngestError> {
        let val = self.required(key)?;
        parse_datetime_str(val)
            .ok_or_else(|| IngestError::ParseError(format!("Invalid datetime for {key}='{val}'")))
    }

    fn date(&self, key: &str) -> Option<DateTime<Utc>> {
        parse_datetime_str(self.field(key)?)
    }

    fn decimal(&self, key: &str) -> Option<BigDecimal> {
        self.field(key)?
            .trim()
            .parse::<PgDecimal>()
            .ok()
            .map(PgDecimal::into_inner)
    }

    fn json<T: serde::de::DeserializeOwned>(&self, key: &str) -> Option<T> {
        serde_json::from_str(self.field(key)?)
            .inspect_err(|error| tracing::debug!(key, %error, "Ignoring invalid JSON field"))
            .ok()
    }

    fn parse(&self, extensions: &[(usize, &str)]) -> Result<FocusRecord, IngestError> {
        let mut extended = serde_json::Map::new();
        for &(index, name) in extensions {
            if index >= self.row.len() {
                break;
            }
            if let Some(value) = self.row.get(index).filter(|v| present(v)) {
                let _ = extended.insert(name.to_owned(), value.into());
            }
        }

        Ok(FocusRecord {
            provider_name: self
                .coalesce(&["ServiceProviderName", "ProviderName"])
                .ok_or_else(|| {
                    IngestError::ParseError(
                        "Missing required field: ProviderName or ServiceProviderName".to_string(),
                    )
                })?,

            billing_account_id: self.required("BillingAccountId")?.to_owned(),
            billing_account_name: self.text("BillingAccountName"),
            billing_period_start: self.required_date("BillingPeriodStart")?,
            billing_period_end: self.required_date("BillingPeriodEnd")?,
            billing_currency: self
                .text("BillingCurrency")
                .filter(|currency| {
                    !currency.trim().is_empty() && !currency.trim().eq_ignore_ascii_case("null")
                })
                .ok_or_else(|| {
                    IngestError::ParseError("Missing required field: BillingCurrency".to_string())
                })?,
            billing_period_type: self.text("BillingPeriodType"),
            billing_account_type: self.text("BillingAccountType"),

            service_name: self.text("ServiceName"),
            service_category: self.text("ServiceCategory"),
            service_sub_category: self.coalesce(&["ServiceSubcategory", "ServiceSubCategory"]),

            sku_id: self.text("SkuId"),
            sku_price_id: self.text("SkuPriceId"),

            resource_id: self.text("ResourceId"),
            resource_name: self.text("ResourceName"),
            resource_type: self.text("ResourceType"),

            region_id: self.text("RegionId"),
            region_name: self.text("RegionName"),
            availability_zone: self.text("AvailabilityZone"),

            charge_category: self.text("ChargeCategory"),
            charge_class: self.text("ChargeClass"),
            charge_description: self.text("ChargeDescription"),
            charge_frequency: self.text("ChargeFrequency"),
            charge_period_start: self.date("ChargePeriodStart"),
            charge_period_end: self.date("ChargePeriodEnd"),

            pricing_category: self.text("PricingCategory"),
            pricing_quantity: self.decimal("PricingQuantity"),
            pricing_unit: self.text("PricingUnit"),
            pricing_currency: self.text("PricingCurrency"),
            pricing_currency_effective_cost: self.decimal("PricingCurrencyEffectiveCost"),

            contracted_cost: self.decimal("ContractedCost"),
            contracted_unit_price: self.decimal("ContractedUnitPrice"),
            effective_cost: self.decimal("EffectiveCost"),
            effective_unit_price: self.decimal("EffectiveUnitPrice"),
            list_cost: self.decimal("ListCost"),
            list_unit_price: self.decimal("ListUnitPrice"),
            billed_cost: self.decimal("BilledCost"),
            public_on_demand_cost: self.decimal("PublicOnDemandCost"),
            public_on_demand_unit_price: self.decimal("PublicOnDemandUnitPrice"),

            consumed_quantity: self.decimal("ConsumedQuantity"),
            consumed_unit: self.text("ConsumedUnit"),

            commitment_discount_id: self.text("CommitmentDiscountId"),
            commitment_discount_name: self.text("CommitmentDiscountName"),
            commitment_discount_type: self.text("CommitmentDiscountType"),
            commitment_discount_category: self.text("CommitmentDiscountCategory"),
            commitment_discount_status: self.text("CommitmentDiscountStatus"),
            commitment_discount_quantity: self.decimal("CommitmentDiscountQuantity"),
            commitment_discount_unit: self.text("CommitmentDiscountUnit"),

            capacity_reservation_id: self.text("CapacityReservationId"),
            capacity_reservation_name: self.text("CapacityReservationName"),
            capacity_reservation_status: self.text("CapacityReservationStatus"),

            invoice_issuer_name: self.text("InvoiceIssuerName"),
            publisher_name: self.text("PublisherName"),
            host_provider_name: self.text("HostProviderName"),
            invoice_id: self.text("InvoiceId"),
            sub_account_id: self.text("SubAccountId"),
            sub_account_name: self.text("SubAccountName"),

            allocated_resource_id: self.text("AllocatedResourceId"),
            allocated_resource_name: self.text("AllocatedResourceName"),
            allocated_service_name: self.text("AllocatedServiceName"),
            allocated_method_id: self.text("AllocatedMethodId"),
            allocated_tags: self.json("AllocatedTags"),
            allocated_method_details: self.json("AllocatedMethodDetails"),

            contract_applied: self.json("ContractApplied"),

            commitment_program_eligibility_details: self
                .json("CommitmentProgramEligibilityDetails"),

            invoice_detail_id: self.text("InvoiceDetailId"),

            principal_id: self.text("PrincipalId"),
            credential_id: self.text("CredentialId"),
            requester_details: self
                .json("RequesterDetails")
                .filter(serde_json::Value::is_array),

            focus_id: self.text("Id"),

            tags: self.json("Tags").unwrap_or_default(),
            extended_attributes: serde_json::Value::Object(extended),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use costtorch_test_utils::fixtures::{AZURE_SAMPLE_CSV, MULTI_PROVIDER_SAMPLE_CSV};
    use std::io::Write;

    fn write_temp_csv(content: &str, prefix: &str) -> tempfile::NamedTempFile {
        let mut tf = tempfile::NamedTempFile::with_prefix(prefix).unwrap();
        tf.write_all(content.as_bytes()).unwrap();
        tf.flush().unwrap();
        tf
    }

    fn parse_file(csv: &str) -> ParsedFocusData {
        let file = write_temp_csv(csv, "costtorch_test");
        parse_focus_csv(file.path()).unwrap()
    }

    /// A billing row with the test-specific columns in the supplied order.
    fn billing_csv(fields: &[(&str, &str)]) -> String {
        let mut columns = vec![
            ("ProviderName", "AWS"),
            ("BillingAccountId", "123456789012"),
            ("BillingCurrency", "USD"),
            ("BillingPeriodStart", "2024-09-01 00:00:00"),
            ("BillingPeriodEnd", "2024-10-01 00:00:00"),
        ];
        columns.extend_from_slice(fields);
        let (headers, row): (Vec<_>, Vec<_>) = columns.into_iter().unzip();
        csv_from_records(&headers, &[row])
    }

    /// Build a minimal valid CSV with required columns plus optional extras.
    fn usage_csv(effective_cost: &str, extras: &[(&str, &str)]) -> String {
        let mut fields = vec![
            ("ChargeCategory", "Usage"),
            ("EffectiveCost", effective_cost),
        ];
        fields.extend_from_slice(extras);
        billing_csv(&fields)
    }

    fn csv_from_records(headers: &[&str], rows: &[Vec<&str>]) -> String {
        let mut wtr = csv::Writer::from_writer(Vec::new());
        wtr.write_record(headers).unwrap();
        for row in rows {
            wtr.write_record(row).unwrap();
        }
        String::from_utf8(wtr.into_inner().unwrap()).unwrap()
    }

    #[test]
    fn test_parse_minimal_csv() {
        let csv = usage_csv("1.50", &[]);
        let records = parse_file(&csv).records;
        assert_eq!(records.len(), 1);
        let rec = &records[0];
        assert_eq!(rec.provider_name, "AWS");
        assert_eq!(rec.billing_account_id, "123456789012");
        assert_eq!(rec.billing_currency, "USD");
        assert_eq!(rec.charge_category.as_deref(), Some("Usage"));
        assert_eq!(rec.effective_cost.as_ref().unwrap().to_string(), "1.50");
    }

    #[test]
    fn test_parse_multiple_rows() {
        let csv = "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,ChargeCategory,EffectiveCost\n\
                   AWS,111111111111,USD,2024-09-01 00:00:00,2024-10-01 00:00:00,Usage,10.00\n\
                   Azure,222222222222,EUR,2024-09-01 00:00:00,2024-10-01 00:00:00,Usage,20.50\n\
                   GCP,333333333333,GBP,2024-09-01 00:00:00,2024-10-01 00:00:00,Purchase,5.99\n";
        let records = parse_file(csv).records;
        assert_eq!(records.len(), 3);
        assert_eq!(records[0].provider_name, "AWS");
        assert_eq!(records[1].provider_name, "Azure");
        assert_eq!(records[2].provider_name, "GCP");
        assert_eq!(
            records[0].effective_cost.as_ref().unwrap().to_string(),
            "10.00"
        );
        assert_eq!(
            records[1].effective_cost.as_ref().unwrap().to_string(),
            "20.50"
        );
        assert_eq!(
            records[2].effective_cost.as_ref().unwrap().to_string(),
            "5.99"
        );
    }

    #[test]
    fn test_parse_empty_csv() {
        let csv = "ProviderName,BillingAccountId,BillingPeriodStart,BillingPeriodEnd\n";
        let records = parse_file(csv).records;
        assert!(records.is_empty());
    }

    #[test]
    fn test_parse_nonexistent_file() {
        let result = parse_focus_csv(Path::new("/nonexistent/path.csv"));
        assert!(result.is_err());
        match result.unwrap_err() {
            IngestError::ReadError { path, source } => {
                assert_eq!(path, Path::new("/nonexistent/path.csv"));
                assert_eq!(source.kind(), std::io::ErrorKind::NotFound);
            }
            other => panic!("Expected ReadError, got: {other}"),
        }
    }

    #[test]
    fn test_missing_provider_name_skipped() {
        let csv = "BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,ChargeCategory,EffectiveCost\n\
                   123456789012,USD,2024-09-01 00:00:00,2024-10-01 00:00:00,Usage,1.50\n";
        let records = parse_file(csv).records;
        assert!(
            records.is_empty(),
            "Row with missing ProviderName should be skipped"
        );
    }

    #[test]
    fn test_missing_billing_account_id_skipped() {
        let csv = "ProviderName,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,ChargeCategory,EffectiveCost\n\
                   AWS,USD,2024-09-01 00:00:00,2024-10-01 00:00:00,Usage,1.50\n";
        let records = parse_file(csv).records;
        assert!(records.is_empty());
    }

    #[test]
    fn test_missing_billing_period_start_skipped() {
        let csv = "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodEnd,ChargeCategory,EffectiveCost\n\
                   AWS,123456789012,USD,2024-10-01 00:00:00,Usage,1.50\n";
        let records = parse_file(csv).records;
        assert!(records.is_empty());
    }

    #[test]
    fn test_empty_provider_name_skipped() {
        let csv = "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,ChargeCategory,EffectiveCost\n\
                   ,123456789012,USD,2024-09-01 00:00:00,2024-10-01 00:00:00,Usage,1.50\n";
        let records = parse_file(csv).records;
        assert!(records.is_empty());
    }

    #[test]
    fn test_null_provider_name_skipped() {
        let csv = "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,ChargeCategory,EffectiveCost\n\
                   NULL,123456789012,USD,2024-09-01 00:00:00,2024-10-01 00:00:00,Usage,1.50\n";
        let records = parse_file(csv).records;
        assert!(records.is_empty());
    }

    #[test]
    fn test_datetime_focus_format() {
        let csv = usage_csv("1.50", &[]);
        let records = parse_file(&csv).records;
        assert_eq!(
            records[0]
                .billing_period_start
                .format("%Y-%m-%d %H:%M:%S")
                .to_string(),
            "2024-09-01 00:00:00"
        );
    }

    #[test]
    fn test_datetime_rfc3339_format() {
        let csv = "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,ChargeCategory,EffectiveCost\n\
                   AWS,123456789012,USD,2024-09-01T00:00:00Z,2024-10-01T00:00:00Z,Usage,1.50\n";
        let records = parse_file(csv).records;
        assert_eq!(records.len(), 1);
        assert_eq!(
            records[0]
                .billing_period_start
                .format("%Y-%m-%d")
                .to_string(),
            "2024-09-01"
        );
    }

    #[test]
    fn test_charge_period_parsed() {
        let csv = billing_csv(&[
            ("ChargeCategory", "Usage"),
            ("ChargePeriodStart", "2024-09-15 10:00:00"),
            ("ChargePeriodEnd", "2024-09-15 11:00:00"),
            ("EffectiveCost", "1.50"),
        ]);
        let records = parse_file(&csv).records;
        assert_eq!(records.len(), 1);
        let rec = &records[0];
        assert!(rec.charge_period_start.is_some());
        assert!(rec.charge_period_end.is_some());
        assert_eq!(
            rec.charge_period_start
                .unwrap()
                .format("%Y-%m-%d %H:%M:%S")
                .to_string(),
            "2024-09-15 10:00:00"
        );
        assert_eq!(
            rec.charge_period_end
                .unwrap()
                .format("%Y-%m-%d %H:%M:%S")
                .to_string(),
            "2024-09-15 11:00:00"
        );
    }

    #[test]
    fn test_charge_period_null_treated_as_none() {
        let csv = "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,ChargeCategory,ChargePeriodStart,ChargePeriodEnd,EffectiveCost\n\
                   AWS,123456789012,USD,2024-09-01 00:00:00,2024-10-01 00:00:00,Usage,NULL,NULL,1.50\n";
        let records = parse_file(csv).records;
        assert_eq!(records.len(), 1);
        assert!(records[0].charge_period_start.is_none());
        assert!(records[0].charge_period_end.is_none());
    }

    #[test]
    fn test_invalid_datetime_skips_row() {
        let csv = "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,ChargeCategory,EffectiveCost\n\
                   AWS,123456789012,USD,not-a-date,2024-10-01 00:00:00,Usage,1.50\n";
        let records = parse_file(csv).records;
        assert!(records.is_empty());
    }

    #[test]
    fn test_parse_null_fields() {
        let csv = usage_csv(
            "1.50",
            &[
                ("RegionId", "NULL"),
                ("ResourceName", "NULL"),
                ("ServiceName", "NULL"),
            ],
        );
        let records = parse_file(&csv).records;
        assert_eq!(records.len(), 1);
        assert!(records[0].region_id.is_none());
        assert!(records[0].resource_name.is_none());
        assert!(records[0].service_name.is_none());
    }

    #[test]
    fn test_parse_empty_fields_treated_as_none() {
        let csv = usage_csv("1.50", &[("RegionId", ""), ("ResourceName", "")]);
        let records = parse_file(&csv).records;
        assert_eq!(records.len(), 1);
        assert!(records[0].region_id.is_none());
        assert!(records[0].resource_name.is_none());
    }

    #[test]
    fn test_missing_currency_is_not_assumed_to_be_usd() {
        let csv = "ProviderName,BillingAccountId,BillingPeriodStart,BillingPeriodEnd,ChargeCategory,EffectiveCost\n\
                   AWS,123456789012,2024-09-01 00:00:00,2024-10-01 00:00:00,Usage,1.50\n";
        let tf = write_temp_csv(csv, "costtorch_no_currency");
        assert!(parse_focus_csv(tf.path()).unwrap().records.is_empty());
        assert!(parse_focus_csv_from_string(csv).unwrap().records.is_empty());
    }

    #[test]
    fn test_null_currency_is_not_assumed_to_be_usd() {
        for currency in ["", " ", "NULL", "null", " NuLl "] {
            let csv = format!(
                "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,ChargeCategory,EffectiveCost\nAWS,123456789012,{currency},2024-09-01 00:00:00,2024-10-01 00:00:00,Usage,1.50\n"
            );
            let tf = write_temp_csv(&csv, "costtorch_null_currency");
            assert!(
                parse_focus_csv(tf.path()).unwrap().records.is_empty(),
                "{currency:?}"
            );
            assert!(
                parse_focus_csv_from_string(&csv)
                    .unwrap()
                    .records
                    .is_empty()
            );
        }
    }

    #[test]
    fn test_decimal_precision() {
        let csv = usage_csv(
            "1.50",
            &[
                ("BilledCost", "0.00000080000"),
                ("ListCost", "1234567890.123456789012345"),
            ],
        );
        let records = parse_file(&csv).records;
        let rec = &records[0];
        // BigDecimal::to_string() may use scientific notation for very small values,
        // so compare numerically instead.
        let billed = rec.billed_cost.as_ref().unwrap();
        let expected: BigDecimal = "0.00000080000".parse().unwrap();
        assert_eq!(billed, &expected);
        let listed = rec.list_cost.as_ref().unwrap();
        let expected_list: BigDecimal = "1234567890.123456789012345".parse().unwrap();
        assert_eq!(listed, &expected_list);
    }

    #[test]
    fn test_negative_costs() {
        let csv = billing_csv(&[
            ("ChargeCategory", "Credit"),
            ("BilledCost", "-5.50"),
            ("EffectiveCost", "-0.001"),
        ]);
        let records = parse_file(&csv).records;
        assert_eq!(
            records[0].billed_cost.as_ref().unwrap().to_string(),
            "-5.50"
        );
        assert_eq!(
            records[0].effective_cost.as_ref().unwrap().to_string(),
            "-0.001"
        );
    }

    #[test]
    fn test_zero_costs() {
        let csv = usage_csv("0", &[("BilledCost", "0.00000000000")]);
        let records = parse_file(&csv).records;
        let rec = &records[0];
        // Compare numerically — BigDecimal normalizes trailing zeros
        let eff: BigDecimal = "0".parse().unwrap();
        assert_eq!(rec.effective_cost.as_ref().unwrap(), &eff);
        let billed: BigDecimal = "0".parse().unwrap();
        assert_eq!(rec.billed_cost.as_ref().unwrap(), &billed);
    }

    #[test]
    fn test_invalid_decimal_treated_as_none() {
        let csv = "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,ChargeCategory,EffectiveCost,BilledCost\n\
                   AWS,123456789012,USD,2024-09-01 00:00:00,2024-10-01 00:00:00,Usage,1.50,not-a-number\n";
        let records = parse_file(csv).records;
        assert!(records[0].effective_cost.is_some());
        assert!(records[0].billed_cost.is_none());
    }

    #[test]
    fn test_all_cost_metrics() {
        let csv = usage_csv(
            "10.1",
            &[
                ("BilledCost", "20.2"),
                ("ListCost", "30.3"),
                ("ContractedCost", "40.4"),
                ("PublicOnDemandCost", "50.5"),
                ("ContractedUnitPrice", "1.1"),
                ("ListUnitPrice", "2.2"),
                ("PublicOnDemandUnitPrice", "3.3"),
            ],
        );
        let records = parse_file(&csv).records;
        let rec = &records[0];
        assert_eq!(rec.effective_cost.as_ref().unwrap().to_string(), "10.1");
        assert_eq!(rec.billed_cost.as_ref().unwrap().to_string(), "20.2");
        assert_eq!(rec.list_cost.as_ref().unwrap().to_string(), "30.3");
        assert_eq!(rec.contracted_cost.as_ref().unwrap().to_string(), "40.4");
        assert_eq!(
            rec.public_on_demand_cost.as_ref().unwrap().to_string(),
            "50.5"
        );
        assert_eq!(
            rec.contracted_unit_price.as_ref().unwrap().to_string(),
            "1.1"
        );
        assert_eq!(rec.list_unit_price.as_ref().unwrap().to_string(), "2.2");
        assert_eq!(
            rec.public_on_demand_unit_price
                .as_ref()
                .unwrap()
                .to_string(),
            "3.3"
        );
    }

    #[test]
    fn test_parse_typed_tags_preserves_every_scalar_and_exact_number() {
        let tags = r#"{"env":"prod","enabled":true,"owner":null,"budget":9007199254740993.1234567890123456789}"#;
        let csv = usage_csv("1.50", &[("Tags", tags)]);
        let parsed = parse_focus_csv_from_string(&csv).unwrap();
        let actual = serde_json::to_value(&parsed.records[0].tags).unwrap();
        let expected: serde_json::Value = serde_json::from_str(tags).unwrap();
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_parse_with_tags() {
        let csv = usage_csv(
            "1.50",
            &[("Tags", r#"{"env": "prod", "team": "platform"}"#)],
        );
        let records = parse_file(&csv).records;
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].tags.get("env").unwrap(), "prod");
        assert_eq!(records[0].tags.get("team").unwrap(), "platform");
    }

    #[test]
    fn absent_or_invalid_tags_leave_an_empty_map() {
        for tags in [
            None,
            Some(""),
            Some("NULL"),
            Some("not-valid-json"),
            Some("[]"),
        ] {
            let fields: Vec<_> = tags.map(|v| ("Tags", v)).into_iter().collect();
            let parsed = parse_file(&usage_csv("1.50", &fields));
            assert!(parsed.records[0].tags.is_empty(), "{tags:?}");
        }
    }

    #[test]
    fn test_unmapped_columns_become_extended_attributes() {
        let csv = usage_csv(
            "1.50",
            &[("CustomField1", "hello"), ("AnotherCustom", "world")],
        );
        let records = parse_file(&csv).records;
        let ext = &records[0].extended_attributes;
        assert_eq!(ext["CustomField1"], "hello");
        assert_eq!(ext["AnotherCustom"], "world");
    }

    #[test]
    fn test_known_columns_not_in_extended_attributes() {
        let csv = usage_csv("1.50", &[("ServiceName", "EC2"), ("RegionId", "us-east-1")]);
        let records = parse_file(&csv).records;
        let ext = &records[0].extended_attributes;
        assert!(ext.get("ServiceName").is_none());
        assert!(ext.get("RegionId").is_none());
        assert!(ext.as_object().unwrap().is_empty());
    }

    #[test]
    fn test_null_extended_attributes_excluded() {
        let csv = usage_csv("1.50", &[("CustomField1", "NULL"), ("AnotherCustom", "")]);
        let records = parse_file(&csv).records;
        let ext = &records[0].extended_attributes;
        assert!(ext.get("CustomField1").is_none());
        assert!(ext.get("AnotherCustom").is_none());
    }

    #[test]
    fn test_parse_full_focus_record() {
        let desc = "Hourly usage for t3.micro";
        let tags = r#"{"env": "prod"}"#;
        let csv = csv_from_records(
            &[
                "ProviderName",
                "BillingAccountId",
                "BillingAccountName",
                "BillingCurrency",
                "BillingPeriodStart",
                "BillingPeriodEnd",
                "ServiceName",
                "ServiceCategory",
                "ServiceSubCategory",
                "SkuId",
                "SkuPriceId",
                "ResourceId",
                "ResourceName",
                "ResourceType",
                "RegionId",
                "RegionName",
                "AvailabilityZone",
                "ChargeCategory",
                "ChargeClass",
                "ChargeDescription",
                "ChargeFrequency",
                "ChargePeriodStart",
                "ChargePeriodEnd",
                "PricingCategory",
                "PricingQuantity",
                "PricingUnit",
                "ContractedCost",
                "ContractedUnitPrice",
                "EffectiveCost",
                "ListCost",
                "ListUnitPrice",
                "BilledCost",
                "PublicOnDemandCost",
                "PublicOnDemandUnitPrice",
                "ConsumedQuantity",
                "ConsumedUnit",
                "CommitmentDiscountId",
                "CommitmentDiscountName",
                "CommitmentDiscountType",
                "CommitmentDiscountCategory",
                "CommitmentDiscountStatus",
                "InvoiceIssuerName",
                "PublisherName",
                "SubAccountId",
                "SubAccountName",
                "Id",
                "Tags",
            ],
            &[vec![
                "AWS",
                "123456789012",
                "MyAccount",
                "USD",
                "2024-09-01 00:00:00",
                "2024-10-01 00:00:00",
                "Amazon EC2",
                "Compute",
                "Compute-VM",
                "SKU123",
                "SKUPRICE456",
                "i-abcdef1234",
                "my-instance",
                "t3.micro",
                "us-east-1",
                "US East (N. Virginia)",
                "us-east-1a",
                "Usage",
                "",
                desc,
                "Usage-Based",
                "2024-09-15 10:00:00",
                "2024-09-15 11:00:00",
                "Standard",
                "2.5",
                "Hours",
                "80.00",
                "0.032",
                "85.50",
                "100.00",
                "0.04",
                "90.00",
                "95.00",
                "0.038",
                "2.5",
                "Hours",
                "RI-123",
                "My RI",
                "Reserved Instance",
                "Committed",
                "Active",
                "Amazon Web Services",
                "Amazon Web Services",
                "123456789012",
                "Production",
                "LINE-ITEM-1",
                tags,
            ]],
        );
        let records = parse_file(&csv).records;
        assert_eq!(records.len(), 1);
        let rec = &records[0];

        assert_eq!(rec.provider_name, "AWS");
        assert_eq!(rec.billing_account_id, "123456789012");
        assert_eq!(rec.billing_account_name.as_deref(), Some("MyAccount"));
        assert_eq!(rec.billing_currency, "USD");
        assert_eq!(rec.service_name.as_deref(), Some("Amazon EC2"));
        assert_eq!(rec.service_category.as_deref(), Some("Compute"));
        assert_eq!(rec.service_sub_category.as_deref(), Some("Compute-VM"));
        assert_eq!(rec.sku_id.as_deref(), Some("SKU123"));
        assert_eq!(rec.sku_price_id.as_deref(), Some("SKUPRICE456"));
        assert_eq!(rec.resource_id.as_deref(), Some("i-abcdef1234"));
        assert_eq!(rec.resource_name.as_deref(), Some("my-instance"));
        assert_eq!(rec.resource_type.as_deref(), Some("t3.micro"));
        assert_eq!(rec.region_id.as_deref(), Some("us-east-1"));
        assert_eq!(rec.region_name.as_deref(), Some("US East (N. Virginia)"));
        assert_eq!(rec.availability_zone.as_deref(), Some("us-east-1a"));
        assert_eq!(rec.charge_category.as_deref(), Some("Usage"));
        assert!(rec.charge_class.is_none());
        assert_eq!(rec.charge_description.as_deref(), Some(desc));
        assert_eq!(rec.charge_frequency.as_deref(), Some("Usage-Based"));
        assert!(rec.charge_period_start.is_some());
        assert!(rec.charge_period_end.is_some());
        assert_eq!(rec.pricing_category.as_deref(), Some("Standard"));
        assert_eq!(rec.pricing_quantity.as_ref().unwrap().to_string(), "2.5");
        assert_eq!(rec.pricing_unit.as_deref(), Some("Hours"));
        assert_eq!(rec.contracted_cost.as_ref().unwrap().to_string(), "80.00");
        assert_eq!(
            rec.contracted_unit_price.as_ref().unwrap().to_string(),
            "0.032"
        );
        assert_eq!(rec.effective_cost.as_ref().unwrap().to_string(), "85.50");
        assert_eq!(rec.list_cost.as_ref().unwrap().to_string(), "100.00");
        assert_eq!(rec.list_unit_price.as_ref().unwrap().to_string(), "0.04");
        assert_eq!(rec.billed_cost.as_ref().unwrap().to_string(), "90.00");
        assert_eq!(
            rec.public_on_demand_cost.as_ref().unwrap().to_string(),
            "95.00"
        );
        assert_eq!(
            rec.public_on_demand_unit_price
                .as_ref()
                .unwrap()
                .to_string(),
            "0.038"
        );
        assert_eq!(rec.consumed_quantity.as_ref().unwrap().to_string(), "2.5");
        assert_eq!(rec.consumed_unit.as_deref(), Some("Hours"));
        assert_eq!(rec.commitment_discount_id.as_deref(), Some("RI-123"));
        assert_eq!(rec.commitment_discount_name.as_deref(), Some("My RI"));
        assert_eq!(
            rec.commitment_discount_type.as_deref(),
            Some("Reserved Instance")
        );
        assert_eq!(
            rec.commitment_discount_category.as_deref(),
            Some("Committed")
        );
        assert_eq!(rec.commitment_discount_status.as_deref(), Some("Active"));
        assert_eq!(
            rec.invoice_issuer_name.as_deref(),
            Some("Amazon Web Services")
        );
        assert_eq!(rec.publisher_name.as_deref(), Some("Amazon Web Services"));
        assert_eq!(rec.sub_account_id.as_deref(), Some("123456789012"));
        assert_eq!(rec.sub_account_name.as_deref(), Some("Production"));
        assert_eq!(rec.focus_id.as_deref(), Some("LINE-ITEM-1"));
        assert_eq!(rec.tags.get("env").unwrap(), "prod");
    }

    #[test]
    fn test_flexible_csv_fewer_columns_in_row() {
        let csv = "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,ChargeCategory,EffectiveCost,ServiceName\n\
                   AWS,123456789012,USD,2024-09-01 00:00:00,2024-10-01 00:00:00,Usage,1.50\n";
        let records = parse_file(csv).records;
        assert_eq!(records.len(), 1);
        assert!(records[0].service_name.is_none());
    }

    #[test]
    fn test_extra_columns_in_row() {
        let csv = "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,ChargeCategory,EffectiveCost\n\
                   AWS,123456789012,USD,2024-09-01 00:00:00,2024-10-01 00:00:00,Usage,1.50,extra_value\n";
        let records = parse_file(csv).records;
        assert_eq!(records.len(), 1);
    }

    #[test]
    fn quoted_descriptions_round_trip_verbatim() {
        for desc in [
            "$0.40 per million requests, US West (Oregon)",
            "line1\nline2",
            "service \"a\"",
        ] {
            let csv = usage_csv("1.50", &[("ChargeDescription", desc)]);
            let parsed = parse_file(&csv);
            assert_eq!(parsed.records.len(), 1, "{desc:?}");
            assert_eq!(parsed.records[0].charge_description.as_deref(), Some(desc));
        }
    }

    #[test]
    fn test_different_records_different_fingerprints() {
        let csv = "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,ChargeCategory,EffectiveCost,ResourceId\n\
                   AWS,111111111111,USD,2024-09-01 00:00:00,2024-10-01 00:00:00,Usage,1.50,i-aaa\n\
                   AWS,222222222222,USD,2024-09-01 00:00:00,2024-10-01 00:00:00,Usage,2.50,i-bbb\n";
        let records = parse_file(csv).records;
        assert_ne!(
            records[0].fingerprint_source(),
            records[1].fingerprint_source()
        );
    }

    #[test]
    fn test_mixed_valid_invalid_rows() {
        let csv = "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,ChargeCategory,EffectiveCost\n\
                   AWS,123456789012,USD,2024-09-01 00:00:00,2024-10-01 00:00:00,Usage,1.50\n\
                   ,,USD,2024-09-01 00:00:00,2024-10-01 00:00:00,Usage,2.50\n\
                   GCP,333333333333,USD,2024-09-01 00:00:00,2024-10-01 00:00:00,Usage,3.50\n";
        let records = parse_file(csv).records;
        assert_eq!(records.len(), 2, "Middle row should be skipped");
        assert_eq!(records[0].provider_name, "AWS");
        assert_eq!(records[1].provider_name, "GCP");
    }

    #[test]
    fn test_commitment_discount_fields() {
        let csv = usage_csv(
            "1.50",
            &[
                ("CommitmentDiscountId", "RI-789"),
                ("CommitmentDiscountName", "My Reserved Instance"),
                ("CommitmentDiscountType", "Reserved Instance"),
                ("CommitmentDiscountCategory", "Committed"),
                ("CommitmentDiscountStatus", "Active"),
            ],
        );
        let records = parse_file(&csv).records;
        let rec = &records[0];
        assert_eq!(rec.commitment_discount_id.as_deref(), Some("RI-789"));
        assert_eq!(
            rec.commitment_discount_name.as_deref(),
            Some("My Reserved Instance")
        );
        assert_eq!(
            rec.commitment_discount_type.as_deref(),
            Some("Reserved Instance")
        );
        assert_eq!(
            rec.commitment_discount_category.as_deref(),
            Some("Committed")
        );
        assert_eq!(rec.commitment_discount_status.as_deref(), Some("Active"));
    }

    #[test]
    fn bundled_provider_samples_parse_without_downloads() {
        let records = parse_file(MULTI_PROVIDER_SAMPLE_CSV).records;
        assert_eq!(records.len(), 1000);
        assert_eq!(records[0].provider_name, "AWS");
        assert!(records[0].effective_cost.is_some() || records[0].billed_cost.is_some());
        for record in records {
            assert!(!record.provider_name.is_empty());
            assert!(!record.billing_account_id.is_empty());
        }
        let azure = parse_file(AZURE_SAMPLE_CSV).records;
        assert_eq!(azure.len(), 4);
        assert!(azure.iter().all(|r| r.provider_name == "Microsoft"));
    }

    #[test]
    fn ten_thousand_rows_keep_the_same_header_mapping() {
        for (name, sample, copies) in [
            ("multi-provider", MULTI_PROVIDER_SAMPLE_CSV, 10),
            ("Azure", AZURE_SAMPLE_CSV, 2500),
        ] {
            let (header, rows) = sample.split_once('\n').unwrap();
            let rows = format!("{}\n", rows.trim_end_matches(['\r', '\n']));
            let csv = format!("{header}\n{}", rows.repeat(copies));
            let records = parse_file(&csv).records;
            assert_eq!(records.len(), 10_000, "{name}");
            assert!(
                records
                    .iter()
                    .all(|r| !r.provider_name.is_empty() && !r.billing_account_id.is_empty()),
                "{name}"
            );
        }
    }

    #[test]
    fn test_parse_v1_4_sample() {
        let csv = include_str!("../tests/fixtures/usage_v14.csv");
        let records = parse_file(csv).records;
        assert_eq!(records.len(), 3);
        let rec = &records[0];
        assert_eq!(rec.provider_name, "Amazon Web Services");
        assert_eq!(rec.billing_account_id, "123456789012");
        assert_eq!(rec.charge_category.as_deref(), Some("Usage"));
        assert_eq!(rec.effective_cost.as_ref().unwrap().to_string(), "85.50");
        assert!(rec.commitment_program_eligibility_details.is_some());
        assert_eq!(rec.invoice_detail_id.as_deref(), Some("INV-DET-001"));
        assert!(rec.allocated_tags.is_some());
        assert!(rec.allocated_method_details.is_some());
        assert!(rec.contract_applied.is_some());
        assert_eq!(rec.billing_period_type.as_deref(), Some("Calendar"));
        assert!(rec.charge_period_start.is_some());
        assert!(rec.charge_period_end.is_some());
        // Tags (separate from AllocatedTags)
        assert_eq!(rec.tags.get("Environment").unwrap(), "production");
        assert_eq!(rec.tags.get("Team").unwrap(), "Platform");

        let rec2 = &records[1];
        assert_eq!(rec2.effective_cost.as_ref().unwrap().to_string(), "42.25");
        assert_eq!(rec2.invoice_detail_id.as_deref(), Some("INV-DET-002"));
        assert_eq!(rec2.service_name.as_deref(), Some("Amazon RDS"));

        // Row 3: purchase with empty v1.4 fields (no commitment eligibility)
        let rec3 = &records[2];
        assert_eq!(rec3.charge_category.as_deref(), Some("Purchase"));
        assert!(rec3.effective_cost.is_some());
        assert!(rec3.commitment_program_eligibility_details.is_none());
        assert_eq!(rec3.invoice_detail_id.as_deref(), Some("INV-DET-003"));
    }

    #[test]
    fn test_focus_record_serialization_roundtrip() {
        let csv = usage_csv(
            "1.50",
            &[
                ("ServiceName", "EC2"),
                ("RegionId", "us-east-1"),
                ("ResourceId", "i-12345"),
            ],
        );
        let records = parse_file(&csv).records;
        let rec = &records[0];

        let json = serde_json::to_string(rec).unwrap();
        let rec2: FocusRecord = serde_json::from_str(&json).unwrap();

        assert_eq!(rec2.provider_name, rec.provider_name);
        assert_eq!(rec2.billing_account_id, rec.billing_account_id);
        assert_eq!(rec2.service_name, rec.service_name);
        assert_eq!(rec2.region_id, rec.region_id);
        assert_eq!(rec2.resource_id, rec.resource_id);
        assert_eq!(rec2.effective_cost, rec.effective_cost);
        assert_eq!(rec2.fingerprint_source(), rec.fingerprint_source());
        assert_eq!(
            rec.fingerprint_source(),
            "AWS|123456789012|i-12345||Usage|2024-09-01T00:00:00+00:00|"
        );
    }

    #[test]
    fn duplicate_extensions_keep_the_last_populated_value() {
        for (last, expected) in [("", "one"), ("NULL", "one"), ("two", "two")] {
            let csv = billing_csv(&[("x_key", "one"), ("x_key", last)]);
            let data = parse_focus_csv_from_string(&csv).unwrap();
            assert_eq!(
                data.records[0].extended_attributes["x_key"], expected,
                "{last:?}"
            );
        }
    }

    #[test]
    fn duplicate_headers_use_the_last_cell_supplied_by_each_row() {
        let csv = "ProviderName,BillingAccountId,BillingCurrency,BillingPeriodStart,BillingPeriodEnd,ServiceName,EffectiveCost,ProviderName,ServiceName\n\
                   AWS,123,USD,2024-09-01T00:00:00Z,2024-10-01T00:00:00Z,compute,123.456,Other,NULL\n\
                   AWS,123,USD,2024-09-01T00:00:00Z,2024-10-01T00:00:00Z,storage,abc\n\
                   AWS,123,USD,2024-09-01T00:00:00Z,2024-10-01T00:00:00Z,compute,10,,extra\n";
        let records = parse_focus_csv_from_string(csv).unwrap().records;
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].provider_name, "Other");
        assert!(records[0].service_name.is_none());
        assert_eq!(
            records[0].effective_cost.as_ref().unwrap().to_string(),
            "123.456"
        );
        assert_eq!(records[1].provider_name, "AWS");
        assert_eq!(records[1].service_name.as_deref(), Some("storage"));
        assert!(records[1].effective_cost.is_none());
    }

    #[test]
    fn test_parse_focus_v1_3_fields() {
        let csv = billing_csv(&[
            ("BillingPeriodType", "Calendar"),
            ("ChargeCategory", "Usage"),
            ("EffectiveCost", "1.50"),
            ("EffectiveUnitPrice", "0.75"),
            ("CommitmentDiscountQuantity", "2.5"),
            ("CommitmentDiscountUnit", "vCPU-Hours"),
            ("CapacityReservationId", "cap-res-123"),
            ("CapacityReservationName", "My Capacity Reservation"),
        ]);
        let records = parse_file(&csv).records;
        assert_eq!(records.len(), 1);
        let rec = &records[0];
        assert_eq!(rec.billing_period_type.as_deref(), Some("Calendar"));
        assert_eq!(
            rec.effective_unit_price.as_ref().unwrap(),
            &"0.75".parse::<BigDecimal>().unwrap()
        );
        assert_eq!(
            rec.commitment_discount_quantity.as_ref().unwrap(),
            &"2.5".parse::<BigDecimal>().unwrap()
        );
        assert_eq!(rec.commitment_discount_unit.as_deref(), Some("vCPU-Hours"));
        assert_eq!(rec.capacity_reservation_id.as_deref(), Some("cap-res-123"));
        assert_eq!(
            rec.capacity_reservation_name.as_deref(),
            Some("My Capacity Reservation")
        );
    }

    #[test]
    fn test_charge_periods_parse_in_v1_0_data() {
        // Charge-period columns already existed in the original specification.
        let csv = usage_csv(
            "1.50",
            &[
                ("ChargePeriodStart", "2024-09-15 10:00:00"),
                ("ChargePeriodEnd", "2024-09-15 11:00:00"),
            ],
        );
        let records = parse_file(&csv).records;
        assert_eq!(records.len(), 1);
        assert!(records[0].charge_period_start.is_some());
    }

    #[test]
    fn test_v1_3_fields_missing_in_v1_0_data() {
        let csv = usage_csv("1.50", &[]);
        let records = parse_file(&csv).records;
        let rec = &records[0];
        assert!(rec.billing_period_type.is_none());
        assert!(rec.effective_unit_price.is_none());
        assert!(rec.commitment_discount_quantity.is_none());
        assert!(rec.commitment_discount_unit.is_none());
        assert!(rec.capacity_reservation_id.is_none());
        assert!(rec.capacity_reservation_name.is_none());
    }

    #[test]
    fn test_v1_4_commitment_program_eligibility_details() {
        let json = r#"{"CommitmentPrograms":[{"ProgramType":"Reserved Instance"}]}"#;
        let csv = usage_csv("85.50", &[("CommitmentProgramEligibilityDetails", json)]);
        let records = parse_file(&csv).records;
        let rec = &records[0];
        assert!(rec.commitment_program_eligibility_details.is_some());
        let val = rec.commitment_program_eligibility_details.as_ref().unwrap();
        assert!(val["CommitmentPrograms"][0]["ProgramType"].is_string());
    }

    #[test]
    fn test_v1_4_invoice_detail_id() {
        let csv = usage_csv("85.50", &[("InvoiceDetailId", "INV-DET-001")]);
        let records = parse_file(&csv).records;
        let rec = &records[0];
        assert_eq!(rec.invoice_detail_id.as_deref(), Some("INV-DET-001"));
    }

    #[test]
    fn test_v1_4_allocated_tags_json() {
        let json = r#"{"team":"platform","env":"prod"}"#;
        let csv = usage_csv("85.50", &[("AllocatedTags", json)]);
        let records = parse_file(&csv).records;
        let rec = &records[0];
        assert!(rec.allocated_tags.is_some());
        let val = rec.allocated_tags.as_ref().unwrap();
        assert_eq!(val["team"], "platform");
        assert_eq!(val["env"], "prod");
    }

    #[test]
    fn test_v1_4_allocated_method_details_json() {
        let json = r#"{"method":"proportional","weight":0.5}"#;
        let csv = usage_csv("85.50", &[("AllocatedMethodDetails", json)]);
        let records = parse_file(&csv).records;
        let rec = &records[0];
        assert!(rec.allocated_method_details.is_some());
        assert_eq!(
            rec.allocated_method_details.as_ref().unwrap()["method"],
            "proportional"
        );
    }

    #[test]
    fn test_v1_4_contract_applied_json() {
        let json = r#"{"CommitmentId":"RI-123","CoverageAmount":50}"#;
        let csv = usage_csv("85.50", &[("ContractApplied", json)]);
        let records = parse_file(&csv).records;
        let rec = &records[0];
        assert!(rec.contract_applied.is_some());
        assert_eq!(
            rec.contract_applied.as_ref().unwrap()["CommitmentId"],
            "RI-123"
        );
    }

    #[test]
    fn test_v1_4_null_json_fields_are_none() {
        let csv = usage_csv(
            "85.50",
            &[
                ("AllocatedTags", "NULL"),
                ("AllocatedMethodDetails", "NULL"),
                ("ContractApplied", "NULL"),
                ("CommitmentProgramEligibilityDetails", "NULL"),
                ("InvoiceDetailId", "NULL"),
            ],
        );
        let records = parse_file(&csv).records;
        let rec = &records[0];
        assert!(rec.allocated_tags.is_none());
        assert!(rec.allocated_method_details.is_none());
        assert!(rec.contract_applied.is_none());
        assert!(rec.commitment_program_eligibility_details.is_none());
        assert!(rec.invoice_detail_id.is_none());
    }

    #[test]
    fn test_v1_4_malformed_json_field_is_none() {
        let csv = usage_csv(
            "85.50",
            &[
                ("AllocatedTags", "not-valid-json"),
                ("ContractApplied", "{malformed"),
            ],
        );
        let records = parse_file(&csv).records;
        let rec = &records[0];
        assert!(
            rec.allocated_tags.is_none(),
            "malformed JSON should be None"
        );
        assert!(
            rec.contract_applied.is_none(),
            "malformed JSON should be None"
        );
    }

    #[test]
    fn test_v1_4_fields_missing_in_v1_0_data() {
        let csv = usage_csv("1.50", &[]);
        let records = parse_file(&csv).records;
        let rec = &records[0];
        assert!(rec.allocated_tags.is_none());
        assert!(rec.allocated_method_details.is_none());
        assert!(rec.contract_applied.is_none());
        assert!(rec.commitment_program_eligibility_details.is_none());
        assert!(rec.invoice_detail_id.is_none());
        assert!(rec.allocated_service_name.is_none());
        assert!(rec.principal_id.is_none());
        assert!(rec.credential_id.is_none());
        assert!(rec.requester_details.is_none());
    }

    #[test]
    fn v14_fields_affect_the_model_hint_without_preventing_parsing() {
        for field in [
            ("CommitmentProgramEligibilityDetails", "{}"),
            ("InvoiceDetailId", "INV-DET-001"),
        ] {
            let csv = usage_csv("85.50", &[field]);
            let report = crate::validate_csv(&csv).unwrap();
            assert_eq!(report.focus_version, "1.4", "{field:?}");
            assert_eq!(parse_file(&csv).records.len(), 1, "{field:?}");
        }
    }

    #[test]
    fn v15_requester_and_allocation_fields_preserve_earlier_allocations() {
        let details = serde_json::json!([
            {"key": "Principal", "value": {"Name": "Team, A"}},
            {"key": "Credential", "value": {"Type": "Session"}}
        ]);
        let csv = usage_csv(
            "1.50",
            &[
                ("AllocatedResourceId", "r1"),
                ("AllocatedResourceName", "shared"),
                ("AllocatedMethodId", "m1"),
                ("AllocatedServiceName", "Compute"),
                ("PrincipalId", "00001"),
                ("CredentialId", "00002"),
                ("RequesterDetails", &details.to_string()),
            ],
        );
        let records = parse_file(&csv).records;
        let rec = &records[0];
        assert_eq!(rec.allocated_resource_id.as_deref(), Some("r1"));
        assert_eq!(rec.allocated_resource_name.as_deref(), Some("shared"));
        assert_eq!(rec.allocated_method_id.as_deref(), Some("m1"));
        assert_eq!(rec.allocated_service_name.as_deref(), Some("Compute"));
        assert_eq!(rec.principal_id.as_deref(), Some("00001"));
        assert_eq!(rec.credential_id.as_deref(), Some("00002"));
        assert_eq!(rec.requester_details.as_ref(), Some(&details));
        assert_eq!(rec.extended_attributes, serde_json::json!({}));
    }

    #[test]
    fn tolerant_parser_ignores_missing_or_non_array_requester_details() {
        for value in ["", "NULL", "null", "{}", "42", "not-json"] {
            let csv = usage_csv("1.50", &[("RequesterDetails", value)]);
            assert!(
                parse_file(&csv).records[0].requester_details.is_none(),
                "{value}"
            );
        }
    }

    #[test]
    fn test_unicode_in_string_fields() {
        let csv = usage_csv(
            "1.50",
            &[(
                "BillingAccountName",
                "Accou\u{0308}nt \u{540d}\u{524d} \u{1f680}",
            )],
        );
        let records = parse_file(&csv).records;
        assert_eq!(
            records[0].billing_account_name.as_deref(),
            Some("Accou\u{0308}nt 名前 🚀")
        );
    }

    #[test]
    fn test_very_long_string_field() {
        let long_string = "x".repeat(10000);
        let csv = usage_csv("1.50", &[("ChargeDescription", &long_string)]);
        let records = parse_file(&csv).records;
        assert_eq!(
            records[0].charge_description.as_deref().unwrap().len(),
            10000
        );
    }

    #[test]
    fn test_validation_warnings_produced_for_dirty_data() {
        let csv = usage_csv("200", &[("BilledCost", "200"), ("ListCost", "100")]);
        let parsed = parse_file(&csv);
        assert_eq!(parsed.records.len(), 1);
        assert!(
            !parsed.warnings.is_empty(),
            "Should have validation warnings"
        );
        assert!(
            parsed
                .warnings
                .iter()
                .any(|w| w.rule == crate::validator::ValidationRule::BilledCostPricingAdjustment),
            "Should warn about BilledCost > ListCost"
        );
    }

    #[test]
    fn test_validation_clean_data_no_warnings() {
        let csv = usage_csv("1.50", &[]);
        let parsed = parse_file(&csv);
        assert_eq!(parsed.records.len(), 1);
        assert!(parsed.is_clean(), "Clean data should have no warnings");
    }

    #[test]
    fn test_parsed_focus_data_is_clean_method() {
        let csv = usage_csv("100", &[("BilledCost", "-50")]);
        let parsed = parse_file(&csv);
        assert!(!parsed.is_clean());
        assert!(
            parsed
                .warnings
                .iter()
                .any(|w| w.rule == crate::validator::ValidationRule::NegativeCost)
        );
    }
}
