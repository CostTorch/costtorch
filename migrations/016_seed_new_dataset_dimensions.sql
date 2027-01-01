-- Focura: Seed builtin dimensions for FOCUS 1.4 new dataset tables.
--
-- These dimensions enable querying billing_periods, invoice_details,
-- and contract_commitments tables via the /api/v1/{dataset}/query routes.
--
-- Each dimension maps a human-friendly name to a column expression.

-- billing_periods dimensions
INSERT INTO dimensions (name, label, type, expression) VALUES
    ('billing_period_status',   'Billing Period Status',      'builtin', 'billing_period_status'),
    ('bp_invoice_issuer_name',  'Billing Period Issuer',      'builtin', 'invoice_issuer_name'),
    ('bp_billing_period_start', 'Billing Period Start',       'builtin', 'billing_period_start')
ON CONFLICT (name) DO NOTHING;

-- invoice_details dimensions
INSERT INTO dimensions (name, label, type, expression) VALUES
    ('id_invoice_id',           'Invoice ID',                  'builtin', 'invoice_id'),
    ('id_invoice_issuer_name',  'Invoice Issuer',              'builtin', 'invoice_issuer_name'),
    ('id_billing_account_id',   'Invoice Billing Account',     'builtin', 'billing_account_id'),
    ('id_charge_category',      'Invoice Charge Category',     'builtin', 'charge_category'),
    ('id_invoice_issue_status', 'Invoice Issue Status',        'builtin', 'invoice_issue_status'),
    ('id_invoice_detail_grain', 'Invoice Detail Grain',        'builtin', 'invoice_detail_grain'),
    ('id_billing_currency',     'Invoice Billing Currency',    'builtin', 'billing_currency')
ON CONFLICT (name) DO NOTHING;

-- contract_commitments dimensions
INSERT INTO dimensions (name, label, type, expression) VALUES
    ('cc_contract_commitment_id',               'Contract Commitment ID',            'builtin', 'contract_commitment_id'),
    ('cc_commitment_category',                  'Commitment Category',               'builtin', 'commitment_category'),
    ('cc_provider_name',                        'Commitment Provider',               'builtin', 'provider_name'),
    ('cc_contract_commitment_lifecycle_status', 'Commitment Lifecycle Status',       'builtin', 'contract_commitment_lifecycle_status'),
    ('cc_commitment_origin',                    'Commitment Origin',                 'builtin', 'commitment_origin'),
    ('cc_billing_account_id',                   'Commitment Billing Account',        'builtin', 'billing_account_id'),
    ('cc_charge_category',                      'Commitment Charge Category',        'builtin', 'charge_category'),
    ('cc_commitment_model',                     'Commitment Model',                  'builtin', 'contract_commitment_model'),
    ('cc_billing_currency',                     'Commitment Currency',               'builtin', 'billing_currency')
ON CONFLICT (name) DO NOTHING;
