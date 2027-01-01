-- Focura: Create invoice_details table and its staging table.
--
-- FOCUS 1.4 Invoice Detail dataset: AP reconciliation — match cost lines
-- to invoice line items. 22 columns.
--
-- Links to cost_lines via invoice_detail_id (added in Phase 1 migration 011).
--
-- 22 columns from FOCUS spec:
--   InvoiceDetailId, InvoiceId, InvoiceIssuerName, BillingAccountId,
--   BillingCurrency, BilledCost, ChargeCategory, InvoiceDetailCreated,
--   InvoiceDetailDescription, InvoiceDetailGrain, InvoiceDetailLastUpdated,
--   InvoiceIssueDate, InvoiceIssueStatus, PaymentDueDate, PaymentTerms,
--   ReferenceInvoiceId, BillingPeriodStart, BillingPeriodEnd,
--   PaymentCurrency, PaymentCurrencyBilledCost, PaymentCurrencyInvoiceDetailId,
--   PurchaseOrderNumber

-- ── Production table ────────────────────────────────────────────────

CREATE TABLE invoice_details (
    id                              BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    fingerprint                     BYTEA NOT NULL,
    invoice_detail_id               TEXT,
    invoice_id                      TEXT,
    invoice_issuer_name             TEXT,
    billing_account_id              TEXT,
    billing_currency                TEXT,
    billed_cost                     NUMERIC,
    charge_category                 TEXT,
    invoice_detail_created          TIMESTAMPTZ,
    invoice_detail_description      TEXT,
    invoice_detail_grain            TEXT,
    invoice_detail_last_updated     TIMESTAMPTZ,
    invoice_issue_date              TIMESTAMPTZ,
    invoice_issue_status            TEXT,
    payment_due_date                TIMESTAMPTZ,
    payment_terms                   TEXT,
    reference_invoice_id            TEXT,
    billing_period_start            TIMESTAMPTZ NOT NULL,
    billing_period_end              TIMESTAMPTZ NOT NULL,
    payment_currency                TEXT,
    payment_currency_billed_cost    NUMERIC,
    payment_currency_invoice_detail_id TEXT,
    purchase_order_number           TEXT,
    ingested_at                     TIMESTAMPTZ DEFAULT NOW(),

    CONSTRAINT uq_invoice_details UNIQUE (fingerprint, billing_period_start)
);

CREATE INDEX idx_invoice_details_invoice_id ON invoice_details (invoice_id);
CREATE INDEX idx_invoice_details_issuer ON invoice_details (invoice_issuer_name);
CREATE INDEX idx_invoice_details_account ON invoice_details (billing_account_id);
CREATE INDEX idx_invoice_details_status ON invoice_details (invoice_issue_status);

-- ── Staging table (all TEXT for COPY FROM) ───────────────────────────

CREATE UNLOGGED TABLE staging_invoice_details (
    "InvoiceDetailId"               TEXT,
    "InvoiceId"                     TEXT,
    "InvoiceIssuerName"             TEXT,
    "BillingAccountId"              TEXT,
    "BillingCurrency"               TEXT,
    "BilledCost"                    TEXT,
    "ChargeCategory"                TEXT,
    "InvoiceDetailCreated"          TEXT,
    "InvoiceDetailDescription"      TEXT,
    "InvoiceDetailGrain"            TEXT,
    "InvoiceDetailLastUpdated"      TEXT,
    "InvoiceIssueDate"              TEXT,
    "InvoiceIssueStatus"            TEXT,
    "PaymentDueDate"                TEXT,
    "PaymentTerms"                  TEXT,
    "ReferenceInvoiceId"            TEXT,
    "BillingPeriodStart"            TEXT,
    "BillingPeriodEnd"              TEXT,
    "PaymentCurrency"               TEXT,
    "PaymentCurrencyBilledCost"     TEXT,
    "PaymentCurrencyInvoiceDetailId" TEXT,
    "PurchaseOrderNumber"           TEXT
);
