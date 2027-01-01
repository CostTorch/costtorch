DROP TABLE IF EXISTS allocation_telemetry_records;
DROP TABLE IF EXISTS allocation_streams;

ALTER TABLE dimensions
    DROP CONSTRAINT IF EXISTS dimensions_allocation_definition_check,
    DROP COLUMN IF EXISTS definition_hash,
    DROP COLUMN IF EXISTS revision,
    DROP COLUMN IF EXISTS allocation;
