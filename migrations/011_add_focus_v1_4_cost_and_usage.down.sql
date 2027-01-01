-- Focura: Rollback FOCUS 1.4 Cost and Usage columns.

-- cost_lines
ALTER TABLE cost_lines DROP COLUMN IF EXISTS invoice_detail_id;
ALTER TABLE cost_lines DROP COLUMN IF EXISTS commitment_program_eligibility_details;
ALTER TABLE cost_lines DROP COLUMN IF EXISTS contract_applied;
ALTER TABLE cost_lines DROP COLUMN IF EXISTS allocated_method_details;
ALTER TABLE cost_lines DROP COLUMN IF EXISTS allocated_tags;

-- staging_raw
ALTER TABLE staging_raw DROP COLUMN IF EXISTS "InvoiceDetailId";
ALTER TABLE staging_raw DROP COLUMN IF EXISTS "CommitmentProgramEligibilityDetails";
ALTER TABLE staging_raw DROP COLUMN IF EXISTS "ContractApplied";
ALTER TABLE staging_raw DROP COLUMN IF EXISTS "AllocatedMethodDetails";
ALTER TABLE staging_raw DROP COLUMN IF EXISTS "AllocatedTags";
