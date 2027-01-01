import { strict as A } from 'node:assert'
import fs from 'node:fs'
import { test } from 'node:test'

import { trendFor, comparisonFor, previousRange, rankChanges } from '../../frontend/src/lib/comparison.mjs'
import { buildScopeSpec } from '../../frontend/src/lib/spec.mjs'

test('comparisonFor is absent when comparison is off', () => {
  A.equal(comparisonFor({ compare: false, granularity: 'monthly', start: '2025-01-01', end: '2025-03-01' }), null)
})

test('monthly comparison offset follows the calendar window span', () => {
  A.deepEqual(
    comparisonFor({ compare: true, granularity: 'monthly', start: '2025-01-01', end: '2025-03-01' }),
    { period: 'month', offset_periods: 2 }
  )
})

test('twelve-month breakdown always compares with the preceding twelve months', () => {
  for (const granularity of ['monthly', 'weekly', 'daily', 'hourly']) {
    const controls = { compare: true, granularity, start: '2025-10-11', end: '2026-10-11' }
    A.deepEqual(comparisonFor(controls), { period: 'month', offset_periods: 12 })
    A.equal(previousRange(controls), '2024-10-11 → 2025-10-11')
  }
})

test('custom comparison covers the immediately preceding equal-length window', () => {
  for (const granularity of ['monthly', 'weekly', 'daily', 'hourly']) {
    const controls = { compare: true, granularity, start: '2026-01-15', end: '2026-03-05' }
    A.deepEqual(comparisonFor(controls), { period: 'day', offset_periods: 49 })
    A.equal(previousRange(controls), '2025-11-27 → 2026-01-15')
  }
})

test('previousRange uses the same calendar comparison semantics', () => {
  A.equal(
    previousRange({ compare: true, granularity: 'monthly', start: '2025-03-01', end: '2025-04-01' }),
    '2025-02-01 → 2025-03-01'
  )
})

test('rankChanges ranks increases and decreases exactly and requires both periods', () => {
  const row = (provider, delta, previous = '1', current = '1') => ({
    provider,
    effective_cost: current,
    effective_cost_previous: previous,
    effective_cost_delta: delta,
  })
  const rows = [
    row('Increase', '9007199254740992.01'),
    row('Largest increase', '9007199254740992.02'),
    row('No movement', '0'),
    row('No baseline', '99999999999999999', null),
    row('No current value', '-99999999999999999', '1', null),
    row('Decrease', '-2.000000000000000000001'),
    row('Largest decrease', '-2.000000000000000000002'),
    row('Small decrease', '-0.99'),
  ]
  const { increases, decreases } = rankChanges(rows, 'effective_cost', 2)
  A.deepEqual(increases.map(({ provider }) => provider), ['Largest increase', 'Increase'])
  A.deepEqual(decreases.map(({ provider }) => provider), ['Largest decrease', 'Decrease'])
})

test('scope spec forwards comparison without changing callers that omit it', () => {
  const timeRange = { start: 's', end: 'e', granularity: 'monthly' }
  const filters = { type: 'and', filters: [] }
  const comparison = { period: 'month', offset_periods: 1 }

  A.equal(buildScopeSpec(timeRange, filters, comparison).spec.comparison, comparison)
  A.equal('comparison' in buildScopeSpec(timeRange, null).spec, false)
})

test('query lifecycle sends comparison on the abortable scope request', () => {
  const explorer = fs.readFileSync('frontend/src/CostExplorer.jsx', 'utf8')

  A.match(explorer, /buildScopeSpec\(timeRange\(controls\), filterTree\(filters\), compare, controls.metric\)/)
  A.match(explorer, /signal: controller\.signal/)
  A.match(explorer, /const \[mainBody, breakdownBody, scopeBody\] = await Promise\.all/)
})

test('table keeps exact previous, delta, and delta-percent values available', () => {
  const explorer = fs.readFileSync('frontend/src/CostExplorer.jsx', 'utf8')

  A.match(explorer, /col === `\$\{metric\}_delta_pct`/)
  A.match(explorer, /col\.endsWith\('_previous'\) \|\| col\.endsWith\('_delta'\)/)
})

test('an unchanged scope is neutral, and zero baseline is not missing data', () => {
  const controls = { compare: true, metric: 'effective_cost' }
  A.deepEqual(trendFor({ effective_cost_delta_pct: '0.000' }, controls),
    { label: '0.0%', good: false, neutral: true })
  A.equal(trendFor({ effective_cost_previous: '0', effective_cost_delta_pct: null }, controls).label, 'Rate unavailable')
})
