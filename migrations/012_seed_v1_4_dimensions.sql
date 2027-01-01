-- Focura: Seed new builtin dimensions for FOCUS 1.4 + backfilled 1.3.

INSERT INTO dimensions (name, label, type, expression) VALUES
    ('invoice_detail_id',                    'Invoice Detail ID',           'builtin', 'invoice_detail_id'),
    ('commitment_program_eligibility',       'Commitment Program Eligibility', 'builtin', 'commitment_program_eligibility_details'),
    ('contract_applied',                     'Contract Applied',             'builtin', 'contract_applied'),
    ('allocated_tags',                       'Allocated Tags',               'builtin', 'allocated_tags'),
    ('allocated_method_details',             'Allocation Method Details',     'builtin', 'allocated_method_details')
ON CONFLICT (name) DO NOTHING;
