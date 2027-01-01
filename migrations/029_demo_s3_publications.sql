-- Durable publication evidence for the synthetic daily S3 demo producer.
-- Garage does not enforce conditional PUT. A receipt committed as uploading
-- must never blindly issue another PUT after an unknown or interrupted result.
CREATE TABLE demo_s3_publications (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    storage_identity TEXT NOT NULL,
    stream_version TEXT NOT NULL,
    object_key TEXT NOT NULL,
    billing_day DATE NOT NULL,
    baseline_generation_version TEXT NOT NULL,
    scale_bps INTEGER NOT NULL CHECK (scale_bps > 0 AND scale_bps <= 10000),
    baseline_sha256 TEXT NOT NULL CHECK (baseline_sha256 ~ '^[0-9a-f]{64}$'),
    content_sha256 TEXT NOT NULL CHECK (content_sha256 ~ '^[0-9a-f]{64}$'),
    content_csv TEXT NOT NULL CHECK (octet_length(content_csv) <= 67108864),
    row_count BIGINT NOT NULL CHECK (row_count > 0),
    state TEXT NOT NULL DEFAULT 'prepared'
        CHECK (state IN ('prepared', 'uploading', 'published')),
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    put_started_at TIMESTAMPTZ,
    published_at TIMESTAMPTZ,
    object_etag TEXT,
    UNIQUE (storage_identity, object_key),
    CHECK (
        (state = 'prepared' AND put_started_at IS NULL AND published_at IS NULL)
        OR (state = 'uploading' AND put_started_at IS NOT NULL AND published_at IS NULL)
        OR (state = 'published' AND published_at IS NOT NULL)
    )
);

CREATE FUNCTION guard_demo_s3_publication_evidence()
RETURNS TRIGGER LANGUAGE plpgsql AS $$
BEGIN
    IF ROW(NEW.id, NEW.storage_identity, NEW.stream_version, NEW.object_key,
           NEW.billing_day, NEW.baseline_generation_version, NEW.scale_bps,
           NEW.baseline_sha256, NEW.content_sha256, NEW.content_csv, NEW.row_count,
           NEW.created_at)
       IS DISTINCT FROM
       ROW(OLD.id, OLD.storage_identity, OLD.stream_version, OLD.object_key,
           OLD.billing_day, OLD.baseline_generation_version, OLD.scale_bps,
           OLD.baseline_sha256, OLD.content_sha256, OLD.content_csv, OLD.row_count,
           OLD.created_at) THEN
        RAISE EXCEPTION 'Daily publication identity and payload are immutable';
    END IF;
    IF (OLD.state = 'uploading' AND NEW.state = 'prepared')
       OR (OLD.state = 'published' AND NEW IS DISTINCT FROM OLD)
       OR (OLD.put_started_at IS NOT NULL
           AND NEW.put_started_at IS DISTINCT FROM OLD.put_started_at) THEN
        RAISE EXCEPTION 'Daily publication evidence cannot be rewound or rewritten';
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER guard_demo_s3_publication_evidence
BEFORE UPDATE ON demo_s3_publications
FOR EACH ROW EXECUTE FUNCTION guard_demo_s3_publication_evidence();

CREATE FUNCTION preserve_demo_s3_publication_evidence()
RETURNS TRIGGER LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'Daily publication receipts must be retained';
END;
$$;

CREATE TRIGGER preserve_demo_s3_publication_rows
BEFORE DELETE ON demo_s3_publications
FOR EACH ROW EXECUTE FUNCTION preserve_demo_s3_publication_evidence();

CREATE TRIGGER preserve_demo_s3_publication_table
BEFORE TRUNCATE ON demo_s3_publications
FOR EACH STATEMENT EXECUTE FUNCTION preserve_demo_s3_publication_evidence();
