import { strict as A } from 'node:assert'
import { test } from 'node:test'

import { trendFor } from '../../frontend/src/lib/comparison.mjs'

test('headline trend reads the dimensionless effective-cost scope delta', () => {
  const result = trendFor(
    { effective_cost_delta_pct: '4.15' },
    { compare: true, metric: 'effective_cost' }
  )

  A.deepEqual(result, { label: '↑ 4.2%', good: false, neutral: false })
})

test('headline trend follows the selected quantity without treating lower usage as savings', () => {
  const result = trendFor(
    { effective_cost_delta_pct: '-12.5', usage_quantity_delta_pct: '8' },
    { compare: true, metric: 'usage_quantity' }
  )

  A.deepEqual(result, { label: '↑ 8.0%', good: false, neutral: true })
})

test('headline trend reports an honest missing prior baseline', () => {
  const result = trendFor(
    { effective_cost_delta_pct: null },
    { compare: true, metric: 'effective_cost' }
  )

  A.deepEqual(result, { label: 'no prior data', good: true, neutral: true })
})

test('headline trend is hidden when comparison is off or scope is absent', () => {
  A.equal(trendFor({ effective_cost_delta_pct: '4.15' }, { compare: false }), null)
  A.equal(trendFor(null, { compare: true }), null)
})

test('a selected metric with no prior value cannot borrow another metric baseline', () => {
  A.deepEqual(trendFor({ effective_cost_delta_pct: '42' }, { compare: true, metric: 'billed_cost' }), { label: 'no prior data', good: true, neutral: true })
})
