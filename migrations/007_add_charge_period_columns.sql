-- Focura: Add charge period columns to cost_lines.
--
-- FOCUS 1.2 added ChargePeriodStart/End which are parsed from CSV
-- but were silently dropped during insertion because the DB columns
-- didn't exist. This migration adds them.

-- Start of the charge period (when the usage actually occurred)
ALTER TABLE cost_lines ADD COLUMN IF NOT EXISTS charge_period_start TIMESTAMPTZ;

-- End of the charge period
ALTER TABLE cost_lines ADD COLUMN IF NOT EXISTS charge_period_end TIMESTAMPTZ;
