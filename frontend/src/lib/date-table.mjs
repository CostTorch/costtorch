import { fmtNum, metricCurrency } from './format.mjs'
import { periodKey } from './time.mjs'

export function indexDateTable(rows, groupBy, granularity) {
  const periods = new Set()
  const byGroup = new Map()
  for (const row of rows) {
    const period = periodKey(row.period, granularity)
    if (!period) continue
    const group = groupBy ? row[groupBy] ?? null : null
    periods.add(period)
    if (!byGroup.has(group)) byGroup.set(group, new Map())
    byGroup.get(group).set(period, row)
  }
  return { periods: [...periods].sort(), byGroup }
}

export function dateTableValue(row, metric) {
  const value = row?.[metric]
  if (value === null || value === undefined) return null
  const currency = metricCurrency(row, metric)
  return currency ? `${currency} ${fmtNum(value)}` : fmtNum(value)
}

export function dateTableGroupLabel(row, groupBy) {
  if (!groupBy) return 'All costs'
  const group = row[groupBy]
  if (group === null || group === undefined) return 'No value'
  return group === '' ? 'Empty value' : String(group)
}
