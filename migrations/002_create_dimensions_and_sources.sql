-- Focura: Dimensions, sources, and supporting tables.
--
-- Provider names come from the data itself (the FOCUS ProviderName column).
-- No hardcoded provider enumeration.

-- ── Dimensions ──────────────────────────────────────────────────────
CREATE TABLE dimensions (
    id          BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    name        TEXT NOT NULL UNIQUE,
    label       TEXT NOT NULL,
    type        TEXT NOT NULL DEFAULT 'custom',  -- builtin, tag, custom
    expression  TEXT,          -- SQL expression for builtin/tag dimensions
    rules       JSONB,         -- Array of {match, value} rules for custom dimensions
    fallback    TEXT DEFAULT 'Other',
    created_at  TIMESTAMPTZ DEFAULT NOW(),
    updated_at  TIMESTAMPTZ DEFAULT NOW()
);

-- Seed built-in dimensions (all reference FOCUS columns — no provider assumptions)
INSERT INTO dimensions (name, label, type, expression) VALUES
    ('provider',      'Cloud Provider',     'builtin', 'provider_name'),
    ('account',       'Billing Account',    'builtin', 'billing_account_id'),
    ('account_name',  'Account Name',       'builtin', 'billing_account_name'),
    ('service',       'Service',            'builtin', 'service_name'),
    ('service_category', 'Service Category', 'builtin', 'service_category'),
    ('region',        'Region',             'builtin', 'region_id'),
    ('region_name',   'Region Name',        'builtin', 'region_name'),
    ('resource',      'Resource',           'builtin', 'resource_id'),
    ('resource_name', 'Resource Name',      'builtin', 'resource_name'),
    ('resource_type', 'Resource Type',      'builtin', 'resource_type'),
    ('charge_category', 'Charge Category',  'builtin', 'charge_category'),
    ('charge_frequency', 'Charge Frequency', 'builtin', 'charge_frequency'),
    ('sku',           'SKU',                'builtin', 'sku_id'),
    ('sub_account',   'Sub Account',        'builtin', 'sub_account_id'),
    ('sub_account_name', 'Sub Account Name', 'builtin', 'sub_account_name'),
    ('publisher',     'Publisher',          'builtin', 'publisher_name');

-- ── Data Sources ────────────────────────────────────────────────────
-- Tracks where FOCUS data comes from (local files, S3, GCS, etc.)
CREATE TABLE sources (
    id              BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    name            TEXT NOT NULL UNIQUE,
    connector       TEXT NOT NULL DEFAULT 'file',  -- file, s3, gcs, abs, oss, etc.
    config          JSONB DEFAULT '{}',
    watermark       TIMESTAMPTZ,
    status          TEXT DEFAULT 'active',
    created_at      TIMESTAMPTZ DEFAULT NOW(),
    updated_at      TIMESTAMPTZ DEFAULT NOW()
);

-- ── Ingestion Jobs ──────────────────────────────────────────────────
CREATE TABLE ingestion_jobs (
    id              BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    source_id       BIGINT NOT NULL REFERENCES sources(id),
    status          TEXT NOT NULL DEFAULT 'pending',
    period_start    TIMESTAMPTZ NOT NULL,
    period_end      TIMESTAMPTZ NOT NULL,
    records_found   BIGINT DEFAULT 0,
    records_ingested BIGINT DEFAULT 0,
    records_deduped BIGINT DEFAULT 0,
    error_message   TEXT,
    started_at      TIMESTAMPTZ,
    completed_at    TIMESTAMPTZ,
    created_at      TIMESTAMPTZ DEFAULT NOW()
);

-- ── Saved Views ─────────────────────────────────────────────────────
CREATE TABLE saved_views (
    id          BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    name        TEXT NOT NULL,
    description TEXT,
    query_spec  JSONB NOT NULL,
    created_at  TIMESTAMPTZ DEFAULT NOW(),
    updated_at  TIMESTAMPTZ DEFAULT NOW()
);
