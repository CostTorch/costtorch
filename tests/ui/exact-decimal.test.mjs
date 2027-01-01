import test from 'node:test'
import assert from 'node:assert/strict'
import { sortRows } from '../../frontend/src/lib/table.mjs'

test('sorting preserves decimal distinctions above Number precision', () => {
  const rows = [{cost:'9007199254740992'}, {cost:'9007199254740993'}, {cost:'9007199254740992.00000001'}]
  assert.deepEqual(sortRows(rows, {column:'cost', direction:'desc'}, ['cost']).map(row=>row.cost),
    ['9007199254740993', '9007199254740992.00000001', '9007199254740992'])
})

test('negative and scientific decimal sorting is exact', () => {
  const rows = [{cost:'-1e-30'}, {cost:'-2e-30'}, {cost:'0'}, {cost:null}]
  assert.deepEqual(sortRows(rows, {column:'cost', direction:'asc'}, ['cost']).map(row=>row.cost),
    ['-2e-30', '-1e-30', '0', null])
})

import { addDecimals, divideDecimals, sumDecimals } from '../../frontend/src/lib/decimal.mjs'
import { pivotExactSeries } from '../../frontend/src/lib/chart.mjs'

test('financial totals and ratios never pass through binary floating point', () => {
  assert.equal(addDecimals('0.1', '0.2'), '0.3')
  assert.equal(sumDecimals(['9007199254740993', '-9007199254740992', '0.125']), '1.125')
  assert.equal(divideDecimals('1', '3', 2), '0.33')
  assert.equal(divideDecimals('1', '0'), null)
  assert.equal(sumDecimals([null, null]), null)
})

test('chart ranking and Other retain exact values and prototype-like dimension names', () => {
  const rows = Array.from({length:10}, (_, i) => ({provider:i === 0 ? '__proto__' : 'provider-' + i, cost:String(9007199254740990n + BigInt(i))}))
  const index = new Map([['month', new Map(rows.map(row=>[row.provider, row]))]])
  const chart = pivotExactSeries(rows, [{key:'month',label:'Month'}], 'provider', 'cost', index, ['blue'])
  assert.equal(chart.datasets[0].label, 'provider-9')
  assert.equal(chart.datasets[0].exactData[0], '9007199254740999')
  assert.equal(chart.datasets[8].exactData[0], '18014398509481981')
})

import { pctVsPrev } from '../../frontend/src/lib/spec.mjs'
import { trendFor } from '../../frontend/src/lib/comparison.mjs'
import { computeCoverage } from '../../frontend/src/lib/coverage.mjs'
import { mobileComparisonFor } from '../../frontend/src/lib/results.mjs'

test('comparison percentages preserve exact differences and credit direction', () => {
  assert.equal(pctVsPrev('9007199254740993', '9007199254740992'), '0')
  assert.equal(pctVsPrev('-1500', '-1000'), '-50')
  assert.equal(pctVsPrev('9007199254740993', '1'), '900719925474099200')
  assert.equal(pctVsPrev(null, '1'), null)
  assert.throws(() => pctVsPrev('NaN', '1'), TypeError)
})

test('percentage display rounds half up without binary floating point', () => {
  assert.equal(trendFor({effective_cost_delta_pct:'1.005'}, {compare:true}).label, '↑ 1.0%')
  assert.equal(mobileComparisonFor({effective_cost_previous:'1',effective_cost_delta_pct:'1.005'}, 'effective_cost').percentLabel, '+1.01%')
  assert.equal(mobileComparisonFor({effective_cost_previous:'1',effective_cost_delta_pct:'9007199254740993.125'}, 'effective_cost').percentLabel, '+9007199254740993.13%')
})

test('coverage thresholds do not collapse distinct unsafe integers', () => {
  const coverage = computeCoverage([
    {effective_cost:'9007199254740992', effective_cost_previous:'1'},
    {effective_cost:'9007199254740993', effective_cost_previous:null},
  ], 'effective_cost')
  assert.equal(coverage.category, 'low')
  assert.equal(coverage.totalSpend, '18014398509481985')
  assert.equal(computeCoverage([{effective_cost:null,effective_cost_previous:'1'}], 'effective_cost').category, 'unknown')
})
