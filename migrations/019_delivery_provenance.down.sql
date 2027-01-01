DO $$
BEGIN
    LOCK TABLE cost_lines IN ACCESS EXCLUSIVE MODE;

    IF EXISTS (SELECT 1 FROM ingestion_deliveries) THEN
        RAISE EXCEPTION 'cannot downgrade while ingestion delivery provenance exists';
    END IF;
END;
$$;

DROP TRIGGER IF EXISTS cost_lines_source_row_guard ON cost_lines;
DROP FUNCTION IF EXISTS validate_cost_line_source_row();
DROP TRIGGER IF EXISTS ingestion_source_rows_truncate_guard ON ingestion_source_rows;
DROP TRIGGER IF EXISTS ingestion_deliveries_truncate_guard ON ingestion_deliveries;
DROP FUNCTION IF EXISTS reject_ingestion_archive_truncate();
DROP TRIGGER IF EXISTS ingestion_source_rows_archive_guard ON ingestion_source_rows;
DROP FUNCTION IF EXISTS guard_ingestion_source_row_archive();
DROP TRIGGER IF EXISTS ingestion_deliveries_source_guard ON ingestion_deliveries;
DROP FUNCTION IF EXISTS lock_delivery_source_namespace();
DROP TRIGGER IF EXISTS ingestion_deliveries_archive_guard ON ingestion_deliveries;
DROP FUNCTION IF EXISTS guard_ingestion_delivery_archive();
DROP TRIGGER IF EXISTS sources_delivery_name_guard ON sources;
DROP FUNCTION IF EXISTS guard_delivery_source_name();

ALTER TABLE cost_lines DROP CONSTRAINT IF EXISTS uq_cost_lines_source_row_period;
DROP INDEX IF EXISTS idx_cost_lines_source_row_id;
ALTER TABLE cost_lines DROP COLUMN IF EXISTS source_row_id;
DROP TABLE IF EXISTS ingestion_source_rows;
DROP TABLE IF EXISTS ingestion_deliveries;
