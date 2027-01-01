import A from 'node:assert/strict'
import fs from 'node:fs'
import { test } from 'node:test'

import { activeFilterCount, formatFilterChip } from '../../frontend/src/lib/filters.mjs'

const dimensions = [
  { name: 'provider', label: 'Cloud Provider' },
  { name: 'tag:Team', label: 'Tag · Team' },
]

test('filter chips resolve dimension labels and single values', () => {
  A.deepEqual(
    formatFilterChip({ dim: 'provider', op: 'is', values: ['Amazon Web Services'] }, dimensions),
    { label: 'Cloud Provider: Amazon Web Services', removable: true }
  )
  A.deepEqual(
    formatFilterChip({ dim: 'service_category', op: 'is', values: ['Compute'] }, dimensions),
    { label: 'Service Category: Compute', removable: true }
  )
})

test('filter chips summarize multiple and excluded values', () => {
  A.equal(formatFilterChip({ dim: 'tag:Team', op: 'is', values: ['Core', 'Data'] }, dimensions).label, 'Tag · Team: 2 values')
  A.equal(formatFilterChip({ dim: 'provider', op: 'is_not', values: ['Microsoft'] }, dimensions).label, 'Cloud Provider: ≠ Microsoft')
  A.equal(formatFilterChip({ dim: 'provider', op: 'is_not', values: ['Microsoft', 'Google Cloud'] }, dimensions).label, 'Cloud Provider: not 2 values')
})

test('empty filters are not removable or counted as active', () => {
  A.deepEqual(formatFilterChip({ dim: 'provider', op: 'is', values: [] }, dimensions), { label: 'Cloud Provider: no values', removable: false })
  A.equal(activeFilterCount([
    { dim: 'provider', values: ['AWS'] },
    { dim: 'provider', values: [] },
    { dim: '', values: ['orphan'] },
    { dim: 'tag:Team', values: ['Core', 'Data'] },
  ]), 2)
})

test('explorer wires a mobile-only sticky summary and focused editor', () => {
  const explorer = fs.readFileSync('frontend/src/CostExplorer.jsx', 'utf8')
  A.match(explorer, /from '.\/lib\/filters\.mjs'/)
  A.match(explorer, /function MobileConstraintSummary/)
  A.match(explorer, /function MobileViewEditor/)
  A.match(explorer, /sticky[^"']*sm:hidden/)
  A.match(explorer, /hidden sm:block/)
  A.match(explorer, /aria-label={`Remove filter /)
  A.doesNotMatch(explorer, /fetch\([^\n]+mobile/i)
})
