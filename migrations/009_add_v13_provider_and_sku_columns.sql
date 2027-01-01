-- Focura: Add remaining FOCUS 1.3 columns to cost_lines and staging_raw.
--
-- These columns come from real FOCUS 1.3 data generators (Vercel, Databricks)
-- and are part of the FOCUS 1.3 specification:
--   - ServiceProviderName (replaces deprecated ProviderName)
--   - SkuMeter, SkuPriceDetails (SKU granularity)
--   - SubAccountType (account entity classification)
--   - PricingCurrencyContractedUnitPrice, PricingCurrencyListUnitPrice (multi-currency)

-- ── cost_lines additions ────────────────────────────────────────────

-- Service provider (replaces deprecated ProviderName in FOCUS 1.3)
ALTER TABLE cost_lines ADD COLUMN IF NOT EXISTS service_provider_name TEXT;

-- SKU meter (usage type granularity)
ALTER TABLE cost_lines ADD COLUMN IF NOT EXISTS sku_meter TEXT;

-- SKU price details (JSON with provider-specific pricing metadata)
ALTER TABLE cost_lines ADD COLUMN IF NOT EXISTS sku_price_details JSONB;

-- Sub-account type (e.g. "Workspace", "Project", "Subscription")
ALTER TABLE cost_lines ADD COLUMN IF NOT EXISTS sub_account_type TEXT;

-- Pricing currency: contracted unit price in pricing currency
ALTER TABLE cost_lines ADD COLUMN IF NOT EXISTS pricing_currency_contracted_unit_price NUMERIC;

-- Pricing currency: list unit price in pricing currency
ALTER TABLE cost_lines ADD COLUMN IF NOT EXISTS pricing_currency_list_unit_price NUMERIC;

-- ── staging_raw additions ───────────────────────────────────────────

ALTER TABLE staging_raw ADD COLUMN IF NOT EXISTS "ServiceProviderName" TEXT;
ALTER TABLE staging_raw ADD COLUMN IF NOT EXISTS "SkuMeter" TEXT;
ALTER TABLE staging_raw ADD COLUMN IF NOT EXISTS "SkuPriceDetails" TEXT;
ALTER TABLE staging_raw ADD COLUMN IF NOT EXISTS "SubAccountType" TEXT;
ALTER TABLE staging_raw ADD COLUMN IF NOT EXISTS "PricingCurrencyContractedUnitPrice" TEXT;
ALTER TABLE staging_raw ADD COLUMN IF NOT EXISTS "PricingCurrencyListUnitPrice" TEXT;
