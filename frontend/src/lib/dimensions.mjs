// Build, group, and search dimension lists without DOM or React state.

// Preserve leading/trailing whitespace in a tag key by replacing it with `·`
// markers so the label stays visible and sortable.
export function tagLabel(key) {
  const marked = key.replace(/^\s+|\s+$/g, (m) => '·'.repeat(m.length))
  return `tag:"${marked}"`
}

// Merge the schema/`/dimensions` response with discovered `tag_keys` into one
// sorted list of { name, label, type }. Tag dimensions are prefixed `tag:`;
// duplicates by name are skipped.
export function buildDimensionList(dims, tagKeys) {
  const list = (dims || []).map((d) => ({ name: d.name, label: d.label || d.name, type: d.type }))
  for (const key of tagKeys || []) {
    const name = `tag:${key}`
    if (!list.find((d) => d.name === name)) list.push({ name, label: tagLabel(key), type: 'tag' })
  }
  const norm = (s) => s.replace(/^tag:/, '').toLowerCase().replace(/\s+/g, ' ').trim()
  return list.sort((a, b) => norm(a.name).localeCompare(norm(b.name)) || a.label.localeCompare(b.label))
}

// Map each dimension type to its interface group.
export function dimensionGroupLabel(type) {
  if (type === 'tag') return 'Tags'
  if (type === 'custom') return 'Custom dimensions'
  if (type === 'allocation') return 'Allocation dimensions'
  return 'Standard dimensions'
}

// Group dimensions into ordered [label, items] pairs. Remove empty groups.
// The order is Standard, Tags, Custom, and Allocation.
export function dimensionGroups(dimensions) {
  const groups = new Map(['Standard dimensions', 'Tags', 'Custom dimensions', 'Allocation dimensions'].map((name) => [name, []]))
  for (const dim of dimensions) groups.get(dimensionGroupLabel(dim.type))?.push(dim)
  return [...groups].filter(([, items]) => items.length > 0)
}

// Filter grouped dimensions by a case-insensitive substring match against the
// dimension label or raw name. An empty query returns all groups. The function
// removes empty groups and preserves the group order.
export function filterDimensions(dimensions, query) {
  const q = (query || '').toLowerCase()
  return dimensionGroups(dimensions)
    .map(([label, items]) => [label, items.filter((d) => (d.label?.toLowerCase().includes(q) || d.name?.toLowerCase().includes(q)))])
    .filter(([, items]) => items.length > 0)
}

export const VALUELESS_OPERATORS = new Set(['is_null', 'is_not_null'])
export const LIST_OPERATORS = new Set(['in', 'not_in'])

export function blankCondition(field = '') {
  return { column: field, op: 'eq', value: '' }
}

export function blankRule(field = '') {
  return { conditions: [blankCondition(field)], resultMode: 'fixed', value: '', valueFrom: field }
}

export function blankDimension(field = '') {
  return {
    name: '',
    label: '',
    type: 'custom',
    rules: [blankRule(field)],
    fallback: 'Other',
  }
}

export function blankAllocationRule(field = '') {
  return {
    name: '',
    conditions: [blankCondition(field)],
    method: 'even',
    basisConditions: [],
    stream: '',
    include: '',
    exclude: '',
  }
}

export function blankAllocationDimension(baseDimension = '', field = '') {
  return {
    name: '',
    label: '',
    type: 'allocation',
    rules: [],
    fallback: 'Unallocated',
    allocation: {
      base_dimension: baseDimension,
      rules: [blankAllocationRule(field)],
    },
  }
}

export function conditionValue(condition) {
  if (VALUELESS_OPERATORS.has(condition.op)) return null
  if (LIST_OPERATORS.has(condition.op)) {
    return String(condition.value ?? '')
      .split(',')
      .map((value) => value.trim())
      .filter(Boolean)
  }
  return condition.value ?? ''
}

export function dimensionPayload(draft) {
  if (draft.type === 'allocation') {
    return {
      name: draft.name.trim(),
      label: draft.label.trim() || draft.name.trim(),
      type: 'allocation',
      rules: [],
      fallback: draft.fallback,
      allocation: {
        base_dimension: draft.allocation.base_dimension,
        rules: draft.allocation.rules.map((rule) => {
          const method = rule.method === 'proportional'
            ? { type: 'proportional', ...(rule.basisConditions.length ? { basis_filter: conditionsFilter(rule.basisConditions) } : {}) }
            : rule.method === 'telemetry'
              ? { type: 'telemetry', stream: rule.stream }
              : { type: 'even' }
          return {
            name: rule.name.trim(),
            spend_filter: conditionsFilter(rule.conditions),
            method,
            recipients: {
              include: splitValues(rule.include),
              exclude: splitValues(rule.exclude),
            },
          }
        }),
      },
    }
  }
  return {
    name: draft.name.trim(),
    label: draft.label.trim() || draft.name.trim(),
    type: 'custom',
    rules: draft.rules.map((rule) => ({
      conditions: rule.conditions.map((condition) => ({
        column: condition.column,
        op: condition.op,
        value: conditionValue(condition),
      })),
      ...(rule.extract ? { extract: rule.extract } : rule.resultMode === 'source' ? { value_from: rule.valueFrom } : { value: rule.value }),
    })),
    fallback: draft.fallback,
  }
}

export function conditionsFilter(conditions) {
  const filters = conditions.map((condition) => ({
    type: 'condition',
    column: condition.column,
    op: condition.op,
    value: conditionValue(condition),
  }))
  return filters.length === 1 ? filters[0] : { type: 'and', filters }
}

function splitValues(value) {
  return String(value || '')
    .split(',')
    .map((item) => item.trim())
    .filter(Boolean)
}

export function previewRequest(dimension, start, end) {
  return {
    dimension,
    spec: {
      dimensions: [],
      metrics: ['effective_cost'],
      time_range: { start, end, granularity: 'monthly' },
      sort: [],
      limit: 100,
    },
  }
}

export function draftFingerprint(dimension, start, end) {
  return JSON.stringify({ dimension, start, end })
}

export function explorerHref(name) {
  return `/explore?dimension=${encodeURIComponent(name)}`
}

export function dimensionBuilderHref(source) {
  return `/dimensions?from=${encodeURIComponent(source)}`
}
