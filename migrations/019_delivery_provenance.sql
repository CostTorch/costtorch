-- Immutable delivery ledger and active cost-line provenance.

INSERT INTO sources (name, connector, config)
VALUES ('file-upload', 'file', '{"namespace":"shared-upload"}'::jsonb)
ON CONFLICT (name) DO NOTHING;

CREATE TABLE ingestion_deliveries (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    source_id BIGINT NOT NULL REFERENCES sources(id),
    delivery_key TEXT NOT NULL CHECK (delivery_key <> ''),
    content_sha256 BYTEA NOT NULL CHECK (octet_length(content_sha256) = 32),
    raw_csv TEXT NOT NULL,
    policy TEXT NOT NULL CHECK (policy IN ('warn', 'strict')),
    validation_version TEXT NOT NULL CHECK (validation_version <> ''),
    normalization_version TEXT NOT NULL CHECK (normalization_version <> ''),
    request_mode JSONB NOT NULL CHECK (jsonb_typeof(request_mode) = 'object'),
    result JSONB,
    supersedes_delivery_id BIGINT UNIQUE REFERENCES ingestion_deliveries(id),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    completed_at TIMESTAMPTZ,
    CONSTRAINT uq_ingestion_deliveries_source_key UNIQUE (source_id, delivery_key),
    CONSTRAINT ck_ingestion_deliveries_not_self_superseding CHECK (supersedes_delivery_id IS NULL OR supersedes_delivery_id <> id),
    CONSTRAINT ck_ingestion_deliveries_completion CHECK ((result IS NULL) = (completed_at IS NULL))
);
CREATE INDEX idx_ingestion_deliveries_source_created ON ingestion_deliveries (source_id, created_at DESC);

CREATE TABLE ingestion_source_rows (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    delivery_id BIGINT NOT NULL REFERENCES ingestion_deliveries(id),
    row_ordinal BIGINT NOT NULL CHECK (row_ordinal > 0),
    outcome TEXT NOT NULL CHECK (outcome IN ('inserted', 'rejected')),
    issues JSONB NOT NULL DEFAULT '[]'::jsonb CHECK (jsonb_typeof(issues) = 'array'),
    normalized_record JSONB,
    CONSTRAINT uq_ingestion_source_rows_delivery_ordinal UNIQUE (delivery_id, row_ordinal),
    CONSTRAINT ck_ingestion_source_rows_snapshot CHECK (outcome = 'inserted' OR normalized_record IS NULL)
);

ALTER TABLE cost_lines ADD COLUMN source_row_id BIGINT REFERENCES ingestion_source_rows(id);
ALTER TABLE cost_lines ADD CONSTRAINT uq_cost_lines_source_row_period UNIQUE (source_row_id, billing_period_start);
CREATE INDEX idx_cost_lines_source_row_id ON cost_lines (source_row_id);

CREATE FUNCTION guard_delivery_source_name() RETURNS trigger AS $$
BEGIN
    IF NEW.name IS DISTINCT FROM OLD.name
       AND EXISTS (SELECT 1 FROM ingestion_deliveries WHERE source_id = OLD.id) THEN
        RAISE EXCEPTION 'delivery source names cannot be changed after use';
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;
CREATE TRIGGER sources_delivery_name_guard BEFORE UPDATE OF name ON sources FOR EACH ROW EXECUTE FUNCTION guard_delivery_source_name();


CREATE FUNCTION lock_delivery_source_namespace() RETURNS trigger AS $$
BEGIN
    PERFORM 1 FROM sources WHERE id = NEW.source_id FOR UPDATE;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;
CREATE TRIGGER ingestion_deliveries_source_guard BEFORE INSERT ON ingestion_deliveries FOR EACH ROW EXECUTE FUNCTION lock_delivery_source_namespace();

CREATE FUNCTION guard_ingestion_delivery_archive() RETURNS trigger AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'ingestion delivery archives cannot be deleted';
    END IF;
    IF OLD.result IS NOT NULL THEN
        RAISE EXCEPTION 'completed ingestion deliveries are immutable';
    END IF;
    IF NEW.id IS DISTINCT FROM OLD.id OR NEW.source_id IS DISTINCT FROM OLD.source_id
       OR NEW.delivery_key IS DISTINCT FROM OLD.delivery_key OR NEW.content_sha256 IS DISTINCT FROM OLD.content_sha256
       OR NEW.raw_csv IS DISTINCT FROM OLD.raw_csv OR NEW.policy IS DISTINCT FROM OLD.policy
       OR NEW.validation_version IS DISTINCT FROM OLD.validation_version OR NEW.normalization_version IS DISTINCT FROM OLD.normalization_version
       OR NEW.request_mode IS DISTINCT FROM OLD.request_mode OR NEW.created_at IS DISTINCT FROM OLD.created_at
       OR (OLD.supersedes_delivery_id IS NOT NULL AND NEW.supersedes_delivery_id IS DISTINCT FROM OLD.supersedes_delivery_id) THEN
        RAISE EXCEPTION 'ingestion delivery identity is immutable';
    END IF;
    IF NEW.result IS NOT NULL AND EXISTS (
        SELECT 1
        FROM ingestion_source_rows archived
        WHERE archived.delivery_id = OLD.id
          AND archived.outcome = 'inserted'
          AND NOT EXISTS (
              SELECT 1 FROM cost_lines active
              WHERE active.source_row_id = archived.id
                AND to_jsonb(active) = archived.normalized_record
          )
    ) THEN
        RAISE EXCEPTION 'completed deliveries require exact snapshots for every inserted row';
    END IF;

    RETURN NEW;
END;
$$ LANGUAGE plpgsql;
CREATE TRIGGER ingestion_deliveries_archive_guard BEFORE UPDATE OR DELETE ON ingestion_deliveries FOR EACH ROW EXECUTE FUNCTION guard_ingestion_delivery_archive();

CREATE FUNCTION guard_ingestion_source_row_archive() RETURNS trigger AS $$
DECLARE delivery_complete BOOLEAN;
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'ingestion source row archives cannot be deleted';
    END IF;
    IF TG_OP = 'INSERT' THEN
        SELECT result IS NOT NULL INTO delivery_complete FROM ingestion_deliveries WHERE id = NEW.delivery_id FOR UPDATE;
        IF delivery_complete THEN
            RAISE EXCEPTION 'rows cannot be added to a completed ingestion delivery';
        END IF;
        RETURN NEW;
    END IF;
    SELECT result IS NOT NULL INTO delivery_complete FROM ingestion_deliveries WHERE id = OLD.delivery_id;
    IF delivery_complete OR NEW.id IS DISTINCT FROM OLD.id OR NEW.delivery_id IS DISTINCT FROM OLD.delivery_id
       OR NEW.row_ordinal IS DISTINCT FROM OLD.row_ordinal OR NEW.outcome IS DISTINCT FROM OLD.outcome
       OR NEW.issues IS DISTINCT FROM OLD.issues OR OLD.normalized_record IS NOT NULL OR NEW.normalized_record IS NULL THEN
        RAISE EXCEPTION 'ingestion source row archives are immutable';
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;
CREATE TRIGGER ingestion_source_rows_archive_guard BEFORE INSERT OR UPDATE OR DELETE ON ingestion_source_rows FOR EACH ROW EXECUTE FUNCTION guard_ingestion_source_row_archive();

CREATE FUNCTION reject_ingestion_archive_truncate() RETURNS trigger AS $$
BEGIN
    RAISE EXCEPTION 'ingestion archives cannot be truncated';
END;
$$ LANGUAGE plpgsql;
CREATE TRIGGER ingestion_deliveries_truncate_guard BEFORE TRUNCATE ON ingestion_deliveries FOR EACH STATEMENT EXECUTE FUNCTION reject_ingestion_archive_truncate();
CREATE TRIGGER ingestion_source_rows_truncate_guard BEFORE TRUNCATE ON ingestion_source_rows FOR EACH STATEMENT EXECUTE FUNCTION reject_ingestion_archive_truncate();

CREATE FUNCTION validate_cost_line_source_row() RETURNS trigger AS $$
DECLARE archived_outcome TEXT; archived_record JSONB; delivery_complete BOOLEAN;
BEGIN
    IF TG_OP = 'UPDATE' AND OLD.source_row_id IS NOT NULL THEN
        RAISE EXCEPTION 'provenanced cost lines are immutable';
    END IF;

    IF NEW.source_row_id IS NULL THEN RETURN NEW; END IF;
    SELECT sr.outcome, sr.normalized_record, d.result IS NOT NULL
    INTO archived_outcome, archived_record, delivery_complete
    FROM ingestion_source_rows sr
    JOIN ingestion_deliveries d ON d.id = sr.delivery_id
    WHERE sr.id = NEW.source_row_id;
    IF archived_outcome IS DISTINCT FROM 'inserted'
       OR delivery_complete
       OR (archived_record IS NOT NULL
           AND (archived_record->>'billing_period_start')::timestamptz IS DISTINCT FROM NEW.billing_period_start) THEN
        RAISE EXCEPTION 'cost line source row does not match its immutable archive';
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;
CREATE TRIGGER cost_lines_source_row_guard BEFORE INSERT OR UPDATE ON cost_lines FOR EACH ROW EXECUTE FUNCTION validate_cost_line_source_row();
