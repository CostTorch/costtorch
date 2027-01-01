import assert from 'node:assert/strict'
import test from 'node:test'
import { readDimensionResponse } from '../../frontend/src/lib/dimension-values.mjs'
import { toCondition, toFilterTree } from '../../frontend/src/lib/spec.mjs'
import { parseViewFilters } from '../../frontend/src/lib/views.mjs'

test('structured group identities preserve nested decimal tokens, strings and absent values', async () => {
  const exact = '{"items":[{"cost":9007199254740993.123456789,"name":"a,b"}]}'
  const response = new Response(`{"data":{"rows":[{"contract_applied":${exact},"count":7},{"contract_applied":"quoted"},{"contract_applied":null},{}],"row_count":4}}`)
  assert.deepEqual((await readDimensionResponse('contract_applied', response)).data, {
    rows: [{ contract_applied: exact, count: 7 }, { contract_applied: '"quoted"' }, { contract_applied: null }, {}],
    row_count: 4,
  })
  const plain = new Response('{"data":{"rows":[{"service":"Storage"}]}}')
  assert.deepEqual((await readDimensionResponse('service', plain)).data.rows, [{ service: 'Storage' }])
})

test('single and multi-value structured filters cast each equality and round-trip shared views', () => {
  for (const [dim, column] of [
    ['allocated_method_details', 'allocated_method_details::jsonb'],
    ['allocated_tags', 'allocated_tags::jsonb'],
    ['commitment_program_eligibility', 'commitment_program_eligibility_details::jsonb'],
    ['contract_applied', 'contract_applied::jsonb'],
  ]) {
    for (const op of ['is', 'is_not']) {
      for (const values of [['{"id":1}'], ['{"id":1}', '{"id":2}']]) {
        const leaves = values.map(value => ({ type: 'condition', column, op: op === 'is' ? 'eq' : 'neq', value }))
        const node = toCondition(dim, op, values)
        assert.deepEqual(node, leaves.length === 1 ? leaves[0] : { type: op === 'is' ? 'or' : 'and', filters: leaves })
        assert.deepEqual(parseViewFilters(toFilterTree([node]), () => 5), [{ id: 5, dim, op, values }])
      }
    }
  }
})

test('billing period start binds the selected timestamp and restores its dimension label from a link', () => {
  const dim = 'bp_billing_period_start'
  const values = ['2026-08-01T00:00:00+00:00']
  const condition = toCondition(dim, 'is', values)
  assert.deepEqual(condition, { type: 'condition', column: 'billing_period_start::timestamptz', op: 'eq', value: values[0] })
  assert.deepEqual(parseViewFilters(toFilterTree([condition]), () => 1), [{ id: 1, dim, op: 'is', values }])
})
