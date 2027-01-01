import { prettyCol } from './format.mjs'
import { absoluteDecimal, addDecimals, compareDecimals, divideDecimals, percentageDecimal } from './decimal.mjs'

export const PRIOR_COVERAGE_THRESHOLD = '0.5'

// Coverage of displayed groups, not full-scope completeness or semantic confidence.
export function computeCoverage(rows, metric) {
  const list = Array.isArray(rows) ? rows : []
  const previousKey = `${metric}_previous`
  let totalSpend = '0'
  let coveredSpend = '0'
  let hasPrevious = false
  let missingCurrent = false
  let observedCurrent = false
  for (const row of list) {
    const spend = absoluteDecimal(row?.[metric])
    if (spend === null) { missingCurrent = true; continue }
    observedCurrent = true
    totalSpend = addDecimals(totalSpend, spend)
    if (row?.[previousKey] !== null && row?.[previousKey] !== undefined) {
      hasPrevious = true
      coveredSpend = addDecimals(coveredSpend, spend)
    }
  }
  if (missingCurrent) {
    return {ratio: null, category:'unknown', coveredSpend:observedCurrent ? coveredSpend : null, totalSpend:observedCurrent ? totalSpend : null}
  }
  if (!hasPrevious || compareDecimals(totalSpend, '0') === 0) {
    return {ratio:'0', category:'absent', coveredSpend, totalSpend}
  }
  const ratio = divideDecimals(coveredSpend, totalSpend)
  // Classify from exact sums, never a rounded ratio or binary epsilon.
  const category = compareDecimals(coveredSpend, totalSpend) === 0 ? 'complete'
    : compareDecimals(addDecimals(coveredSpend, coveredSpend), totalSpend) >= 0 ? 'partial' : 'low'
  return {ratio, category, coveredSpend, totalSpend}
}

export function coverageMessage(coverage) {
  if (coverage?.category === 'unknown') return 'Missing current values prevent comparison coverage estimates'
  if (coverage?.category === 'partial') {
    return `Partial prior-period data — ${percentageDecimal(coverage.coveredSpend, coverage.totalSpend, 0)}% of displayed spend has a baseline`
  }
  if (coverage?.category === 'low' || coverage?.category === 'absent') return 'Insufficient prior-period data for comparison'
  return ''
}

// These observations come from the full backend scope, not displayed groups.
export function metricCoverageMessage(coverage, window = 'Current') {
  if (!Array.isArray(coverage)) return `${window}-window metric completeness evidence is unavailable`
  return coverage.filter(item => ['partial','missing'].includes(item.status)).map(item =>
    `${window} ${prettyCol(item.metric)}: ${item.observed_rows} of ${item.input_rows} scoped input rows observed; ${item.status === 'missing' ? 'values are missing' : 'totals are partial'}`
  ).join('. ')
}
