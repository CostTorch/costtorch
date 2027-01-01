import { test } from 'node:test'
import assert from 'node:assert/strict'
import { costMetricOptions } from '../../frontend/src/lib/query.mjs'

test('metric picker accepts the real schema dataset enum and legacy spelling', () => {
  assert.deepEqual(costMetricOptions([
    { name: 'effective_cost', aggregation: 'sum', datasets: ['CostAndUsage'] },
    { name: 'billed_cost', aggregation: 'sum', datasets: ['cost_and_usage'] },
    { name: 'count', aggregation: 'count', datasets: ['CostAndUsage'] },
    { name: 'invoice_cost', aggregation: 'sum', datasets: ['InvoiceDetail'] },
    { name: 'unit_price', datasets: ['CostAndUsage'] },
  ]), ['effective_cost', 'billed_cost'])
  assert.deepEqual(costMetricOptions(undefined), [])
})
