import A from 'node:assert/strict'
import fs from 'node:fs'
import { runInNewContext } from 'node:vm'
import { test } from 'node:test'

import {
  MAX_VIEWS,
  SAVED_VIEWS_KEY,
  buildViewSearch,
  clearRecent,
  deleteView,
  describeSearchParams,
  isViewSaved,
  loadRecent,
  loadViews,
  parseViewFilters,
  pushRecent,
  renameView,
  saveView,
} from '../../frontend/src/lib/views.mjs'
import { toCondition, toFilterTree } from '../../frontend/src/lib/spec.mjs'
import { parseHiddenColumns, parseSort } from '../../frontend/src/lib/table.mjs'

class MemoryStorage {
  constructor() { this.data = new Map() }
  getItem(key) { return this.data.has(key) ? this.data.get(key) : null }
  setItem(key, value) { this.data.set(key, String(value)) }
  removeItem(key) { this.data.delete(key) }
}

const search = '?q=%7B%22dimensions%22%3A%5B%22provider%22%5D%2C%22metrics%22%3A%5B%22effective_cost%22%5D%2C%22time_range%22%3A%7B%22start%22%3A%222025-01-01%22%2C%22end%22%3A%222026-01-01%22%7D%7D&preset=last-12-months&sort=effective_cost%3Adesc&cols=-count'

test('saved-view CRUD preserves canonical URL state and sorts by latest update', () => {
  const storage = new MemoryStorage()
  A.deepEqual(loadViews(storage), [])
  A.equal(storage.getItem(SAVED_VIEWS_KEY), null)

  const first = saveView('  Monthly AWS  ', search, storage, { now: 100, id: 'first' })
  const second = saveView('Quarterly view', '?q=quarterly', storage, { now: 200, id: 'second' })
  A.equal(first.name, 'Monthly AWS')
  A.deepEqual(loadViews(storage).map((view) => view.id), ['second', 'first'])

  const renamed = renameView('first', 'Month-end AWS', storage, { now: 300 })
  A.equal(renamed.searchParams, search)
  A.equal(loadViews(storage)[0].name, 'Month-end AWS')

  deleteView(second.id, storage)
  A.deepEqual(loadViews(storage).map((view) => view.id), ['first'])
})

test('saved views validate names and reject the 51st view without eviction', () => {
  const storage = new MemoryStorage()
  A.throws(() => saveView('   ', search, storage), /name/i)
  A.throws(() => saveView('x'.repeat(81), search, storage), /80/)
  for (let index = 0; index < MAX_VIEWS; index += 1) {
    saveView(`View ${index + 1}`, `?q=${index}`, storage, { now: index, id: `view-${index}` })
  }
  A.throws(() => saveView('View 51', '?q=51', storage), /50 saved views/)
  A.equal(loadViews(storage).length, 50)
})

test('recent history deduplicates, moves revisits to front, rolls at ten, and clears', () => {
  const storage = new MemoryStorage()
  for (let index = 0; index < 12; index += 1) pushRecent(`?q=${index}`, storage, { now: index })
  A.equal(loadRecent(storage).length, 10)
  A.equal(loadRecent(storage)[0].searchParams, '?q=11')

  pushRecent('?q=5', storage, { now: 20 })
  A.equal(loadRecent(storage)[0].searchParams, '?q=5')
  A.equal(loadRecent(storage).filter((entry) => entry.searchParams === '?q=5').length, 1)

  clearRecent(storage)
  A.deepEqual(loadRecent(storage), [])
})

test('dirty detection and view labels use the URL as the only state model', () => {
  const views = [{ id: 'one', searchParams: search }]
  A.equal(isViewSaved(views, search), true)
  const reordered = new URLSearchParams(search)
  reordered.sort()
  A.equal(isViewSaved(views, `?${reordered}`), true)
  A.equal(isViewSaved(views, `${search}&limit=100`), false)
  A.equal(describeSearchParams(search), 'Provider · Effective Cost · Last 12 months')
})

test('share links preserve query dates, chart and table settings, and explicitly visible columns', () => {
  const spec = {
    dimensions: ['service'],
    metrics: ['effective_cost'],
    time_range: { start: '2026-10-01', end: '2026-11-01', granularity: 'daily' },
  }
  const controls = { limit: '50', preset: 'month-to-date' }
  const sort = { column: 'effective_cost_delta_pct', direction: 'asc' }
  const params = new URLSearchParams(buildViewSearch(spec, controls, {
    sort, hiddenColumns: new Set(), chartType: 'line', tableLayout: 'date',
  }))
  A.deepEqual(JSON.parse(params.get('q')), spec)
  A.deepEqual(parseSort(params.get('sort'), 'effective_cost'), sort)
  A.deepEqual(parseHiddenColumns(params.get('cols')), [])
  A.deepEqual(parseHiddenColumns(null), ['count'])
  A.equal(params.get('preset'), 'month-to-date')
  A.equal(params.get('limit'), '50')
  A.equal(params.get('chart'), 'line')
  A.equal(params.get('table'), 'date')
  A.equal(params.has('dimension'), false)
})

test('reopening a view preserves separate same-dimension filter predicates', () => {
  const filterTree = toFilterTree([
    toCondition('tag:business|unit', 'is', ['Science', 'Product']),
    toCondition('tag:business|unit', 'is', ['Product', 'Engineering']),
    toCondition('provider', 'is_not', ['Azure']),
    toCondition('usage_quantity', 'is', [42]),
  ])
  let id = 0
  const filters = parseViewFilters(filterTree, () => ++id)
  A.deepEqual(filters.map((filter) => filter.id), [1, 2, 3, 4])
  A.deepEqual(toFilterTree(filters.map(({ dim, op, values }) => toCondition(dim, op, values))), filterTree)
})

test('saved and recent month-to-date views retain the selected period label', () => {
  const storage = new MemoryStorage()
  const params = new URLSearchParams({
    q: JSON.stringify({
      dimensions: ['provider'],
      metrics: ['effective_cost'],
      time_range: { start: '2026-10-01', end: '2026-10-12', granularity: 'monthly' },
      comparison: { period: 'day', offset_periods: 11 },
    }),
    preset: 'month-to-date',
  })
  const monthToDateSearch = `?${params}`
  saveView('Current month', monthToDateSearch, storage, { now: 100, id: 'month-to-date' })
  pushRecent(monthToDateSearch, storage, { now: 100 })

  for (const view of [loadViews(storage)[0], loadRecent(storage)[0]]) {
    A.equal(describeSearchParams(view.searchParams), 'Provider · Effective Cost · Month to date')
    A.equal(view.searchParams, monthToDateSearch)
  }
})

test('explorer wires saved and recent views without a backend dependency', () => {
  const explorer = fs.readFileSync('frontend/src/CostExplorer.jsx', 'utf8')
  A.match(explorer, /from '.\/lib\/views\.mjs'/)
  A.match(explorer, />Save view</)
  A.match(explorer, /My views/)
  A.match(explorer, /<CopyViewLink search=\{currentSearch\}/)
  A.match(explorer, /pushRecent/)
  A.doesNotMatch(explorer, /window\.location\.search\s*=/)
  A.match(explorer, /loadSearchParams/)
  A.doesNotMatch(explorer, /dangerouslySetInnerHTML/)
})

test('the CostTorch bootstrap carries over preferences once without migrating login state', () => {
  const localStorage = new MemoryStorage()
  const document = { documentElement: { dataset: {} } }
  const boot = fs.readFileSync('frontend/public/js/appearance.js', 'utf8')
  localStorage.setItem('owncost:saved-views', JSON.stringify([{ name: 'Monthly', searchParams: search }]))
  localStorage.setItem('owncost:recent-views', '[]')
  localStorage.setItem('owncost:appearance', 'dark')
  localStorage.setItem('costtorch:appearance', 'light')
  localStorage.setItem('owncost:sso-return', '/private')
  runInNewContext(boot, { localStorage, document })
  A.equal(localStorage.getItem(SAVED_VIEWS_KEY), localStorage.getItem('owncost:saved-views'))
  A.equal(document.documentElement.dataset.appearance, 'light')
  A.equal(localStorage.getItem('costtorch:sso-return'), null)
  clearRecent(localStorage)
  runInNewContext(boot, { localStorage, document })
  A.equal(localStorage.getItem('costtorch:recent-views'), null)
})
