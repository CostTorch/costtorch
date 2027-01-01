-- Focura: Rollback migration 016 — remove seeded dimensions for new datasets.

DELETE FROM dimensions WHERE name IN (
    -- billing_periods
    'billing_period_status',
    'bp_invoice_issuer_name',
    'bp_billing_period_start',
    -- invoice_details
    'id_invoice_id',
    'id_invoice_issuer_name',
    'id_billing_account_id',
    'id_charge_category',
    'id_invoice_issue_status',
    'id_invoice_detail_grain',
    'id_billing_currency',
    -- contract_commitments
    'cc_contract_commitment_id',
    'cc_commitment_category',
    'cc_provider_name',
    'cc_contract_commitment_lifecycle_status',
    'cc_commitment_origin',
    'cc_billing_account_id',
    'cc_charge_category',
    'cc_commitment_model',
    'cc_billing_currency'
);
