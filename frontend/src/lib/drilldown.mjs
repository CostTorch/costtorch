const STORAGE_KEY = 'costtorch:drilldown-preferences'

// The primary breakdown for each Cost and Usage dimension. A drill can
// start anywhere, so the next choice also depends on the current filters.
const DEFAULT_NEXT = new Map(Object.entries({
  provider: 'service',
  publisher: 'service',
  account: 'sub_account',
  account_name: 'sub_account',
  sub_account: 'service',
  sub_account_name: 'service',
  service_category: 'service',
  service: 'region',
  region: 'resource_type',
  region_name: 'resource_type',
  resource_type: 'resource',
  resource: 'sku',
  resource_name: 'sku',
  sku: 'resource',
  charge_category: 'service',
  charge_frequency: 'charge_category',
  billing_currency: 'provider',
  pricing_currency: 'provider',
  invoice_detail_id: 'charge_category',
  invoice_id: 'invoice_detail_id',
  billing_period_start: 'provider',
  invoice_issuer_name: 'account',
  commitment_program_eligibility: 'service',
  contract_applied: 'service',
  allocated_tags: 'service',
  allocated_method_details: 'allocated_tags',
}))

const FALLBACKS = ['service', 'provider', 'region', 'resource_type', 'resource', 'sku', 'charge_category', 'account']

// The other datasets share some column expressions with cost_lines. Keep
// their working aliases usable in older views and treat equivalent filters
// as the same field when choosing the next breakdown.
const COST_ALIASES = new Map(Object.entries({
  bp_billing_period_start: 'billing_period_start',
  bp_invoice_issuer_name: 'invoice_issuer_name',
  cc_billing_account_id: 'account',
  cc_billing_currency: 'billing_currency',
  cc_charge_category: 'charge_category',
  cc_provider_name: 'provider',
  id_billing_account_id: 'account',
  id_billing_currency: 'billing_currency',
  id_charge_category: 'charge_category',
  id_invoice_id: 'invoice_id',
  id_invoice_issuer_name: 'invoice_issuer_name',
}))

function costField(name) {
  return COST_ALIASES.get(name) || name
}

export function isCostDimension(dimension) {
  if (!dimension?.name) return false
  if (dimension.type !== 'builtin' || COST_ALIASES.has(dimension.name)) return true
  return dimension.name !== 'billing_period_status' && !/^(bp_|id_|cc_)/.test(dimension.name)
}

export function canDrilldownFrom(dimension) {
  // Allocation outputs can group costs but cannot filter the next query.
  return isCostDimension(dimension) && dimension.type !== 'allocation'
}

export function drilldownChoices(source, dimensions, filters = []) {
  if (!canDrilldownFrom(dimensions.find((dimension) => dimension.name === source))) return []
  const fixed = new Set([costField(source)])
  for (const filter of filters) {
    if (filter.op === 'is' && filter.values?.length === 1) fixed.add(costField(filter.dim))
  }
  return dimensions.filter((dimension) => !fixed.has(costField(dimension.name)) && isCostDimension(dimension))
}

export function nextDrilldownDimension(source, choices, preferences = {}) {
  const available = new Set(choices.map((dimension) => dimension.name))
  const candidates = [preferences[source], DEFAULT_NEXT.get(costField(source)), ...FALLBACKS]
  return candidates.find((name) => available.has(name)) || choices[0]?.name || ''
}

export function loadDrilldownPreferences(storage) {
  try {
    const saved = JSON.parse((storage || globalThis.localStorage)?.getItem(STORAGE_KEY) || '{}')
    if (!saved || typeof saved !== 'object' || Array.isArray(saved)) return {}
    return Object.fromEntries(Object.entries(saved).filter(([source, target]) => source && typeof target === 'string' && target))
  } catch {
    return {}
  }
}

export function saveDrilldownPreferences(preferences, storage) {
  try {
    (storage || globalThis.localStorage)?.setItem(STORAGE_KEY, JSON.stringify(preferences))
  } catch {
    // The in-memory choices still apply when browser storage is unavailable.
  }
}
