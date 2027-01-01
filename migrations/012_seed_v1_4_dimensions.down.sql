-- Focura: Rollback v1.4 dimension seeds.

DELETE FROM dimensions WHERE name = 'invoice_detail_id';
DELETE FROM dimensions WHERE name = 'commitment_program_eligibility';
DELETE FROM dimensions WHERE name = 'contract_applied';
DELETE FROM dimensions WHERE name = 'allocated_tags';
DELETE FROM dimensions WHERE name = 'allocated_method_details';
