-- Focura: Initial schema with partitioned cost_lines table.
--
-- Stores FOCUS 1.0+ normalized cost/usage data.
-- Partitioned by month for efficient range queries.

-- ── Main cost line items table (partitioned) ────────────────────────
CREATE TABLE cost_lines (
    id                          BIGINT GENERATED ALWAYS AS IDENTITY,
    fingerprint                 BYTEA NOT NULL,

    -- Provider
    provider_name               TEXT NOT NULL,

    -- Billing
    billing_account_id          TEXT NOT NULL,
    billing_account_name        TEXT,
    billing_period_start        TIMESTAMPTZ NOT NULL,
    billing_period_end          TIMESTAMPTZ NOT NULL,
    billing_currency            TEXT DEFAULT 'USD',

    -- Service
    service_name                TEXT,
    service_category            TEXT,
    service_sub_category        TEXT,

    -- SKU
    sku_id                      TEXT,
    sku_price_id                TEXT,

    -- Resource
    resource_id                 TEXT,
    resource_name               TEXT,
    resource_type               TEXT,

    -- Location
    region_id                   TEXT,
    region_name                 TEXT,
    availability_zone           TEXT,

    -- Charge classification
    charge_category             TEXT,
    charge_class                TEXT,
    charge_description          TEXT,
    charge_frequency            TEXT,

    -- Pricing
    pricing_category            TEXT,
    pricing_quantity            NUMERIC,
    pricing_unit                TEXT,

    -- Cost metrics
    contracted_cost             NUMERIC,
    contracted_unit_price       NUMERIC,
    effective_cost              NUMERIC,
    list_cost                   NUMERIC,
    list_unit_price             NUMERIC,
    billed_cost                 NUMERIC,
    public_on_demand_cost       NUMERIC,
    public_on_demand_unit_price NUMERIC,

    -- Usage
    consumed_quantity           NUMERIC,
    consumed_unit               TEXT,

    -- Commitment discounts
    commitment_discount_id      TEXT,
    commitment_discount_name    TEXT,
    commitment_discount_type    TEXT,
    commitment_discount_category TEXT,
    commitment_discount_status  TEXT,

    -- Publisher / Sub-Account
    invoice_issuer_name         TEXT,
    publisher_name              TEXT,
    sub_account_id              TEXT,
    sub_account_name            TEXT,

    -- FOCUS line item ID
    focus_id                    TEXT,

    -- Tags and extended attributes
    tags                        JSONB DEFAULT '{}',
    extended_attributes         JSONB DEFAULT '{}',

    -- Metadata
    ingested_at                 TIMESTAMPTZ DEFAULT NOW(),

    CONSTRAINT uq_cost_lines_fingerprint UNIQUE (fingerprint, billing_period_start)
) PARTITION BY RANGE (billing_period_start);

-- ── Monthly partitions for sample data (2024-09 to 2024-10) ─────────
CREATE TABLE cost_lines_2024_09 PARTITION OF cost_lines
    FOR VALUES FROM ('2024-09-01') TO ('2024-10-01');

CREATE TABLE cost_lines_2024_10 PARTITION OF cost_lines
    FOR VALUES FROM ('2024-10-01') TO ('2024-11-01');

-- ── Indexes ─────────────────────────────────────────────────────────
-- B-tree: equality and range lookups on common filter columns
CREATE INDEX idx_cost_lines_provider      ON cost_lines (provider_name);
CREATE INDEX idx_cost_lines_account       ON cost_lines (billing_account_id);
CREATE INDEX idx_cost_lines_service       ON cost_lines (service_name);
CREATE INDEX idx_cost_lines_resource      ON cost_lines (resource_id);
CREATE INDEX idx_cost_lines_region        ON cost_lines (region_id);
CREATE INDEX idx_cost_lines_charge_cat    ON cost_lines (charge_category);
CREATE INDEX idx_cost_lines_sub_account   ON cost_lines (sub_account_id);

-- GIN: JSONB containment and existence queries
CREATE INDEX idx_cost_lines_tags          ON cost_lines USING GIN (tags);
CREATE INDEX idx_cost_lines_extended      ON cost_lines USING GIN (extended_attributes);

-- BRIN: efficient range scans on partitioned time column
CREATE INDEX idx_cost_lines_period_brin   ON cost_lines USING BRIN (billing_period_start);
