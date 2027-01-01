-- Run with psql -XqAt -v ON_ERROR_STOP=1 and pipe to audit_billing_currency.py.
-- The export contains sensitive source data; do not log or commit it.
BEGIN TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY;
SET LOCAL statement_timeout = '5min';
SELECT jsonb_build_object(
    'id', d.id,
    'raw_csv', d.raw_csv,
    'rows', COALESCE((
        SELECT jsonb_agg(jsonb_build_object(
            'id', r.id,
            'ordinal', r.row_ordinal,
            'currency', r.normalized_record->>'billing_currency',
            'active', EXISTS (SELECT 1 FROM cost_lines c WHERE c.source_row_id = r.id)
        ) ORDER BY r.row_ordinal)
        FROM ingestion_source_rows r
        WHERE r.delivery_id = d.id AND r.outcome = 'inserted'
    ), '[]'::jsonb)
)
FROM ingestion_deliveries d
WHERE d.completed_at IS NOT NULL
ORDER BY d.id;
COMMIT;
