import { test } from 'node:test'
import assert from 'node:assert/strict'
import { dateTableGroupLabel, dateTableValue, indexDateTable } from '../../frontend/src/lib/date-table.mjs'

test('date breakdown indexes returned UTC periods without filling missing groups or conflating empty values', () => {
  const unassigned = { period: '2026-11-04T00:00:00Z', provider: null, effective_cost: '0' }
  const literal = { period: '2026-11-03T23:00:00Z', provider: 'null', effective_cost: '-3.01' }
  const blank = { period: '2026-11-03T23:00:00Z', provider: '', effective_cost: null }
  const { periods, byGroup } = indexDateTable([unassigned, literal, blank, { period: 'invalid' }], 'provider', 'hourly')

  assert.deepEqual(periods, ['2026-11-03T23:00:00Z', '2026-11-04T00:00:00Z'])
  assert.equal(byGroup.get(null).get(periods[1]), unassigned)
  assert.equal(byGroup.get(null).get(periods[0]), undefined)
  assert.equal(byGroup.get('null').get(periods[0]), literal)
  assert.equal(byGroup.get('').get(periods[0]), blank)
  assert.equal(indexDateTable([unassigned], '', 'daily').byGroup.get(null).get('2026-11-04'), unassigned)
  assert.equal(dateTableGroupLabel(unassigned, 'provider'), 'No value')
  assert.equal(dateTableGroupLabel(blank, 'provider'), 'Empty value')
})

test('date breakdown keeps full decimal precision, signed values, and currency metadata', () => {
  assert.equal(dateTableValue({ effective_cost: '-9007199254740993.0100321000', billing_currency: 'USD' }, 'effective_cost'), 'USD -9,007,199,254,740,993.0100321')
  assert.equal(dateTableValue({ pricing_currency_effective_cost: '0', billing_currency: 'USD', pricing_currency: 'EUR' }, 'pricing_currency_effective_cost'), 'EUR 0')
  assert.equal(dateTableValue({ consumed_quantity: '0.00000000000000000001', billing_currency: 'USD' }, 'consumed_quantity'), '0.00000000000000000001')
  assert.equal(dateTableValue({ effective_cost: null, billing_currency: 'USD' }, 'effective_cost'), null)
  assert.equal(dateTableValue(undefined, 'effective_cost'), null)
})
