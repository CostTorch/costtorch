import { strict as A } from 'node:assert'
import fs from 'node:fs'
import { test } from 'node:test'

import { mobileComparisonFor } from '../../frontend/src/lib/results.mjs'

const metric = 'effective_cost'

function row(overrides = {}) {
  return {
    provider: 'Amazon Web Services',
    effective_cost: '1234567.891',
    effective_cost_previous: '1000000.001',
    effective_cost_delta: '234567.890',
    effective_cost_delta_pct: '23.456',
    period: '2026-06-01T00:00:00+00:00',
    ...overrides,
  }
}

test('mobile comparison keeps raw NUMERIC strings and classifies an increase', () => {
  A.deepEqual(mobileComparisonFor(row(), metric), {
    current: '1234567.891',
    previous: '1000000.001',
    delta: '234567.890',
    deltaPct: '23.456',
    hasPrevious: true,
    tone: 'positive',
    percentLabel: '+23.46%',
  })
})

test('mobile comparison classifies a decrease without changing its sign', () => {
  const result = mobileComparisonFor(row({
    effective_cost_delta: '-234567.890',
    effective_cost_delta_pct: '-23.456',
  }), metric)

  A.equal(result.tone, 'negative')
  A.equal(result.percentLabel, '-23.46%')
  A.equal(result.delta, '-234567.890')
})

test('null previous is explicitly no prior data', () => {
  const result = mobileComparisonFor(row({
    effective_cost_previous: null,
    effective_cost_delta: null,
    effective_cost_delta_pct: null,
  }), metric)

  A.equal(result.hasPrevious, false)
  A.equal(result.tone, 'neutral')
  A.equal(result.percentLabel, 'No prior data')
})

test('zero previous respects the backend NULLIF guard and never shows infinity', () => {
  const result = mobileComparisonFor(row({
    effective_cost_previous: '0',
    effective_cost_delta: '1234567.891',
    effective_cost_delta_pct: null,
  }), metric)

  A.equal(result.hasPrevious, true)
  A.equal(result.tone, 'neutral')
  A.equal(result.percentLabel, 'No comparable %')
  A.doesNotMatch(result.percentLabel, /Infinity|∞|NaN/)
})

test('responsive results wire semantic mobile cards and preserve the desktop table', () => {
  const explorer = fs.readFileSync('frontend/src/CostExplorer.jsx', 'utf8')

  A.match(explorer, /<ul[^>]+sm:hidden/)
  A.match(explorer, /<li/)
  A.match(explorer, /hidden sm:block/)
  A.match(explorer, /<Table bleed dense/)
  A.match(explorer, /mobileComparisonFor/)
  A.match(explorer, /formatCost/)
  A.match(explorer, /id="results-table-description"/)
  A.doesNotMatch(explorer, /The table is the accessible data alternative/)
})
