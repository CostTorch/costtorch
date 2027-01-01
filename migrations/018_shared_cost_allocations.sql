-- Shared-cost allocation definitions and operational telemetry.
--
-- FOCUS cost rows remain immutable. Allocation definitions are evaluated at
-- query time, while telemetry records provide exact-decimal usage weights.

ALTER TABLE dimensions
    ADD COLUMN allocation JSONB,
    ADD COLUMN revision BIGINT NOT NULL DEFAULT 1,
    ADD COLUMN definition_hash TEXT;

ALTER TABLE dimensions
    ADD CONSTRAINT dimensions_allocation_definition_check CHECK (
        (type = 'allocation' AND allocation IS NOT NULL)
        OR (type <> 'allocation' AND allocation IS NULL)
    );

CREATE TABLE allocation_streams (
    id              BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    name            TEXT NOT NULL UNIQUE,
    granularity     TEXT NOT NULL CHECK (granularity IN ('hourly', 'daily', 'weekly', 'monthly')),
    filter_keys     TEXT[] NOT NULL DEFAULT '{}',
    status          TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'available', 'invalid')),
    last_record_at  TIMESTAMPTZ,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at      TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    CONSTRAINT allocation_stream_name_check
        CHECK (name ~ '^[A-Za-z0-9][A-Za-z0-9_.-]{0,127}$')
);

CREATE TABLE allocation_telemetry_records (
    id              BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    stream_id       BIGINT NOT NULL REFERENCES allocation_streams(id) ON DELETE CASCADE,
    recorded_at     TIMESTAMPTZ NOT NULL,
    granularity     TEXT NOT NULL CHECK (granularity IN ('hourly', 'daily', 'weekly', 'monthly')),
    element_name    TEXT NOT NULL CHECK (element_name <> ''),
    value           NUMERIC NOT NULL CHECK (value > 0),
    filters         JSONB NOT NULL DEFAULT '{}',
    deleted_at      TIMESTAMPTZ,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at      TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    CONSTRAINT allocation_telemetry_filters_object_check
        CHECK (jsonb_typeof(filters) = 'object'),
    CONSTRAINT allocation_telemetry_record_unique
        UNIQUE (stream_id, recorded_at, granularity, element_name, filters)
);

CREATE INDEX allocation_telemetry_stream_time_idx
    ON allocation_telemetry_records (stream_id, recorded_at)
    WHERE deleted_at IS NULL;

