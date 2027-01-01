-- Focura: history-aware demo generation support.
--
-- The public demo needs a literal trailing 36-month window in 2026, which
-- reaches into 2023. The state table stores validated monthly world plans so
-- retries reuse the same names and resource identities, including when an AI
-- model supplied the non-billing enrichment.

DO $$
DECLARE
    month_start DATE := '2023-01-01';
    month_end   DATE;
    part_name   TEXT;
BEGIN
    WHILE month_start < '2024-01-01' LOOP
        month_end := month_start + INTERVAL '1 month';
        part_name := 'cost_lines_' || to_char(month_start, 'YYYY_MM');
        EXECUTE format(
            'CREATE TABLE IF NOT EXISTS %I PARTITION OF cost_lines FOR VALUES FROM (%L) TO (%L)',
            part_name, month_start, month_end
        );
        month_start := month_end;
    END LOOP;
END;
$$;

-- A billing period is one logical record per invoice issuer and month. Keep
-- the newest/closed version before enforcing that business key so Open →
-- Closed deliveries update instead of accumulating contradictory rows.
WITH ranked AS (
    SELECT id,
           ROW_NUMBER() OVER (
               PARTITION BY billing_period_start, invoice_issuer_name
               ORDER BY (billing_period_status = 'Closed') DESC,
                        billing_period_last_updated DESC NULLS LAST,
                        id DESC
           ) AS row_number
    FROM billing_periods
)
DELETE FROM billing_periods
WHERE id IN (SELECT id FROM ranked WHERE row_number > 1);

CREATE UNIQUE INDEX IF NOT EXISTS uq_billing_periods_issuer_month
    ON billing_periods (billing_period_start, invoice_issuer_name);

CREATE TABLE demo_generation_state (
    generation_version    TEXT NOT NULL,
    billing_period_start  DATE NOT NULL,
    plan                  JSONB NOT NULL,
    enrichment_source     TEXT NOT NULL CHECK (enrichment_source IN ('ai', 'fallback', 'cached')),
    materialized_at       TIMESTAMPTZ,
    created_at            TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at            TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (generation_version, billing_period_start)
);

CREATE INDEX idx_demo_generation_state_period
    ON demo_generation_state (billing_period_start);
