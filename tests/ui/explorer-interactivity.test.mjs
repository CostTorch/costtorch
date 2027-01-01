import A from 'node:assert/strict'
import fs from 'node:fs'
import path from 'node:path'
import { test } from 'node:test'

import { CHART_TYPES, parseChartType, toPercentDatasets } from '../../frontend/src/lib/chart.mjs'

const explorer = fs.readFileSync('frontend/src/CostExplorer.jsx', 'utf8')
const chart = fs.readFileSync('frontend/src/components/explorer/CostChart.jsx', 'utf8')

test('chart type parsing falls back to stacked for unknown values', () => {
  A.deepEqual(CHART_TYPES, ['stacked', 'line', 'percent'])
  A.equal(parseChartType('line'), 'line')
  A.equal(parseChartType('percent'), 'percent')
  A.equal(parseChartType('pie'), 'stacked')
  A.equal(parseChartType(null), 'stacked')
})

test('percent datasets keep exact amounts and compute each bucket share', () => {
  const datasets = [
    { label: 'AWS', exactData: ['75.00', '0'], data: [75, 0] },
    { label: 'GCP', exactData: ['25.00', '0'], data: [25, 0] },
  ]
  const out = toPercentDatasets(datasets)
  A.deepEqual(out[0].exactData, ['75.00', '0'])
  A.deepEqual(out[0].data, [75, 0])
  A.deepEqual(out[1].data, [25, 0])
  A.deepEqual(out[0].shareData, ['75.0%', '0.0%'])
  A.deepEqual(out[1].shareData, ['25.0%', '0.0%'])
  A.deepEqual(datasets[0].data, [75, 0], 'input datasets are not mutated')
})

test('percent datasets use absolute magnitudes so credits cannot break the stack', () => {
  const out = toPercentDatasets([
    { label: 'Usage', exactData: ['90'], data: [90] },
    { label: 'Credit', exactData: ['-10'], data: [-10] },
  ])
  A.deepEqual(out.map((dataset) => dataset.data[0]), [90, 10])
})

test('chart exposes display modes, pointer affordance, and legend reset', () => {
  A.match(chart, /aria-label="Chart display mode"/)
  A.match(chart, /\['stacked', 'Stacked'\]/)
  A.match(chart, /\['line', 'Line'\]/)
  A.match(chart, /\['percent', '100%'\]/)
  A.match(chart, /aria-pressed=\{chartType === mode\}/)
  A.match(chart, /style\.cursor/)
  A.match(chart, /Show all/)
})

test('explorer wires exclusion, row search, totals, and filter chips', () => {
  A.match(explorer, /excludeFilterValue/)
  A.match(explorer, /aria-label="Filter breakdown rows"/)
  A.match(explorer, /<tfoot>/)
  A.match(explorer, /aria-label=\{`Remove filter \$\{chip\.label\}`\}/)
  A.match(explorer, /Clear filters/)
  A.match(explorer, /aria-label=\{`Filter to /)
  A.match(explorer, /aria-label=\{`Exclude /)
})

test('explorer keyboard affordances close popovers and add custom filter values', () => {
  A.match(explorer, /event\.key !== 'Escape'/)
  A.match(explorer, /ArrowDown/)
  A.match(explorer, /ArrowUp/)
  A.match(explorer, /Add “\{trimmed\}”/)
})

test('saved views load without a page reload and Back/Forward are honoured', () => {
  A.doesNotMatch(explorer, /window\.location\.search\s*=/)
  A.match(explorer, /loadSearchParams/)
  A.match(explorer, /addEventListener\('popstate'/)
  A.match(explorer, /navigate\(\{ search \}\)/)
})

// Vite happily bundles a reference to an identifier that was never imported and
// the failure only appears when the component renders. Catch that statically.
function sourceFiles(directory) {
  return fs.readdirSync(directory, { withFileTypes: true }).flatMap((entry) => {
    const full = path.join(directory, entry.name)
    if (entry.isDirectory()) return sourceFiles(full)
    return /\.(jsx|mjs)$/.test(entry.name) ? [full] : []
  })
}

test('every helper exported from lib/*.mjs that a component calls is imported or defined there', () => {
  const libDirectory = 'frontend/src/lib'
  const exported = new Set()
  for (const file of fs.readdirSync(libDirectory).filter((name) => name.endsWith('.mjs'))) {
    const text = fs.readFileSync(path.join(libDirectory, file), 'utf8')
    for (const match of text.matchAll(/export (?:async )?function (\w+)/g)) exported.add(match[1])
  }
  const problems = []
  for (const file of sourceFiles('frontend/src').filter((name) => name.endsWith('.jsx'))) {
    const text = fs.readFileSync(file, 'utf8')
    const imports = [...text.matchAll(/import\s[\s\S]*?\sfrom\s+['"][^'"]+['"]/g)].map((match) => match[0]).join('\n')
    const body = text.replace(/import\s[\s\S]*?\sfrom\s+['"][^'"]+['"]/g, '')
    for (const name of exported) {
      if (!new RegExp(`(?<![.\\w])${name}\\(`).test(body)) continue
      const imported = new RegExp(`\\b${name}\\b`).test(imports)
      const defined = new RegExp(`(?:function|const|let|var)\\s+${name}\\b|[{,(]\\s*${name}\\s*[,})=]`).test(body)
      if (!imported && !defined) problems.push(`${file}: ${name}`)
    }
  }
  A.deepEqual(problems, [])
})
