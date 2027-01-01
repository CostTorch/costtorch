-- Focura: Create staging table for bulk CSV ingestion via COPY FROM.
--
-- All TEXT columns — PostgreSQL handles type casting during the
-- staging → production INSERT transform. Truncated before each COPY.
-- Column names match FOCUS CSV PascalCase headers exactly so that
-- COPY FROM can stream raw CSV bytes with HEADER true (name-based mapping).

-- Required for digest() function used in staging_to_production.sql
CREATE EXTENSION IF NOT EXISTS pgcrypto;

-- Helper: treat empty string and literal 'NULL' as SQL NULL.
-- Some FOCUS CSV exports use the literal string "NULL" for missing values.
CREATE OR REPLACE FUNCTION nullif_text(val TEXT) RETURNS TEXT AS $$
    SELECT NULLIF(NULLIF(val, ''), 'NULL')
$$ LANGUAGE sql IMMUTABLE STRICT;

-- Helper: safe TEXT → numeric, treating empty/'NULL' as NULL.
-- Catches any remaining invalid numeric strings gracefully.
CREATE OR REPLACE FUNCTION safe_numeric(val TEXT) RETURNS NUMERIC AS $$
BEGIN
    IF val IS NULL OR val IN ('', 'NULL') THEN
        RETURN NULL;
    END IF;
    RETURN val::numeric;
EXCEPTION WHEN others THEN
    RETURN NULL;
END;
$$ LANGUAGE plpgsql IMMUTABLE;

-- Helper: safe TEXT → timestamptz, treating empty/'NULL' as NULL.
CREATE OR REPLACE FUNCTION safe_timestamptz(val TEXT) RETURNS TIMESTAMPTZ AS $$
BEGIN
    IF val IS NULL OR val IN ('', 'NULL') THEN
        RETURN NULL;
    END IF;
    RETURN val::timestamptz;
EXCEPTION WHEN others THEN
    RETURN NULL;
END;
$$ LANGUAGE plpgsql IMMUTABLE;

CREATE UNLOGGED TABLE staging_raw (
    "ProviderName"              TEXT,
    "BillingAccountId"          TEXT,
    "BillingAccountName"        TEXT,
    "BillingAccountType"        TEXT,
    "BillingPeriodStart"        TEXT,
    "BillingPeriodEnd"          TEXT,
    "BillingCurrency"           TEXT,
    "BillingPeriodType"         TEXT,
    "ServiceName"               TEXT,
    "ServiceCategory"           TEXT,
    "ServiceSubCategory"        TEXT,
    "SkuId"                     TEXT,
    "SkuPriceId"                TEXT,
    "ResourceId"                TEXT,
    "ResourceName"              TEXT,
    "ResourceType"              TEXT,
    "RegionId"                  TEXT,
    "RegionName"                TEXT,
    "AvailabilityZone"          TEXT,
    "ChargeCategory"            TEXT,
    "ChargeClass"               TEXT,
    "ChargeDescription"         TEXT,
    "ChargeFrequency"           TEXT,
    "ChargePeriodStart"         TEXT,
    "ChargePeriodEnd"           TEXT,
    "PricingCategory"           TEXT,
    "PricingQuantity"           TEXT,
    "PricingUnit"               TEXT,
    "PricingCurrency"           TEXT,
    "PricingCurrencyEffectiveCost" TEXT,
    "ContractedCost"            TEXT,
    "ContractedUnitPrice"       TEXT,
    "EffectiveCost"             TEXT,
    "EffectiveUnitPrice"        TEXT,
    "ListCost"                  TEXT,
    "ListUnitPrice"             TEXT,
    "BilledCost"                TEXT,
    "PublicOnDemandCost"        TEXT,
    "PublicOnDemandUnitPrice"   TEXT,
    "ConsumedQuantity"          TEXT,
    "ConsumedUnit"              TEXT,
    "CommitmentDiscountId"      TEXT,
    "CommitmentDiscountName"    TEXT,
    "CommitmentDiscountType"    TEXT,
    "CommitmentDiscountCategory" TEXT,
    "CommitmentDiscountStatus"  TEXT,
    "CommitmentDiscountQuantity" TEXT,
    "CommitmentDiscountUnit"    TEXT,
    "CapacityReservationId"     TEXT,
    "CapacityReservationName"   TEXT,
    "CapacityReservationStatus" TEXT,
    "InvoiceIssuerName"         TEXT,
    "PublisherName"             TEXT,
    "HostProviderName"          TEXT,
    "InvoiceId"                 TEXT,
    "SubAccountId"              TEXT,
    "SubAccountName"            TEXT,
    "AllocatedResourceId"       TEXT,
    "AllocatedResourceName"     TEXT,
    "AllocatedMethodId"         TEXT,
    "Id"                        TEXT,
    "Tags"                      TEXT
);
