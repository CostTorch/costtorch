-- Correct the Contract Commitment dataset to the 13 official FOCUS 1.3 columns.
-- Migration 015 used a historical, nonstandard shape. Keep those columns and
-- rows intact; unknown contract identities and periods must not be fabricated.
ALTER TABLE contract_commitments
    ALTER COLUMN billing_period_start DROP NOT NULL,
    ALTER COLUMN billing_period_end DROP NOT NULL,
    ADD COLUMN contract_id TEXT,
    ADD COLUMN contract_period_start TIMESTAMPTZ,
    ADD COLUMN contract_period_end TIMESTAMPTZ,
    ADD COLUMN contract_commitment_cost NUMERIC,
    ADD COLUMN contract_commitment_quantity NUMERIC,
    ADD COLUMN contract_commitment_unit TEXT,
    ADD COLUMN contract_commitment_category TEXT,
    ADD COLUMN contract_commitment_type TEXT,
    ADD COLUMN contract_commitment_description TEXT,
    ADD COLUMN contract_commitment_period_start TIMESTAMPTZ,
    ADD COLUMN contract_commitment_period_end TIMESTAMPTZ;

-- Official commitments have no billing period. NULLS NOT DISTINCT makes exact
-- replays idempotent while preserving the existing legacy fingerprint keys.
ALTER TABLE contract_commitments DROP CONSTRAINT uq_contract_commitments;
ALTER TABLE contract_commitments ADD CONSTRAINT uq_contract_commitments
    UNIQUE NULLS NOT DISTINCT (fingerprint, billing_period_start);

CREATE INDEX idx_cc_contract_id ON contract_commitments (contract_id);
CREATE INDEX idx_cc_commitment_period ON contract_commitments (contract_commitment_period_start);

ALTER TABLE staging_contract_commitments
    ADD COLUMN "ContractId" TEXT,
    ADD COLUMN "ContractPeriodStart" TEXT,
    ADD COLUMN "ContractPeriodEnd" TEXT,
    ADD COLUMN "ContractCommitmentCost" TEXT,
    ADD COLUMN "ContractCommitmentQuantity" TEXT,
    ADD COLUMN "ContractCommitmentUnit" TEXT,
    ADD COLUMN "ContractCommitmentCategory" TEXT,
    ADD COLUMN "ContractCommitmentType" TEXT,
    ADD COLUMN "ContractCommitmentDescription" TEXT,
    ADD COLUMN "ContractCommitmentPeriodStart" TEXT,
    ADD COLUMN "ContractCommitmentPeriodEnd" TEXT;

INSERT INTO dimensions (name, label, type, expression) VALUES
    ('cc_contract_id', 'Contract ID', 'builtin', 'contract_id'),
    ('cc_contract_period_start', 'Contract Period Start', 'builtin', 'contract_period_start'),
    ('cc_contract_period_end', 'Contract Period End', 'builtin', 'contract_period_end'),
    ('cc_contract_commitment_category', 'Contract Commitment Category', 'builtin', 'contract_commitment_category'),
    ('cc_contract_commitment_type', 'Contract Commitment Type', 'builtin', 'contract_commitment_type'),
    ('cc_contract_commitment_description', 'Contract Commitment Description', 'builtin', 'contract_commitment_description'),
    ('cc_contract_commitment_unit', 'Contract Commitment Unit', 'builtin', 'contract_commitment_unit'),
    ('cc_contract_commitment_period_start', 'Contract Commitment Period Start', 'builtin', 'contract_commitment_period_start'),
    ('cc_contract_commitment_period_end', 'Contract Commitment Period End', 'builtin', 'contract_commitment_period_end')
ON CONFLICT (name) DO NOTHING;
