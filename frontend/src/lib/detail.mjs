import { metricCurrency, prettyCol } from './format.mjs'

function field(key, value, label = prettyCol(key), format = 'plain') {
  return {
    key,
    label,
    value,
    format,
    missing: value === null || value === undefined || value === '',
  }
}

function otherFieldRank(key) {
  if (key === 'count' || key === 'period') return 2
  if (key.includes('cost') || key.endsWith('_delta') || key.endsWith('_delta_pct')) return 1
  return 0
}

export function groupRowFields(row, controls, compare) {
  if (!row) return { identity: [], cost: [], comparison: [], other: [] }

  const metric = controls?.metric || 'effective_cost'
  const dimension = controls?.groupBy
  const previousKey = `${metric}_previous`
  const deltaKey = `${metric}_delta`
  const deltaPctKey = `${metric}_delta_pct`
  const comparisonKeys = [previousKey, deltaKey, deltaPctKey]
  const used = new Set(comparisonKeys)
  const identity = []
  const cost = []
  const comparison = []

  if (dimension && Object.hasOwn(row, dimension)) {
    identity.push(field(dimension, row[dimension]))
    used.add(dimension)
  }
  if (Object.hasOwn(row, 'period')) {
    identity.push(field('period', row.period, 'Period', 'period'))
    used.add('period')
  }
  if (Object.hasOwn(row, metric)) {
    cost.push(field(metric, row[metric], prettyCol(metric), 'metric'))
    used.add(metric)
  }
  if (Object.hasOwn(row, 'count')) {
    cost.push(field('count', row.count, 'Records', 'count'))
    used.add('count')
  }

  if (compare) {
    comparison.push(
      field(previousKey, row[previousKey], 'Previous', 'metric'),
      field(deltaKey, row[deltaKey], 'Change', 'delta'),
      field(deltaPctKey, row[deltaPctKey], 'Change %', 'percent')
    )
  }

  const other = Object.keys(row)
    .filter((key) => !used.has(key))
    .map((key, index) => ({ ...field(key, row[key], prettyCol(key), key.endsWith('_cost') ? 'cost' : 'plain'), index }))
    .sort((left, right) => otherFieldRank(left.key) - otherFieldRank(right.key) || left.index - right.index)
    .map(({ index: _index, ...item }) => item)

  for (const item of [...cost, ...comparison, ...other]) {
    const currency = metricCurrency(row, item.key);
    if (currency) item.currency = currency;
  }
  return { identity, cost, comparison, other }
}
