import { strict as A } from 'node:assert'
import fs from 'node:fs'
import { test } from 'node:test'

const explorer = fs.readFileSync('frontend/src/CostExplorer.jsx', 'utf8')
const costChart = fs.readFileSync('frontend/src/components/explorer/CostChart.jsx', 'utf8')

test('cost breakdown owns comparison coverage qualification', () => {
  A.match(explorer, /computeCoverage/)
  A.match(explorer, /coverageMessage/)
  A.match(explorer, /comparisonCoverageNote/)
  A.match(explorer, /Cost breakdown[\s\S]*comparison-coverage-note/)
  A.match(explorer, /coverageMessage\(comparisonCoverage\)/)
})

test('breakdown does not claim insufficient prior data before the first rows load', () => {
  A.match(explorer, /resultCompare && rows\.length > 0[\s\S]*coverageMessage/)
})

test('time-series chart never consumes previous-period comparison columns', () => {
  A.match(costChart, /export function CostChart/)
  A.doesNotMatch(costChart, /showPrevious/)
  A.doesNotMatch(costChart, /_previous/)
  A.doesNotMatch(costChart, /stack: 'previous'/)
})

test('dimensioned charts expose one selected-range stack with plain group labels', () => {
  A.doesNotMatch(costChart, /stack:/)
  A.doesNotMatch(costChart, /\$\{val\} · Current period/)
  A.doesNotMatch(costChart, /Other \(\$\{rest\.length\}\) · Previous period/)
})

test('headline no longer depends on grouped-row coverage', () => {
  A.match(explorer, /trendFor\(scope, controls\)/)
  A.doesNotMatch(explorer, /trendFor\(scope, rows, controls\)/)
})
