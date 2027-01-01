-- Focura: Add 2026-04 partition for v1.3 fixture data.
--
-- The v1.3 Databricks and Vercel fixture data uses billing period 2026-04.

CREATE TABLE IF NOT EXISTS cost_lines_2026_04 PARTITION OF cost_lines
    FOR VALUES FROM ('2026-04-01') TO ('2026-05-01');
