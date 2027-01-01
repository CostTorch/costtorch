import A from 'node:assert/strict'
import fs from 'node:fs'
import { test } from 'node:test'

import { buildLegendItems, shouldCollapseLegend } from '../../frontend/src/lib/chart.mjs'

test('legend uses plain cost-group names and dataset colors', () => {
  const items = buildLegendItems([
    { label: 'AWS', dimensionValue: 'AWS', backgroundColor: '#2563eb' },
    { label: 'Azure', dimensionValue: 'Azure', backgroundColor: '#7c3aed' },
  ])
  A.deepEqual(items.map((item) => item.name), ['AWS', 'Azure'])
  A.deepEqual(items.map((item) => item.color), ['#2563eb', '#7c3aed'])
})

test('legend falls back to a dataset label for an ungrouped series', () => {
  const items = buildLegendItems([{ label: 'Effective Cost', backgroundColor: '#2563eb' }])
  A.equal(items[0].name, 'Effective Cost')
})

test('custom legend threshold is responsive', () => {
  A.equal(shouldCollapseLegend(6, false), false)
  A.equal(shouldCollapseLegend(7, false), true)
  A.equal(shouldCollapseLegend(4, true), false)
  A.equal(shouldCollapseLegend(5, true), true)
})

test('explorer wires a custom accessible chart legend above the canvas', () => {
  const chart = fs.readFileSync('frontend/src/components/explorer/CostChart.jsx', 'utf8')
  A.match(chart, /from '..\/..\/lib\/chart\.mjs'/)
  A.match(chart, /function ChartLegend/)
  A.match(chart, /setLegendItems\(buildLegendItems\(chart\.data\.datasets\)\)/)
  A.match(chart, /legend: \{ display: false \}/)
  A.ok(chart.indexOf('<ChartLegend ') < chart.indexOf('<canvas'))
  A.match(chart, /role="group" aria-label="Chart series legend"/)
  A.match(chart, /aria-pressed=\{active\}/)
  A.match(chart, /onClick=\{\(\) => onToggle\(item\.index\)\}/)
  A.match(chart, /aria-expanded=\{expanded\}/)
  A.match(chart, /more cost series/)
  A.match(chart, /overflow-wrap:anywhere/)
})
