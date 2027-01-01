-- Focura: Create billing_periods table and its staging table.
--
-- FOCUS 1.4 Billing Period dataset: tracks whether a billing period is open or closed.
-- Sparse data — typically <1000 rows per provider. No partitioning needed.
--
-- 6 columns from FOCUS spec:
--   BillingPeriodStart, BillingPeriodEnd, BillingPeriodStatus,
--   BillingPeriodCreated, BillingPeriodLastUpdated, InvoiceIssuerName

-- ── Production table ────────────────────────────────────────────────

CREATE TABLE billing_periods (
    id                          BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    fingerprint                 BYTEA NOT NULL,
    billing_period_start        TIMESTAMPTZ NOT NULL,
    billing_period_end          TIMESTAMPTZ NOT NULL,
    billing_period_status       TEXT NOT NULL,  -- "Open", "Closed"
    billing_period_created      TIMESTAMPTZ,
    billing_period_last_updated TIMESTAMPTZ,
    invoice_issuer_name         TEXT NOT NULL,
    ingested_at                 TIMESTAMPTZ DEFAULT NOW(),

    CONSTRAINT uq_billing_periods UNIQUE (fingerprint, billing_period_start)
);

CREATE INDEX idx_billing_periods_status ON billing_periods (billing_period_status);
CREATE INDEX idx_billing_periods_issuer ON billing_periods (invoice_issuer_name);

-- ── Staging table (all TEXT for COPY FROM) ───────────────────────────

CREATE UNLOGGED TABLE staging_billing_periods (
    "BillingPeriodStart"        TEXT,
    "BillingPeriodEnd"          TEXT,
    "BillingPeriodStatus"       TEXT,
    "BillingPeriodCreated"      TEXT,
    "BillingPeriodLastUpdated"  TEXT,
    "InvoiceIssuerName"         TEXT
);
