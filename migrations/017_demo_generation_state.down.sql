DROP TABLE IF EXISTS demo_generation_state;
DROP INDEX IF EXISTS uq_billing_periods_issuer_month;

DO $$
DECLARE
    month_start DATE := '2023-01-01';
    part_name   TEXT;
BEGIN
    WHILE month_start < '2024-01-01' LOOP
        part_name := 'cost_lines_' || to_char(month_start, 'YYYY_MM');
        EXECUTE format('DROP TABLE IF EXISTS %I', part_name);
        month_start := month_start + INTERVAL '1 month';
    END LOOP;
END;
$$;
