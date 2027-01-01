-- Focura: Add allocation and pricing currency columns (Batch 2 + 3).
--
-- Allocation columns (FOCUS v1.3) — tracking how shared costs are distributed:
-- AllocatedResourceId, AllocatedResourceName, AllocatedMethodId
--
-- Pricing currency columns — multi-currency support:
-- PricingCurrency, PricingCurrencyEffectiveCost

-- Allocation: which resource received the allocated share
ALTER TABLE cost_lines ADD COLUMN IF NOT EXISTS allocated_resource_id TEXT;
ALTER TABLE cost_lines ADD COLUMN IF NOT EXISTS allocated_resource_name TEXT;

-- Allocation: method used to distribute (e.g. "proportional", "even")
ALTER TABLE cost_lines ADD COLUMN IF NOT EXISTS allocated_method_id TEXT;

-- Pricing currency: the currency of the pricing (may differ from billing currency)
ALTER TABLE cost_lines ADD COLUMN IF NOT EXISTS pricing_currency TEXT;

-- Pricing currency: effective cost in the pricing currency
ALTER TABLE cost_lines ADD COLUMN IF NOT EXISTS pricing_currency_effective_cost NUMERIC;
