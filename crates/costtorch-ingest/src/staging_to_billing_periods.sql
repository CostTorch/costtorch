-- Staging → production transform for billing_periods.
--
-- Inserts staging_billing_periods rows into billing_periods with:
--   - SHA256 fingerprint from digest()
--   - nullif_text() for empty-string/'NULL' → NULL conversion
--   - safe_timestamptz() for robust type casting
--   - ON CONFLICT DO NOTHING for idempotent deduplication
--
-- Helper functions (nullif_text, safe_timestamptz) are created
-- by migration 008_create_staging_raw.sql.

INSERT INTO billing_periods (
    fingerprint,
    billing_period_start, billing_period_end,
    billing_period_status,
    billing_period_created, billing_period_last_updated,
    invoice_issuer_name
)
SELECT
    digest(
        COALESCE("BillingPeriodStart", '') || '|' ||
        COALESCE("BillingPeriodEnd", '') || '|' ||
        COALESCE("BillingPeriodStatus", '') || '|' ||
        COALESCE("InvoiceIssuerName", ''),
        'sha256'
    ),
    focus_timestamptz_v3("BillingPeriodStart"),
    focus_timestamptz_v3("BillingPeriodEnd"),
    nullif_text("BillingPeriodStatus"),
    focus_timestamptz_v3("BillingPeriodCreated"),
    focus_timestamptz_v3("BillingPeriodLastUpdated"),
    nullif_text("InvoiceIssuerName")
FROM staging_billing_periods
ON CONFLICT (billing_period_start, invoice_issuer_name) DO UPDATE SET
    fingerprint = EXCLUDED.fingerprint,
    billing_period_end = EXCLUDED.billing_period_end,
    billing_period_status = EXCLUDED.billing_period_status,
    billing_period_created = EXCLUDED.billing_period_created,
    billing_period_last_updated = EXCLUDED.billing_period_last_updated
WHERE billing_periods.fingerprint IS DISTINCT FROM EXCLUDED.fingerprint
   OR billing_periods.billing_period_end IS DISTINCT FROM EXCLUDED.billing_period_end
   OR billing_periods.billing_period_status IS DISTINCT FROM EXCLUDED.billing_period_status
   OR billing_periods.billing_period_created IS DISTINCT FROM EXCLUDED.billing_period_created
   OR billing_periods.billing_period_last_updated IS DISTINCT FROM EXCLUDED.billing_period_last_updated;
