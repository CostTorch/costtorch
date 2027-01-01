-- Durable organization proposals. One organization per database.
CREATE TABLE publication_epoch (
    singleton BOOLEAN PRIMARY KEY DEFAULT TRUE CHECK (singleton),
    revision BIGINT NOT NULL DEFAULT 0
);
INSERT INTO publication_epoch DEFAULT VALUES;
CREATE FUNCTION bump_publication_epoch() RETURNS TRIGGER LANGUAGE plpgsql AS $$
BEGIN
    UPDATE publication_epoch SET revision = revision + 1 WHERE singleton;
    RETURN NULL;
END $$;
-- Conservative invalidation includes changes through SQL, imports and old binaries.
CREATE TRIGGER publication_cost_changes AFTER INSERT OR UPDATE OR DELETE OR TRUNCATE ON cost_lines FOR EACH STATEMENT EXECUTE FUNCTION bump_publication_epoch();
CREATE TRIGGER publication_dimension_changes AFTER INSERT OR UPDATE OR DELETE OR TRUNCATE ON dimensions FOR EACH STATEMENT EXECUTE FUNCTION bump_publication_epoch();
CREATE TRIGGER publication_stream_changes AFTER INSERT OR UPDATE OR DELETE OR TRUNCATE ON allocation_streams FOR EACH STATEMENT EXECUTE FUNCTION bump_publication_epoch();
CREATE TRIGGER publication_telemetry_changes AFTER INSERT OR UPDATE OR DELETE OR TRUNCATE ON allocation_telemetry_records FOR EACH STATEMENT EXECUTE FUNCTION bump_publication_epoch();
CREATE TABLE platform_actors (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    name TEXT NOT NULL CHECK (length(name) BETWEEN 1 AND 128),
    kind TEXT NOT NULL CHECK (kind IN ('human','agent')),
    role TEXT NOT NULL CHECK (role IN ('reader','editor','publisher','administrator')),
    credential_hash TEXT NOT NULL UNIQUE,
    revoked_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE TABLE change_sets (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    revision BIGINT NOT NULL DEFAULT 1,
    title TEXT NOT NULL,
    author TEXT NOT NULL,
    updated_by TEXT NOT NULL,
    base_model JSONB NOT NULL,
    proposal JSONB NOT NULL,
    status TEXT NOT NULL DEFAULT 'draft' CHECK (status IN ('draft','committed')),
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE TABLE validation_runs (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    change_set_id BIGINT NOT NULL REFERENCES change_sets(id),
    revision BIGINT NOT NULL,
    actor TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'running' CHECK (status IN ('running','passed','failed','cancelled')),
    data_revision BIGINT,
    engine_version TEXT NOT NULL,
    evidence JSONB,
    error TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    completed_at TIMESTAMPTZ
);
CREATE INDEX validation_runs_proposal ON validation_runs(change_set_id,id DESC);
CREATE TABLE published_charts (
    name TEXT PRIMARY KEY,
    definition JSONB NOT NULL,
    revision BIGINT NOT NULL DEFAULT 1,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE TRIGGER publication_chart_changes AFTER INSERT OR UPDATE OR DELETE OR TRUNCATE ON published_charts FOR EACH STATEMENT EXECUTE FUNCTION bump_publication_epoch();
CREATE TABLE model_releases (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    change_set_id BIGINT NOT NULL UNIQUE REFERENCES change_sets(id),
    validation_id BIGINT NOT NULL REFERENCES validation_runs(id),
    actor TEXT NOT NULL,
    idempotency_key TEXT NOT NULL,
    model JSONB NOT NULL,
    previous_model JSONB NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE TABLE proposal_events (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    change_set_id BIGINT NOT NULL REFERENCES change_sets(id),
    actor TEXT NOT NULL,
    event TEXT NOT NULL,
    detail JSONB NOT NULL DEFAULT '{}',
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
