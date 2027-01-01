-- Focura: Create contract_commitments table and its staging table.
--
-- FOCUS 1.4 Contract Commitment dataset: commitment details (RIs, Savings Plans, etc.).
-- 35 columns: 18 from v1.3 + 17 new in v1.4.
--
-- v1.3 providers may ship this dataset without v1.4 columns —
-- all v1.4 columns are nullable.

-- ── Production table ────────────────────────────────────────────────

CREATE TABLE contract_commitments (
    id                                      BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    fingerprint                             BYTEA NOT NULL,

    -- v1.3 base columns (18)
    contract_commitment_id                  TEXT NOT NULL,
    billing_account_id                      TEXT,
    billing_period_start                    TIMESTAMPTZ NOT NULL,
    billing_period_end                      TIMESTAMPTZ NOT NULL,
    charge_category                         TEXT,
    charge_class                            TEXT,
    charge_description                      TEXT,
    charge_frequency                        TEXT,
    charge_period_start                     TIMESTAMPTZ,
    charge_period_end                       TIMESTAMPTZ,
    commitment_cost                         NUMERIC,
    commitment_quantity                     NUMERIC,
    commitment_unit                         TEXT,
    commitment_category                     TEXT,
    commitment_origin                       TEXT,
    billing_currency                        TEXT,
    provider_name                           TEXT,
    publisher_name                          TEXT,

    -- v1.4 additions (17) — all nullable
    contract_commitment_applicability       JSONB,
    contract_commitment_benefit_category    TEXT,
    contract_commitment_created             TIMESTAMPTZ,
    contract_commitment_discount_percentage NUMERIC,
    contract_commitment_duration_type       TEXT,
    contract_commitment_fulfillment_interval TEXT,
    contract_commitment_last_updated        TIMESTAMPTZ,
    contract_commitment_lifecycle_status    TEXT,
    contract_commitment_model               TEXT,
    contract_commitment_offer_category      TEXT,
    contract_commitment_payment_interval    TEXT,
    contract_commitment_payment_model       TEXT,
    contract_commitment_payment_upfront_percentage NUMERIC,
    pricing_currency                        TEXT,
    pricing_currency_contract_commitment_cost NUMERIC,
    service_provider_name                   TEXT,
    invoice_issuer_name                     TEXT,

    ingested_at                             TIMESTAMPTZ DEFAULT NOW(),

    CONSTRAINT uq_contract_commitments UNIQUE (fingerprint, billing_period_start)
);

CREATE INDEX idx_cc_id ON contract_commitments (contract_commitment_id);
CREATE INDEX idx_cc_status ON contract_commitments (contract_commitment_lifecycle_status);
CREATE INDEX idx_cc_category ON contract_commitments (commitment_category);
CREATE INDEX idx_cc_provider ON contract_commitments (provider_name);

-- ── Staging table (all TEXT for COPY FROM) ───────────────────────────

CREATE UNLOGGED TABLE staging_contract_commitments (
    -- v1.3 base (18)
    "ContractCommitmentId"                  TEXT,
    "BillingAccountId"                      TEXT,
    "BillingPeriodStart"                    TEXT,
    "BillingPeriodEnd"                      TEXT,
    "ChargeCategory"                        TEXT,
    "ChargeClass"                           TEXT,
    "ChargeDescription"                     TEXT,
    "ChargeFrequency"                       TEXT,
    "ChargePeriodStart"                     TEXT,
    "ChargePeriodEnd"                       TEXT,
    "CommitmentCost"                        TEXT,
    "CommitmentQuantity"                    TEXT,
    "CommitmentUnit"                        TEXT,
    "CommitmentCategory"                    TEXT,
    "CommitmentOrigin"                      TEXT,
    "BillingCurrency"                       TEXT,
    "ProviderName"                          TEXT,
    "PublisherName"                         TEXT,
    -- v1.4 additions (17)
    "ContractCommitmentApplicability"       TEXT,
    "ContractCommitmentBenefitCategory"     TEXT,
    "ContractCommitmentCreated"             TEXT,
    "ContractCommitmentDiscountPercentage"  TEXT,
    "ContractCommitmentDurationType"        TEXT,
    "ContractCommitmentFulfillmentInterval" TEXT,
    "ContractCommitmentLastUpdated"         TEXT,
    "ContractCommitmentLifecycleStatus"     TEXT,
    "ContractCommitmentModel"               TEXT,
    "ContractCommitmentOfferCategory"       TEXT,
    "ContractCommitmentPaymentInterval"     TEXT,
    "ContractCommitmentPaymentModel"        TEXT,
    "ContractCommitmentPaymentUpfrontPercentage" TEXT,
    "PricingCurrency"                       TEXT,
    "PricingCurrencyContractCommitmentCost" TEXT,
    "ServiceProviderName"                   TEXT,
    "InvoiceIssuerName"                     TEXT
);
