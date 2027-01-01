-- SkuPriceId is not a snapshot key. Hash all 23 typed fields, including
-- provider, rate, tier, validity and eligibility, never COPY order or metadata.
WITH normalized AS (
    SELECT
        nullif_text("ChargeCategory") AS charge_category,
        nullif_text("CommitmentDiscountCategory") AS commitment_discount_category,
        nullif_text("ContractId") AS contract_id,
        nullif_text("PricingCurrency") AS pricing_currency,
        nullif_text("PricingCurrencyCategory") AS pricing_currency_category,
        nullif_text("PricingRegionId") AS pricing_region_id,
        nullif_text("PricingServiceName") AS pricing_service_name,
        nullif_text("PricingUnit") AS pricing_unit,
        nullif_text("PurchaseDurationType") AS purchase_duration_type,
        nullif_text("PurchasePaymentModel") AS purchase_payment_model,
        trim_scale(focus_numeric_v3("QuantityTierMaximum")) AS quantity_tier_maximum,
        trim_scale(focus_numeric_v3("QuantityTierMinimum")) AS quantity_tier_minimum,
        nullif_text("ServiceProviderName") AS service_provider_name,
        nullif_text("SkuId") AS sku_id,
        focus_timestamptz_v3("SkuPriceCreated") AS sku_price_created,
        nullif_text("SkuPriceDescription") AS sku_price_description,
        focus_timestamptz_v3("SkuPriceEffectiveEnd") AS sku_price_effective_end,
        focus_timestamptz_v3("SkuPriceEffectiveStart") AS sku_price_effective_start,
        focus_json_object_v3("SkuPriceEligibility") AS sku_price_eligibility,
        nullif_text("SkuPriceId") AS sku_price_id,
        focus_timestamptz_v3("SkuPriceLastUpdated") AS sku_price_last_updated,
        trim_scale(focus_numeric_v3("UnitPrice")) AS unit_price,
        nullif_text("UnitPriceType") AS unit_price_type
    FROM staging_sku_prices
)
INSERT INTO sku_prices (
    fingerprint,
    charge_category, commitment_discount_category, contract_id,
    pricing_currency, pricing_currency_category, pricing_region_id,
    pricing_service_name, pricing_unit, purchase_duration_type,
    purchase_payment_model, quantity_tier_maximum, quantity_tier_minimum,
    service_provider_name, sku_id, sku_price_created, sku_price_description,
    sku_price_effective_end, sku_price_effective_start, sku_price_eligibility,
    sku_price_id, sku_price_last_updated, unit_price, unit_price_type
)
SELECT
    -- JSONB preserves field boundaries and nulls. Use UTC for stable timestamp
    -- rendering even if two imports run under different session time zones.
    digest((to_jsonb(normalized) || jsonb_build_object(
        'sku_price_created', sku_price_created AT TIME ZONE 'UTC',
        'sku_price_effective_end', sku_price_effective_end AT TIME ZONE 'UTC',
        'sku_price_effective_start', sku_price_effective_start AT TIME ZONE 'UTC',
        'sku_price_last_updated', sku_price_last_updated AT TIME ZONE 'UTC'
    ))::text, 'sha256'),
    normalized.*
FROM normalized
ON CONFLICT (fingerprint) DO NOTHING;
