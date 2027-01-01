-- FOCUS 1.5 SKU Price (preview). Keep catalog snapshots separate from charges.
CREATE UNLOGGED TABLE staging_sku_prices (
    "ChargeCategory" TEXT, "CommitmentDiscountCategory" TEXT, "ContractId" TEXT,
    "PricingCurrency" TEXT, "PricingCurrencyCategory" TEXT, "PricingRegionId" TEXT,
    "PricingServiceName" TEXT, "PricingUnit" TEXT, "PurchaseDurationType" TEXT,
    "PurchasePaymentModel" TEXT, "QuantityTierMaximum" TEXT, "QuantityTierMinimum" TEXT,
    "ServiceProviderName" TEXT, "SkuId" TEXT, "SkuPriceCreated" TEXT, "SkuPriceDescription" TEXT,
    "SkuPriceEffectiveEnd" TEXT, "SkuPriceEffectiveStart" TEXT, "SkuPriceEligibility" TEXT,
    "SkuPriceId" TEXT, "SkuPriceLastUpdated" TEXT, "UnitPrice" TEXT, "UnitPriceType" TEXT
);

CREATE TABLE sku_prices (
    id                           BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    fingerprint                  BYTEA NOT NULL UNIQUE,
    charge_category              TEXT NOT NULL,
    commitment_discount_category TEXT,
    contract_id                  TEXT,
    pricing_currency             TEXT NOT NULL,
    pricing_currency_category    TEXT NOT NULL,
    pricing_region_id            TEXT,
    pricing_service_name         TEXT NOT NULL,
    pricing_unit                 TEXT NOT NULL,
    purchase_duration_type       TEXT,
    purchase_payment_model       TEXT,
    quantity_tier_maximum        NUMERIC,
    -- Null only for datasets without the conditional tier columns.
    quantity_tier_minimum        NUMERIC,
    service_provider_name        TEXT NOT NULL,
    sku_id                       TEXT NOT NULL,
    sku_price_created            TIMESTAMPTZ NOT NULL,
    sku_price_description        TEXT NOT NULL,
    sku_price_effective_end      TIMESTAMPTZ,
    sku_price_effective_start    TIMESTAMPTZ,
    sku_price_eligibility        JSONB NOT NULL,
    sku_price_id                 TEXT NOT NULL,
    sku_price_last_updated       TIMESTAMPTZ NOT NULL,
    unit_price                   NUMERIC NOT NULL,
    unit_price_type              TEXT NOT NULL,
    ingested_at                  TIMESTAMPTZ NOT NULL DEFAULT NOW(),

    CHECK (jsonb_typeof(sku_price_eligibility) = 'object'),
    CHECK (sku_price_last_updated >= sku_price_created),
    CHECK (sku_price_effective_end > sku_price_effective_start),
    CHECK (unit_price >= 0 AND unit_price < 'Infinity'::numeric),
    CHECK (quantity_tier_minimum >= 0 AND quantity_tier_minimum < 'Infinity'::numeric),
    CHECK (quantity_tier_maximum IS NULL OR (
        quantity_tier_minimum IS NOT NULL AND quantity_tier_maximum > quantity_tier_minimum
        AND quantity_tier_maximum < 'Infinity'::numeric
    ))
);

CREATE INDEX idx_sku_prices_lookup
    ON sku_prices (digest(service_provider_name, 'sha256'), digest(sku_price_id, 'sha256'), id);
