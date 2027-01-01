-- Focura: Add FOCUS columns needed for Explore query coverage (Batch 1).
--
-- These columns unblock marketplace/reseller visibility, invoice
-- reconciliation, reservation waste analysis, and account entity queries.
-- All nullable TEXT columns with no default — safe for existing data.

-- Marketplace/reseller visibility (unblocks 6 queries)
ALTER TABLE cost_lines ADD COLUMN IF NOT EXISTS host_provider_name TEXT;

-- Invoice reconciliation (unblocks 3 queries)
ALTER TABLE cost_lines ADD COLUMN IF NOT EXISTS invoice_id TEXT;

-- Reservation waste analysis (unblocks 2 queries)
ALTER TABLE cost_lines ADD COLUMN IF NOT EXISTS capacity_reservation_status TEXT;

-- Account entity classification (unblocks 1 query)
ALTER TABLE cost_lines ADD COLUMN IF NOT EXISTS billing_account_type TEXT;
