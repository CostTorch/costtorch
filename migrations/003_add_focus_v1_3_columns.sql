-- Focura: Add FOCUS 1.3 columns to cost_lines.
--
-- FOCUS 1.3 added billing period type, commitment discount quantities,
-- effective unit price, and capacity reservation fields.
-- These fields are already parsed from CSV but were previously stored
-- in extended_attributes because the columns didn't exist.

-- Billing period type (e.g. "Calendar", "Custom")
ALTER TABLE cost_lines ADD COLUMN IF NOT EXISTS billing_period_type TEXT;

-- Effective unit price after all discounts
ALTER TABLE cost_lines ADD COLUMN IF NOT EXISTS effective_unit_price NUMERIC;

-- Commitment discount quantity and unit
ALTER TABLE cost_lines ADD COLUMN IF NOT EXISTS commitment_discount_quantity NUMERIC;
ALTER TABLE cost_lines ADD COLUMN IF NOT EXISTS commitment_discount_unit TEXT;

-- Capacity reservation (new in FOCUS 1.3)
ALTER TABLE cost_lines ADD COLUMN IF NOT EXISTS capacity_reservation_id TEXT;
ALTER TABLE cost_lines ADD COLUMN IF NOT EXISTS capacity_reservation_name TEXT;
