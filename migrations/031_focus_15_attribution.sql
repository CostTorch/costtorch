-- New attribution fields describe existing charges; never create extra spend rows.
ALTER TABLE cost_lines
    ADD COLUMN allocated_service_name TEXT,
    ADD COLUMN principal_id TEXT,
    ADD COLUMN credential_id TEXT,
    ADD COLUMN requester_details JSONB CHECK (jsonb_typeof(requester_details) = 'array');

ALTER TABLE staging_raw
    ADD COLUMN "AllocatedServiceName" TEXT,
    ADD COLUMN "PrincipalId" TEXT,
    ADD COLUMN "CredentialId" TEXT,
    ADD COLUMN "RequesterDetails" TEXT;

-- RequesterDetails may contain personal data. Do not expose it as a dimension.
INSERT INTO dimensions (name, label, type, expression) VALUES
    ('allocated_service', 'Allocated Service', 'builtin', 'allocated_service_name'),
    ('principal_id', 'Principal ID', 'builtin', 'principal_id'),
    ('credential_id', 'Credential ID', 'builtin', 'credential_id')
ON CONFLICT (name) DO NOTHING;
