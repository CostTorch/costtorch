-- Focura: Dynamic monthly partition management and dead-table cleanup.
--
-- Creates any missing monthly partition for cost_lines on demand so ingestion
-- handles billing periods before 2024-01 and after 2030-12 without manual DDL.

CREATE OR REPLACE FUNCTION ensure_cost_lines_partition(period_start TIMESTAMPTZ)
RETURNS VOID
LANGUAGE plpgsql
AS $$
DECLARE
    month_start TIMESTAMPTZ;
    month_end   TIMESTAMPTZ;
    part_name   TEXT;
BEGIN
    IF period_start IS NULL OR NOT isfinite(period_start) THEN
        RETURN;
    END IF;
    month_start := date_trunc('month', period_start AT TIME ZONE 'UTC') AT TIME ZONE 'UTC';
    IF month_start < TIMESTAMPTZ '0001-01-01 00:00:00+00' THEN
        RETURN;
    END IF;
    part_name := 'cost_lines_' || to_char(month_start AT TIME ZONE 'UTC', 'YYYY_MM');
    -- Avoid DDL lock acquisition on the hot path when the partition already exists.
    IF to_regclass(format('%I', part_name)) IS NOT NULL THEN
        RETURN;
    END IF;
    month_end := month_start + INTERVAL '1 month';
    EXECUTE format(
        'CREATE TABLE IF NOT EXISTS %I PARTITION OF cost_lines FOR VALUES FROM (%L) TO (%L)',
        part_name, month_start, month_end
    );
END;
$$;

-- Remove the unused legacy saved_views table (superseded by published_charts).
DROP TABLE IF EXISTS saved_views;
