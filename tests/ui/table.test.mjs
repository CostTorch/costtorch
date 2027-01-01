import A from 'node:assert/strict'
import fs from 'node:fs'
import { test } from 'node:test'

import {
  adaptSort,
  defaultHiddenColumns,
  defaultSort,
  nextSort,
  parseHiddenColumns,
  parseSort,
  resultColumns,
  serializeHiddenColumns,
  serializeSort,
  sortRows,
  visibleResultColumns,
} from '../../frontend/src/lib/table.mjs'

const rows = [
  { provider: 'Zulu', effective_cost: '10.00', period: '2025-02-01', effective_cost_previous: '8.00', effective_cost_delta: '2.00', effective_cost_delta_pct: '25.00' },
  { provider: 'Alpha', effective_cost: null, period: '2025-01-01', effective_cost_previous: null, effective_cost_delta: null, effective_cost_delta_pct: null },
  { provider: 'Beta', effective_cost: '2.00', period: '2025-03-01', effective_cost_previous: '8.00', effective_cost_delta: '-6.00', effective_cost_delta_pct: '-75.00' },
  { provider: 'Beta', effective_cost: '2.00', period: '2025-04-01', effective_cost_previous: '1.00', effective_cost_delta: '1.00', effective_cost_delta_pct: '100.00' },
]

test('numeric and chronological sorts are stable and always put nulls last', () => {
  A.deepEqual(sortRows(rows, { column: 'effective_cost', direction: 'asc' }, ['effective_cost']).map((r) => r.provider), ['Beta', 'Beta', 'Zulu', 'Alpha'])
  A.deepEqual(sortRows(rows, { column: 'effective_cost', direction: 'desc' }, ['effective_cost']).map((r) => r.provider), ['Zulu', 'Beta', 'Beta', 'Alpha'])
  A.deepEqual(sortRows(rows, { column: 'period', direction: 'asc' }, []).map((r) => r.period), ['2025-01-01', '2025-02-01', '2025-03-01', '2025-04-01'])
})

test('dimension and delta sorts use the right comparison type', () => {
  A.deepEqual(sortRows(rows, { column: 'provider', direction: 'asc' }, ['effective_cost']).map((r) => r.provider), ['Alpha', 'Beta', 'Beta', 'Zulu'])
  A.deepEqual(sortRows(rows, { column: 'effective_cost_delta_pct', direction: 'desc' }, ['effective_cost_delta_pct']).map((r) => r.effective_cost_delta_pct), ['100.00', '25.00', '-75.00', null])
})

test('column defaults are comparison-aware and primary columns stay locked visible', () => {
  const compared = resultColumns(rows, 'effective_cost', true)
  A.deepEqual(compared, ['provider', 'effective_cost', 'period', 'effective_cost_previous', 'effective_cost_delta', 'effective_cost_delta_pct'])
  A.deepEqual(resultColumns(rows, 'effective_cost', false), ['provider', 'effective_cost', 'period'])
  A.deepEqual(defaultHiddenColumns(), ['count'])
  A.deepEqual(visibleResultColumns(compared, new Set(['provider', 'effective_cost', 'period']), ['provider', 'effective_cost']), ['provider', 'effective_cost', 'effective_cost_previous', 'effective_cost_delta', 'effective_cost_delta_pct'])
})

test('sort and hidden-column URL state round-trip with safe fallbacks', () => {
  const sort = { column: 'effective_cost_delta_pct', direction: 'desc' }
  A.deepEqual(parseSort(serializeSort(sort), 'effective_cost'), sort)
  A.deepEqual(parseSort('bad:value:shape', 'effective_cost'), defaultSort('effective_cost'))
  A.deepEqual(parseSort('provider:sideways', 'effective_cost'), defaultSort('effective_cost'))
  A.deepEqual(parseHiddenColumns(serializeHiddenColumns(['count', 'period'])), ['count', 'period'])
  A.deepEqual(parseHiddenColumns('-count,garbage!,period'), ['count', 'period'])
})

test('sort interaction defaults dimensions ascending, metrics descending, and adapts invalid state', () => {
  A.deepEqual(nextSort(null, 'provider', true), { column: 'provider', direction: 'asc' })
  A.deepEqual(nextSort({ column: 'provider', direction: 'asc' }, 'provider', true), { column: 'provider', direction: 'desc' })
  A.deepEqual(nextSort(null, 'effective_cost_delta', false), { column: 'effective_cost_delta', direction: 'desc' })
  A.deepEqual(adaptSort({ column: 'list_cost_delta', direction: 'asc' }, ['provider', 'effective_cost'], 'effective_cost'), defaultSort('effective_cost'))
})

test('explorer wires accessible sticky sort headers and one shared mobile/desktop column state', () => {
  const explorer = fs.readFileSync('frontend/src/CostExplorer.jsx', 'utf8')
  A.match(explorer, /aria-sort=/)
  A.match(explorer, /sticky top-0 z-10 bg-zinc-50/)
  A.match(explorer, /max-h-\[70vh\] overflow-auto/)
  A.match(explorer, /visibleColumns=\{cols\}/)
  A.match(explorer, /<Checkbox aria-label=\{resultColumnLabel\(column, metric\)\}/)
  A.match(explorer, /buildViewSearch\(spec\.spec, controls, \{\s+sort: tableSort, hiddenColumns/)
})
