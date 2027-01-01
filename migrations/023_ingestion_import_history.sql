-- Operational attempt history for every FOCUS dataset. Unknown billing scopes
-- and unknown counts remain null rather than fabricating periods or records.
ALTER TABLE ingestion_jobs
    ALTER COLUMN period_start DROP NOT NULL,
    ALTER COLUMN period_end DROP NOT NULL,
    ADD COLUMN dataset TEXT,
    ADD COLUMN focus_version_detected TEXT,
    ADD COLUMN focus_version_declared TEXT,
    ADD COLUMN records_rejected BIGINT,
    ADD COLUMN records_replaced BIGINT,
    ADD COLUMN delivery_id BIGINT REFERENCES ingestion_deliveries(id),
    ADD COLUMN replayed BOOLEAN NOT NULL DEFAULT FALSE;

CREATE INDEX idx_ingestion_jobs_source_id ON ingestion_jobs (source_id, id DESC);
CREATE INDEX idx_ingestion_jobs_delivery_id ON ingestion_jobs (delivery_id);

-- Preserve the outcomes that were already archived. Historical retries and
-- non-Cost-and-Usage imports were not recorded and cannot be reconstructed.
INSERT INTO ingestion_jobs (
    source_id, status, records_found, records_ingested, records_deduped,
    records_rejected, records_replaced, dataset, focus_version_detected,
    focus_version_declared, delivery_id, started_at, completed_at, created_at
)
SELECT source_id,
    CASE
        WHEN COALESCE((result->>'records_rejected')::bigint, 0) = 0 THEN 'success'
        WHEN COALESCE((result->>'records_ingested')::bigint, 0)
           + COALESCE((result->>'records_deduped')::bigint, 0) > 0 THEN 'partial_success'
        ELSE 'rejected'
    END,
    (result->>'records_total')::bigint,
    (result->>'records_ingested')::bigint,
    (result->>'records_deduped')::bigint,
    (result->>'records_rejected')::bigint,
    COALESCE((result->>'records_replaced')::bigint, 0),
    'cost_and_usage', result->'conformance'->>'version_detected',
    result->'trust'->'declaration'->>'focus_version', id,
    created_at, completed_at, created_at
FROM ingestion_deliveries
WHERE result IS NOT NULL
ORDER BY id;
