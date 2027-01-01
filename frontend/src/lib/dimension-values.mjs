// Explorer uses serialized JSON as the identity of a structured group. The
// compiler casts both the column and an equality predicate's text parameter.
const filterColumns = new Map([
  ['bp_billing_period_start', 'billing_period_start::timestamptz'],
  ['allocated_method_details', 'allocated_method_details::jsonb'],
  ['allocated_tags', 'allocated_tags::jsonb'],
  ['commitment_program_eligibility', 'commitment_program_eligibility_details::jsonb'],
  ['contract_applied', 'contract_applied::jsonb'],
])
const aliases = new Map(Array.from(filterColumns, ([alias, column]) => [column, alias]))

// Read number tokens as strings in a second copy of the JSON. Matching
// quoted strings as whole tokens leaves digits and escapes inside them alone.
const stringOrNumber = /"(?:[^"\\]|\\.)*"|-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?/g

function exactGroupJson(value, tokens) {
  if (typeof value === 'number') return tokens
  if (Array.isArray(value)) {
    return '[' + value.map((item, i) => exactGroupJson(item, tokens[i])).join(',') + ']'
  }
  if (value !== null && typeof value === 'object') {
    const fields = Object.keys(value).map((key) => JSON.stringify(key) + ':' + exactGroupJson(value[key], tokens[key]))
    return '{' + fields.join(',') + '}'
  }
  return JSON.stringify(value)
}

export async function readDimensionResponse(dimension, response) {
  if (!filterColumns.get(dimension)?.endsWith('::jsonb')) return response.json()
  const text = await response.text()
  const body = JSON.parse(text)
  if (!body?.data?.rows?.length) return body
  // Parse the group identities with their original number tokens. A decimal
  // rounded by the browser could select a different contract or allocation.
  const exact = JSON.parse(text.replace(stringOrNumber, (token) => token.startsWith('"') ? token : JSON.stringify(token)))
  body.data.rows.forEach((row, index) => {
    const value = row[dimension]
    if (value != null) row[dimension] = exactGroupJson(value, exact.data.rows[index][dimension])
  })
  return body
}

export function typedDimensionCondition(dimension, isNot, values) {
  const column = filterColumns.get(dimension)
  if (!column) return null
  const filters = values.map((value) => ({ type: 'condition', column, op: isNot ? 'neq' : 'eq', value }))
  if (filters.length === 1) return filters[0]
  // IN and NOT IN bind text without the casts used by eq/neq.
  return { type: isNot ? 'and' : 'or', filters }
}

export function parseTypedDimensionFilter(node) {
  const compound = node?.type === 'or' || node?.type === 'and'
  const conditions = compound ? node.filters : [node]
  if (!Array.isArray(conditions) || !conditions.length) return null
  const column = conditions[0]?.column
  const dim = aliases.get(column)
  if (!dim) return null
  const op = compound ? (node.type === 'or' ? 'eq' : 'neq') : node.op
  if (op !== 'eq' && op !== 'neq') return null
  if (!conditions.every((c) => c?.type === 'condition' && c.column === column && c.op === op && typeof c.value === 'string' && c.value.length)) return null
  return { dim, op: op === 'eq' ? 'is' : 'is_not', values: conditions.map((c) => c.value) }
}
