-- Focura: Pre-create monthly partitions for cost_lines.
--
-- Uses a PL/pgSQL loop to generate partitions for 2024-01 through 2030-12.
-- Skips partitions that already exist (e.g. 2024_09, 2024_10 from migration 001).

DO $$
DECLARE
    month_start DATE := '2024-01-01';
    month_end   DATE;
    part_name   TEXT;
BEGIN
    WHILE month_start < '2031-01-01' LOOP
        month_end := month_start + INTERVAL '1 month';
        part_name := 'cost_lines_' || to_char(month_start, 'YYYY_MM');

        EXECUTE format(
            'CREATE TABLE IF NOT EXISTS %I PARTITION OF cost_lines FOR VALUES FROM (%L) TO (%L)',
            part_name, month_start, month_end
        );

        month_start := month_end;
    END LOOP;
END;
$$;
