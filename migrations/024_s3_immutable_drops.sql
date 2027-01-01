-- Durable discovery and per-object processing state. Connection configuration
-- remains nonsecret sources.config; credentials stay in operator profiles.
ALTER TABLE sources
    ADD COLUMN next_poll_at TIMESTAMPTZ,
    ADD COLUMN scan_cursor TEXT;

CREATE INDEX idx_sources_s3_due ON sources (next_poll_at, id)
    WHERE connector = 's3' AND status = 'active';

CREATE TABLE source_sync_runs (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    source_id BIGINT NOT NULL REFERENCES sources(id),
    trigger TEXT NOT NULL CHECK (trigger IN ('manual', 'scheduled', 'connection_test')),
    status TEXT NOT NULL DEFAULT 'queued'
        CHECK (status IN ('queued', 'running', 'success', 'partial_success', 'failed')),
    manual_requested BOOLEAN NOT NULL DEFAULT FALSE,
    objects_found BIGINT NOT NULL DEFAULT 0 CHECK (objects_found >= 0),
    objects_imported BIGINT NOT NULL DEFAULT 0 CHECK (objects_imported >= 0),
    objects_skipped BIGINT NOT NULL DEFAULT 0 CHECK (objects_skipped >= 0),
    objects_failed BIGINT NOT NULL DEFAULT 0 CHECK (objects_failed >= 0),
    checked_at TIMESTAMPTZ,
    connected_at TIMESTAMPTZ,
    new_object_at TIMESTAMPTZ,
    imported_at TIMESTAMPTZ,
    list_access_verified BOOLEAN,
    object_read_access_verified BOOLEAN,
    error_code TEXT,
    error_message TEXT,
    error_next_step TEXT,
    started_at TIMESTAMPTZ,
    completed_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    UNIQUE (source_id, id)
);
CREATE INDEX idx_source_sync_runs_source ON source_sync_runs (source_id, id DESC);
CREATE UNIQUE INDEX idx_source_sync_runs_active ON source_sync_runs (source_id)
    WHERE status IN ('queued', 'running') AND trigger <> 'connection_test';

CREATE TABLE source_object_revisions (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    source_id BIGINT NOT NULL REFERENCES sources(id),
    object_key TEXT NOT NULL CHECK (octet_length(object_key) BETWEEN 1 AND 1024),
    revision_key TEXT NOT NULL CHECK (revision_key ~ '^[0-9a-f]{64}$'),
    etag TEXT,
    version_id TEXT,
    size_bytes BIGINT NOT NULL CHECK (size_bytes >= 0),
    last_modified TIMESTAMPTZ NOT NULL,
    status TEXT NOT NULL DEFAULT 'discovered'
        CHECK (status IN ('discovered', 'processing', 'imported', 'rejected', 'failed', 'correction_required')),
    raw_sha256 TEXT CHECK (raw_sha256 IS NULL OR raw_sha256 ~ '^[0-9a-f]{64}$'),
    canonical_sha256 TEXT CHECK (canonical_sha256 IS NULL OR canonical_sha256 ~ '^[0-9a-f]{64}$'),
    dataset TEXT,
    focus_version_detected TEXT,
    error_code TEXT,
    error_message TEXT,
    error_next_step TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    completed_at TIMESTAMPTZ,
    UNIQUE (source_id, object_key, revision_key),
    UNIQUE (source_id, id)
);
CREATE INDEX idx_source_object_revisions_key ON source_object_revisions (source_id, object_key, id DESC);

ALTER TABLE ingestion_jobs
    ADD COLUMN sync_run_id BIGINT,
    ADD COLUMN object_revision_id BIGINT,
    ADD CONSTRAINT ingestion_jobs_sync_source_fk
        FOREIGN KEY (source_id, sync_run_id) REFERENCES source_sync_runs (source_id, id),
    ADD CONSTRAINT ingestion_jobs_object_source_fk
        FOREIGN KEY (source_id, object_revision_id) REFERENCES source_object_revisions (source_id, id);
CREATE INDEX idx_ingestion_jobs_sync ON ingestion_jobs (sync_run_id);
CREATE INDEX idx_ingestion_jobs_object ON ingestion_jobs (object_revision_id, id DESC);

CREATE FUNCTION guard_source_object_revision() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'DELETE' OR OLD.status = 'imported' THEN
        RAISE EXCEPTION 'accepted object evidence cannot be changed or deleted';
    END IF;
    IF ROW(NEW.id, NEW.source_id, NEW.object_key, NEW.revision_key, NEW.etag, NEW.version_id,
           NEW.size_bytes, NEW.last_modified, NEW.created_at)
       IS DISTINCT FROM
       ROW(OLD.id, OLD.source_id, OLD.object_key, OLD.revision_key, OLD.etag, OLD.version_id,
           OLD.size_bytes, OLD.last_modified, OLD.created_at) THEN
        RAISE EXCEPTION 'observed object revision identity is immutable';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER source_object_revision_guard BEFORE UPDATE OR DELETE ON source_object_revisions
    FOR EACH ROW EXECUTE FUNCTION guard_source_object_revision();
CREATE TRIGGER source_object_revision_truncate_guard BEFORE TRUNCATE ON source_object_revisions
    FOR EACH STATEMENT EXECUTE FUNCTION reject_ingestion_archive_truncate();

CREATE FUNCTION guard_managed_source_identity() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF OLD.connector = 's3' AND
       (ROW(NEW.name, NEW.connector, NEW.config->>'profile_id', NEW.config->>'bucket', NEW.config->>'prefix')
        IS DISTINCT FROM
        ROW(OLD.name, OLD.connector, OLD.config->>'profile_id', OLD.config->>'bucket', OLD.config->>'prefix')) THEN
        RAISE EXCEPTION 'managed source namespace and storage location are immutable';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER managed_source_identity_guard BEFORE UPDATE ON sources
    FOR EACH ROW EXECUTE FUNCTION guard_managed_source_identity();
