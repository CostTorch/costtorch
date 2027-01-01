import { strict as A } from 'node:assert'
import { test } from 'node:test'

import { computeCoverage, coverageMessage, metricCoverageMessage } from '../../frontend/src/lib/coverage.mjs'

const metric = 'effective_cost'

function row(current, previous) {
  return {
    effective_cost: String(current),
    effective_cost_previous: previous === null || previous === undefined ? null : String(previous),
  }
}

test('coverage is weighted by current spend, not the number of groups', () => {
  const result = computeCoverage([
    row(90, null),
    row(5, 4),
    row(5, 4),
  ], metric)

  A.equal(result.ratio, "0.1")
  A.equal(result.category, 'low')
})

test('coverage at the 50% threshold is partial', () => {
  const result = computeCoverage([row(50, 40), row(50, null)], metric)

  A.equal(result.ratio, "0.5")
  A.equal(result.category, 'partial')
})

test('coverage below the threshold is low and qualifies the comparison', () => {
  const result = computeCoverage([row(49, 40), row(51, null)], metric)

  A.equal(result.category, 'low')
  A.equal(coverageMessage(result), 'Insufficient prior-period data for comparison')
})

test('partial coverage message states the spend share with a baseline', () => {
  const result = computeCoverage([row(75, 70), row(25, null)], metric)

  A.equal(result.category, 'partial')
  A.equal(coverageMessage(result), 'Partial prior-period data — 75% of displayed spend has a baseline')
})

test('complete coverage needs no qualification', () => {
  const result = computeCoverage([row(80, 70), row(20, -10)], metric)

  A.equal(result.ratio, "1")
  A.equal(result.category, 'complete')
  A.equal(coverageMessage(result), '')
})

test('negative current credits contribute their magnitude instead of cancelling spend', () => {
  const result = computeCoverage([row(80, 70), row(-20, -10), row(100, null)], metric)

  A.equal(result.ratio, "0.5")
  A.equal(result.category, 'partial')
})

test('no previous values is absent', () => {
  const result = computeCoverage([row(80, null), row(20, null)], metric)

  A.equal(result.ratio, "0")
  A.equal(result.category, 'absent')
})

test('empty data is absent', () => {
  A.deepEqual(computeCoverage([], metric), {
    ratio: "0",
    category: 'absent',
    coveredSpend: "0",
    totalSpend: "0",
  })
})

test('full-scope metric missingness is qualified separately from displayed coverage', () => {
  A.match(metricCoverageMessage([{metric:'effective_cost',status:'partial',observed_rows:'1',input_rows:'2'}]), /1 of 2 scoped input rows observed; totals are partial/)
  A.match(metricCoverageMessage([{metric:'effective_cost',status:'missing',observed_rows:'0',input_rows:'2'}], 'Prior'), /Prior Effective Cost.*values are missing/)
  A.match(metricCoverageMessage(null), /evidence is unavailable/)
  A.equal(metricCoverageMessage([{status:'complete'}]), '')
})
