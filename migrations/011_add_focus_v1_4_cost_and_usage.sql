-- Focura: Add FOCUS 1.4 Cost and Usage columns + backfill missing 1.3 columns.
--
-- All changes are additive (ALTER TABLE ADD COLUMN) — no data migration needed.
-- The COPY-based ingestion pipeline dynamically maps CSV headers to staging columns,
-- so new columns are automatically handled when present in incoming data.
-- Combined with COALESCE bridges in staging_to_production.sql, all FOCUS versions
-- (1.0–1.4) can be ingested simultaneously.

-- ── staging_raw additions ────────────────────────────────────────────
-- Backfilled from 1.3
ALTER TABLE staging_raw ADD COLUMN IF NOT EXISTS "AllocatedTags" TEXT;
ALTER TABLE staging_raw ADD COLUMN IF NOT EXISTS "AllocatedMethodDetails" TEXT;
ALTER TABLE staging_raw ADD COLUMN IF NOT EXISTS "ContractApplied" TEXT;
-- Added in 1.4
ALTER TABLE staging_raw ADD COLUMN IF NOT EXISTS "CommitmentProgramEligibilityDetails" TEXT;
ALTER TABLE staging_raw ADD COLUMN IF NOT EXISTS "InvoiceDetailId" TEXT;

-- ── cost_lines additions ────────────────────────────────────────────
-- Backfilled from 1.3
ALTER TABLE cost_lines ADD COLUMN IF NOT EXISTS allocated_tags JSONB;
ALTER TABLE cost_lines ADD COLUMN IF NOT EXISTS allocated_method_details JSONB;
ALTER TABLE cost_lines ADD COLUMN IF NOT EXISTS contract_applied JSONB;
-- New in 1.4
ALTER TABLE cost_lines ADD COLUMN IF NOT EXISTS commitment_program_eligibility_details JSONB;
ALTER TABLE cost_lines ADD COLUMN IF NOT EXISTS invoice_detail_id TEXT;
