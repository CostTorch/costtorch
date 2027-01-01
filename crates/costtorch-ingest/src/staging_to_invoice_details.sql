-- Staging → production transform for invoice_details.
--
-- Inserts staging_invoice_details rows into invoice_details with:
--   - SHA256 fingerprint from digest()
--   - nullif_text() for empty-string/'NULL' → NULL conversion
--   - safe_numeric() / safe_timestamptz() for robust type casting
--   - ON CONFLICT DO NOTHING for idempotent deduplication
--
-- Helper functions (nullif_text, safe_numeric, safe_timestamptz) are created
-- by migration 008_create_staging_raw.sql.

INSERT INTO invoice_details (
    fingerprint,
    invoice_detail_id, invoice_id, invoice_issuer_name,
    billing_account_id, billing_currency, billed_cost,
    charge_category,
    invoice_detail_created, invoice_detail_description,
    invoice_detail_grain, invoice_detail_last_updated,
    invoice_issue_date, invoice_issue_status,
    payment_due_date, payment_terms,
    reference_invoice_id,
    billing_period_start, billing_period_end,
    payment_currency, payment_currency_billed_cost,
    payment_currency_invoice_detail_id,
    purchase_order_number
)
SELECT
    digest(
        COALESCE("InvoiceDetailId", '') || '|' ||
        COALESCE("InvoiceId", '') || '|' ||
        COALESCE("InvoiceIssuerName", '') || '|' ||
        COALESCE("BillingAccountId", '') || '|' ||
        COALESCE("ChargeCategory", '') || '|' ||
        COALESCE("BillingPeriodStart", '') || '|' ||
        COALESCE("BilledCost", ''),
        'sha256'
    ),
    nullif_text("InvoiceDetailId"),
    nullif_text("InvoiceId"),
    nullif_text("InvoiceIssuerName"),
    nullif_text("BillingAccountId"),
    nullif_text("BillingCurrency"),
    focus_numeric_v3("BilledCost"),
    nullif_text("ChargeCategory"),
    focus_timestamptz_v3("InvoiceDetailCreated"),
    nullif_text("InvoiceDetailDescription"),
    nullif_text("InvoiceDetailGrain"),
    focus_timestamptz_v3("InvoiceDetailLastUpdated"),
    focus_timestamptz_v3("InvoiceIssueDate"),
    nullif_text("InvoiceIssueStatus"),
    focus_timestamptz_v3("PaymentDueDate"),
    nullif_text("PaymentTerms"),
    nullif_text("ReferenceInvoiceId"),
    focus_timestamptz_v3("BillingPeriodStart"),
    focus_timestamptz_v3("BillingPeriodEnd"),
    nullif_text("PaymentCurrency"),
    focus_numeric_v3("PaymentCurrencyBilledCost"),
    nullif_text("PaymentCurrencyInvoiceDetailId"),
    nullif_text("PurchaseOrderNumber")
FROM staging_invoice_details
ON CONFLICT (fingerprint, billing_period_start) DO NOTHING;
