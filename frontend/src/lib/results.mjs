import { compareDecimals, roundDecimal } from "./decimal.mjs"

export function mobileComparisonFor(row, metric) {
  const current = row?.[metric]
  const previous = row?.[`${metric}_previous`]
  const delta = row?.[`${metric}_delta`]
  const deltaPct = row?.[`${metric}_delta_pct`]
  const hasPrevious = previous !== null && previous !== undefined
  const hasComparablePercent = deltaPct !== null && deltaPct !== undefined

  let tone = 'neutral'
  let percentLabel = hasPrevious ? 'No comparable %' : 'No prior data'
  if (hasComparablePercent) {
    const positive = compareDecimals(deltaPct, "0") >= 0
    tone = positive ? 'positive' : 'negative'
    percentLabel = `${positive ? '+' : ''}${roundDecimal(deltaPct, 2)}%`
  }

  return { current, previous, delta, deltaPct, hasPrevious, tone, percentLabel }
}
