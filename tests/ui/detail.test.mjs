import A from 'node:assert/strict'
import fs from 'node:fs'
import { test } from 'node:test'

import { groupRowFields } from '../../frontend/src/lib/detail.mjs'

const controls = { groupBy: 'provider', metric: 'effective_cost', granularity: 'monthly' }

function row(overrides = {}) {
  return {
    provider: 'Amazon Web Services',
    service_name: 'EC2',
    effective_cost: '1234567.891',
    period: '2026-03-01T00:00:00+00:00',
    effective_cost_previous: '1000000.001',
    effective_cost_delta: '234567.890',
    effective_cost_delta_pct: '23.456',
    billed_cost: '1240000.125',
    count: '12345',
    ...overrides,
  }
}

test('detail fields follow identity, cost, comparison, and remaining-field hierarchy', () => {
  const grouped = groupRowFields(row(), controls, true)

  A.deepEqual(grouped.identity.map((field) => field.key), ['provider', 'period'])
  A.deepEqual(grouped.cost.map((field) => field.key), ['effective_cost', 'count'])
  A.deepEqual(grouped.comparison.map((field) => field.key), [
    'effective_cost_previous',
    'effective_cost_delta',
    'effective_cost_delta_pct',
  ])
  A.deepEqual(grouped.other.map((field) => field.key), ['service_name', 'billed_cost'])
  A.equal(grouped.identity[0].label, 'Provider')
  A.equal(grouped.cost[0].label, 'Effective Cost')
  A.equal(grouped.comparison[1].label, 'Change')
})

test('null comparison values are explicitly flagged as no prior data', () => {
  const grouped = groupRowFields(row({
    effective_cost_previous: null,
    effective_cost_delta: null,
    effective_cost_delta_pct: null,
  }), controls, true)

  A.equal(grouped.comparison.length, 3)
  A.ok(grouped.comparison.every((field) => field.missing))
})

test('comparison-off excludes comparison fields instead of leaking them into all fields', () => {
  const grouped = groupRowFields(row(), controls, false)
  const allKeys = Object.values(grouped).flat().map((field) => field.key)

  A.deepEqual(grouped.comparison, [])
  A.ok(!allKeys.some((key) => key.endsWith('_previous') || key.endsWith('_delta') || key.endsWith('_delta_pct')))
})

test('structured dialog keeps raw JSON collapsed and exposes the copy action', () => {
  const dialog = fs.readFileSync('frontend/src/components/explorer/DetailDialog.jsx', 'utf8')

  A.match(dialog, /title="Identity"/)
  A.match(dialog, /title="Cost & comparison"/)
  A.match(dialog, /title="All fields"/)
  A.match(dialog, /<details ref=\{rawDetails\}/)
  A.match(dialog, /Raw data \(JSON\)/)
  A.match(dialog, /Copy as JSON/)
  A.match(dialog, /navigator\.clipboard\?\.writeText/)
  A.match(dialog, /positive: 'bg-red-50 text-red-700/)
  A.match(dialog, /negative: 'bg-emerald-50 text-emerald-700/)
})
