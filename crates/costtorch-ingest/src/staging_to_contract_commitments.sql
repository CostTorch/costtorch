-- Staging → production transform for contract_commitments.
--
-- Inserts staging_contract_commitments rows into contract_commitments with:
--   - SHA256 fingerprint from digest()
--   - nullif_text() for empty-string/'NULL' → NULL conversion
--   - strict exact numeric / UTC timestamp conversion
--   - JSONB parsing for ContractCommitmentApplicability
--   - ON CONFLICT DO NOTHING for idempotent deduplication
--
-- The official FOCUS 1.3 dataset has contract periods, not billing periods.
-- Legacy columns remain readable without inventing contract metadata for them.

-- Hash only typed persisted fields. Temporary provider columns do not change
-- identity; equivalent decimal scales and timestamp spellings share a hash.
-- Keep the historical fingerprint expression intact for legacy replays.
WITH normalized AS (
SELECT
    nullif_text("ContractId") AS contract_id,
    focus_timestamptz_v3("ContractPeriodStart") AS contract_period_start,
    focus_timestamptz_v3("ContractPeriodEnd") AS contract_period_end,
    trim_scale(focus_numeric_v3("ContractCommitmentCost")) AS contract_commitment_cost,
    trim_scale(focus_numeric_v3("ContractCommitmentQuantity")) AS contract_commitment_quantity,
    nullif_text("ContractCommitmentUnit") AS contract_commitment_unit,
    nullif_text("ContractCommitmentCategory") AS contract_commitment_category,
    nullif_text("ContractCommitmentType") AS contract_commitment_type,
    nullif_text("ContractCommitmentDescription") AS contract_commitment_description,
    focus_timestamptz_v3("ContractCommitmentPeriodStart") AS contract_commitment_period_start,
    focus_timestamptz_v3("ContractCommitmentPeriodEnd") AS contract_commitment_period_end,
    nullif_text("ContractCommitmentId") AS contract_commitment_id,
    nullif_text("BillingAccountId") AS billing_account_id,
    focus_timestamptz_v3("BillingPeriodStart") AS billing_period_start,
    focus_timestamptz_v3("BillingPeriodEnd") AS billing_period_end,
    nullif_text("ChargeCategory") AS charge_category,
    nullif_text("ChargeClass") AS charge_class,
    nullif_text("ChargeDescription") AS charge_description,
    nullif_text("ChargeFrequency") AS charge_frequency,
    focus_timestamptz_v3("ChargePeriodStart") AS charge_period_start,
    focus_timestamptz_v3("ChargePeriodEnd") AS charge_period_end,
    trim_scale(COALESCE(focus_numeric_v3("ContractCommitmentCost"), focus_numeric_v3("CommitmentCost"))) AS commitment_cost,
    trim_scale(COALESCE(focus_numeric_v3("ContractCommitmentQuantity"), focus_numeric_v3("CommitmentQuantity"))) AS commitment_quantity,
    COALESCE(nullif_text("ContractCommitmentUnit"), nullif_text("CommitmentUnit")) AS commitment_unit,
    COALESCE(nullif_text("ContractCommitmentCategory"), nullif_text("CommitmentCategory")) AS commitment_category,
    nullif_text("CommitmentOrigin") AS commitment_origin,
    nullif_text("BillingCurrency") AS billing_currency,
    COALESCE(nullif_text("ServiceProviderName"), nullif_text("ProviderName")) AS provider_name,
    nullif_text("PublisherName") AS publisher_name,
    focus_json_object_v3("ContractCommitmentApplicability") AS contract_commitment_applicability,
    nullif_text("ContractCommitmentBenefitCategory") AS contract_commitment_benefit_category,
    focus_timestamptz_v3("ContractCommitmentCreated") AS contract_commitment_created,
    trim_scale(focus_numeric_v3("ContractCommitmentDiscountPercentage")) AS contract_commitment_discount_percentage,
    nullif_text("ContractCommitmentDurationType") AS contract_commitment_duration_type,
    nullif_text("ContractCommitmentFulfillmentInterval") AS contract_commitment_fulfillment_interval,
    focus_timestamptz_v3("ContractCommitmentLastUpdated") AS contract_commitment_last_updated,
    nullif_text("ContractCommitmentLifecycleStatus") AS contract_commitment_lifecycle_status,
    nullif_text("ContractCommitmentModel") AS contract_commitment_model,
    nullif_text("ContractCommitmentOfferCategory") AS contract_commitment_offer_category,
    nullif_text("ContractCommitmentPaymentInterval") AS contract_commitment_payment_interval,
    nullif_text("ContractCommitmentPaymentModel") AS contract_commitment_payment_model,
    trim_scale(focus_numeric_v3("ContractCommitmentPaymentUpfrontPercentage")) AS contract_commitment_payment_upfront_percentage,
    nullif_text("PricingCurrency") AS pricing_currency,
    trim_scale(focus_numeric_v3("PricingCurrencyContractCommitmentCost")) AS pricing_currency_contract_commitment_cost,
    nullif_text("ServiceProviderName") AS service_provider_name,
    nullif_text("InvoiceIssuerName") AS invoice_issuer_name,
    digest(
        COALESCE("ServiceProviderName", "ProviderName", '') || '|' ||
        COALESCE("ContractCommitmentId", '') || '|' ||
        COALESCE("BillingAccountId", '') || '|' ||
        COALESCE("BillingPeriodStart", '') || '|' ||
        COALESCE("CommitmentCost", ''),
        'sha256'
    ) AS legacy_fingerprint
FROM staging_contract_commitments
)
INSERT INTO contract_commitments (
    fingerprint,
    -- Official FOCUS 1.3 fields (ID and currency are shared below).
    contract_id, contract_period_start, contract_period_end,
    contract_commitment_cost, contract_commitment_quantity, contract_commitment_unit,
    contract_commitment_category, contract_commitment_type, contract_commitment_description,
    contract_commitment_period_start, contract_commitment_period_end,
    -- Legacy compatibility columns
    contract_commitment_id, billing_account_id,
    billing_period_start, billing_period_end,
    charge_category, charge_class, charge_description, charge_frequency,
    charge_period_start, charge_period_end,
    commitment_cost, commitment_quantity, commitment_unit,
    commitment_category, commitment_origin,
    billing_currency,
    provider_name, publisher_name,
    -- v1.4 additions
    contract_commitment_applicability,
    contract_commitment_benefit_category,
    contract_commitment_created,
    contract_commitment_discount_percentage,
    contract_commitment_duration_type,
    contract_commitment_fulfillment_interval,
    contract_commitment_last_updated,
    contract_commitment_lifecycle_status,
    contract_commitment_model,
    contract_commitment_offer_category,
    contract_commitment_payment_interval,
    contract_commitment_payment_model,
    contract_commitment_payment_upfront_percentage,
    pricing_currency,
    pricing_currency_contract_commitment_cost,
    service_provider_name,
    invoice_issuer_name
)
SELECT
    CASE WHEN contract_id IS NOT NULL THEN
        digest(((to_jsonb(normalized) - 'legacy_fingerprint') || jsonb_build_object(
            'contract_period_start', trim_scale(EXTRACT(EPOCH FROM contract_period_start)),
            'contract_period_end', trim_scale(EXTRACT(EPOCH FROM contract_period_end)),
            'contract_commitment_period_start', trim_scale(EXTRACT(EPOCH FROM contract_commitment_period_start)),
            'contract_commitment_period_end', trim_scale(EXTRACT(EPOCH FROM contract_commitment_period_end)),
            'billing_period_start', trim_scale(EXTRACT(EPOCH FROM billing_period_start)),
            'billing_period_end', trim_scale(EXTRACT(EPOCH FROM billing_period_end)),
            'charge_period_start', trim_scale(EXTRACT(EPOCH FROM charge_period_start)),
            'charge_period_end', trim_scale(EXTRACT(EPOCH FROM charge_period_end)),
            'contract_commitment_created', trim_scale(EXTRACT(EPOCH FROM contract_commitment_created)),
            'contract_commitment_last_updated', trim_scale(EXTRACT(EPOCH FROM contract_commitment_last_updated))
        ))::text, 'sha256')
    ELSE legacy_fingerprint END,
    contract_id,
    contract_period_start,
    contract_period_end,
    contract_commitment_cost,
    contract_commitment_quantity,
    contract_commitment_unit,
    contract_commitment_category,
    contract_commitment_type,
    contract_commitment_description,
    contract_commitment_period_start,
    contract_commitment_period_end,
    contract_commitment_id,
    billing_account_id,
    billing_period_start,
    billing_period_end,
    charge_category,
    charge_class,
    charge_description,
    charge_frequency,
    charge_period_start,
    charge_period_end,
    commitment_cost,
    commitment_quantity,
    commitment_unit,
    commitment_category,
    commitment_origin,
    billing_currency,
    provider_name,
    publisher_name,
    contract_commitment_applicability,
    contract_commitment_benefit_category,
    contract_commitment_created,
    contract_commitment_discount_percentage,
    contract_commitment_duration_type,
    contract_commitment_fulfillment_interval,
    contract_commitment_last_updated,
    contract_commitment_lifecycle_status,
    contract_commitment_model,
    contract_commitment_offer_category,
    contract_commitment_payment_interval,
    contract_commitment_payment_model,
    contract_commitment_payment_upfront_percentage,
    pricing_currency,
    pricing_currency_contract_commitment_cost,
    service_provider_name,
    invoice_issuer_name
FROM normalized
ON CONFLICT (fingerprint, billing_period_start) DO NOTHING;
