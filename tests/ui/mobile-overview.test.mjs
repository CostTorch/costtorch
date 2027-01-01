import A from 'node:assert/strict'
import fs from 'node:fs'
import { test } from 'node:test'

const explorer = fs.readFileSync('frontend/src/CostExplorer.jsx', 'utf8')

test('mobile actions retain readable labels and support wrapping', () => {
  A.match(explorer, /mobile-actions w-full gap-2 sm:hidden/)
  A.match(explorer, /hidden flex-wrap items-center justify-end gap-2 sm:flex/)
  A.match(explorer, /Exporting…/)
  A.match(explorer, /className="hidden sm:inline">Export CSV</)
  A.match(explorer, /aria-haspopup="menu"/)
})

test('one responsive cost overview shows the selected metric, applied dates and partial totals', () => {
  A.equal(explorer.match(/aria-label="Cost overview"/g)?.length, 1)
  A.match(explorer, /scope\?\.\[controls.metric\]/)
  A.match(explorer, /scope\.count/)
  A.match(explorer, /controls\.start.*controls\.end/)
  A.match(explorer, /Partial total · observed values only/)
})
