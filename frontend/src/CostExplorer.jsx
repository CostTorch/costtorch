import { Badge, Heading, Table, TableBody, TableCell, TableHead, TableHeader, TableRow, Text } from './components/ui/Data.jsx'
import { Button, Checkbox, Field, Label, Input, Select } from './components/ui/Controls.jsx'
import { Dialog, DialogActions, DialogBody, DialogTitle } from './components/ui/Dialog.jsx'
import { useAccess } from './lib/access-context.jsx'
import { proposalApi } from './lib/proposals.mjs'
import { useNavigate } from 'react-router-dom'
import { apiFetch } from './lib/access.mjs'
import { Fragment, useEffect, useId, useMemo, useRef, useState } from 'react'
import { Popover, PopoverButton, PopoverPanel } from '@headlessui/react'

import { DimensionCombobox } from './components/DimensionCombobox.jsx'
import { CopyViewLink } from './components/explorer/CopyViewLink.jsx'
import { CostChart } from './components/explorer/CostChart.jsx'
import { CostChanges } from './components/explorer/CostChanges.jsx'
import { DateBreakdownTable } from './components/explorer/DateBreakdownTable.jsx'
import { DetailDialog } from './components/explorer/DetailDialog.jsx'
import { fmtNum, formatCost, formatCostChange, metricCurrency, prettyCol } from './lib/format.mjs'
import { compareDecimals, percentageDecimal, roundDecimal, sumDecimals } from './lib/decimal.mjs'
import { costMetricOptions, debounce, isAbortError, refreshErrorMessage } from './lib/query.mjs'
import { buildBreakdownSpec, buildScopeSpec, buildSpec, excludeFilterValue, narrowToGroup, toCondition, toFilterTree } from './lib/spec.mjs'
import { parseChartType } from './lib/chart.mjs'
import { buildDimensionList, dimensionBuilderHref } from './lib/dimensions.mjs'
import { canDrilldownFrom, drilldownChoices, loadDrilldownPreferences, nextDrilldownDimension, saveDrilldownPreferences } from './lib/drilldown.mjs'
import { readDimensionResponse } from './lib/dimension-values.mjs'
import { comparisonWindow, displayRange, fmtPeriod, PERIOD_LABELS, presetRange } from './lib/time.mjs'
import { isNumCol } from './lib/dom.mjs'
import { comparisonFor, previousRange, trendFor } from './lib/comparison.mjs'
import { computeCoverage, coverageMessage, metricCoverageMessage } from './lib/coverage.mjs'
import { dateTableGroupLabel } from './lib/date-table.mjs'
import { mobileComparisonFor } from './lib/results.mjs'
import { activeFilterCount, formatFilterChip } from './lib/filters.mjs'
export { CostChart }
import {
  buildViewSearch,
  clearRecent,
  deleteView,
  describeSearchParams,
  isViewSaved,
  loadRecent,
  loadViews,
  parseViewFilters,
  pushRecent,
  relativeTime,
  renameView,
  saveView,
} from './lib/views.mjs'
import {
  adaptSort,
  defaultHiddenColumns,
  defaultSort,
  nextSort,
  parseHiddenColumns,
  parseSort,
  resultColumns,
  sortRows,
  visibleResultColumns,
} from './lib/table.mjs'

const REFRESH_DEBOUNCE_MS = 250
const EXPLORER_QUERY_LIMIT = 10_000

const API = '/api/v1'
let nextFilterId = 1

function defaults() {
  const range = presetRange('last-12-months')
  return {
    groupBy: 'provider',
    metric: 'effective_cost',
    granularity: 'monthly',
    preset: 'last-12-months',
    start: range.start,
    end: range.end,
    limit: '50',
    compare: true,
  }
}

function parseSharedState(search = window.location.search) {
  // A minimal URL-like wrapper lets saved/recent views and history navigation
  // reuse this parser without touching window.location.
  const url = { searchParams: new URLSearchParams(String(search).replace(/^\?/, '')) }
  const requestedDimension = url.searchParams.get('dimension')
  const initialControls = defaults()
  const out = {
    controls: initialControls,
    filters: [],
    sort: parseSort(url.searchParams.get('sort'), initialControls.metric),
    hiddenColumns: parseHiddenColumns(url.searchParams.get('cols')),
    chartType: parseChartType(url.searchParams.get('chart')),
    tableLayout: url.searchParams.get('table') === 'date' ? 'date' : 'summary',
  }
  const raw = url.searchParams.get('q')
  if (!raw) {
    if (requestedDimension) out.controls.groupBy = requestedDimension
    return out
  }

  try {
    let spec
    try {
      spec = JSON.parse(raw)
    } catch {
      spec = JSON.parse(decodeURIComponent(raw))
    }

    const sharedPreset = url.searchParams.get('preset')
    out.controls = {
      ...out.controls,
      groupBy: spec.dimensions?.[0] || out.controls.groupBy,
      metric: spec.metrics?.[0] || out.controls.metric,
      granularity: spec.time_range?.granularity || out.controls.granularity,
      start: spec.time_range?.start || out.controls.start,
      end: spec.time_range?.end || out.controls.end,
      preset: Object.hasOwn(PERIOD_LABELS, sharedPreset) ? sharedPreset : '',
      limit: url.searchParams.get('limit') || out.controls.limit,
    }
    out.sort = parseSort(url.searchParams.get('sort'), out.controls.metric)
    if (requestedDimension) out.controls.groupBy = requestedDimension

    out.filters = parseViewFilters(spec.filters, () => nextFilterId++)
  } catch {
    // Bad shared URL: keep defaults.
  }
  return out
}

async function json(url, options, groupBy) {
  const resp = await apiFetch(url, options)
  if (!resp.ok) throw new Error(`Request failed: ${resp.status}`)
  return readDimensionResponse(groupBy, resp)
}

async function loadDimValues(dim) {
  if (!dim) return []
  const body = JSON.stringify({
    spec: {
      dimensions: [dim],
      metrics: [],
      distinct: true,
      time_range: { start: '1900-01-01', end: '2100-01-01', granularity: 'monthly' },
      sort: [{ column: dim, direction: 'asc' }],
      limit: 100,
    },
  })
  const data = await json(`${API}/query`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body }, dim)
  return (data.data?.rows || [])
    .filter((row) => row[dim] !== null && row[dim] !== undefined)
    .map((row) => ({ value: String(row[dim]), label: String(row[dim]) }))
}

// `comparisonFor` / `previousWindow` live in lib/comparison.mjs (pure, tested).
const previousWindow = previousRange

function filterTree(filters) {
  return toFilterTree(filters.map((f) => toCondition(f.dim, f.op, f.values)))
}

function timeRange(controls) {
  return { start: controls.start, end: controls.end, granularity: controls.granularity }
}

function mainSpec(controls, filters) {
  return buildSpec(
    {
      dimensions: controls.groupBy ? [controls.groupBy] : [],
      metrics: [controls.metric],
      time_range: timeRange(controls),
      sort: [{ column: controls.metric, direction: 'desc' }],
      limit: EXPLORER_QUERY_LIMIT,
    },
    filterTree(filters),
    comparisonFor(controls)
  )
}

export function CostExplorer() {
  const access = useAccess()
  const navigate = useNavigate()
  const initial = useMemo(parseSharedState, [])
  const [dimensions, setDimensions] = useState([])
  const [metrics, setMetrics] = useState([])
  const [controls, setControls] = useState(initial.controls)
  const [filters, setFilters] = useState(initial.filters)
  const [drillPreferences, setDrillPreferences] = useState(loadDrilldownPreferences)
  const [tableSort, setTableSort] = useState(initial.sort)
  const [hiddenColumns, setHiddenColumns] = useState(() => new Set(initial.hiddenColumns))
  const [rows, setRows] = useState([])
  const [seriesRows, setSeriesRows] = useState([])
  const [scope, setScope] = useState(null)
  const [inputCoverage, setInputCoverage] = useState(null)
  const [priorInputCoverage, setPriorInputCoverage] = useState(null)
  const [loading, setLoading] = useState(true)
  const [refreshing, setRefreshing] = useState(false)
  const [recovered, setRecovered] = useState(false)
  const [error, setError] = useState('')
  const [dimsError, setDimsError] = useState('')
  const [appliedView, setAppliedView] = useState(null)
  const [retry, setRetry] = useState(0)
  const [filtersOpen, setFiltersOpen] = useState(initial.filters.length > 0)
  const [optionsOpen, setOptionsOpen] = useState(false)
  const [exportState, setExportState] = useState('')
  const [exportError, setExportError] = useState('')
  const [detail, setDetail] = useState(null)
  const [savedViews, setSavedViews] = useState(() => loadViews())
  const [recentViews, setRecentViews] = useState(() => loadRecent())
  const [saveDialogOpen, setSaveDialogOpen] = useState(false)
  const [mobileEditorOpen, setMobileEditorOpen] = useState(false)
  useEffect(() => {
    const desktop = window.matchMedia('(min-width: 40rem)')
    const closeEditor = () => { if (desktop.matches) setMobileEditorOpen(false) }
    desktop.addEventListener('change', closeEditor)
    return () => desktop.removeEventListener('change', closeEditor)
  }, [])
  const [mobileEditorSection, setMobileEditorSection] = useState('controls')
  const querySeq = useRef(0)
  const abortRef = useRef(null)
  const hadErrorRef = useRef(false)
  const lastRecordedSearch = useRef('')
  const [chartType, setChartType] = useState(initial.chartType)
  const [tableLayout, setTableLayout] = useState(initial.tableLayout)
  const [tableSearch, setTableSearch] = useState('')
  const [rowPage, setRowPage] = useState(0)

  // Apply a URL query string to the live explorer state without a page reload,
  // so API-key credentials (memory only) survive loading saved views and
  // browser Back/Forward navigation.
  function applySearch(search) {
    const parsed = parseSharedState(search)
    const next = { ...parsed.controls }
    if (dimensions.length && !dimensions.some((d) => d.name === next.groupBy)) next.groupBy = dimensions[0].name
    if (metrics.length && !metrics.includes(next.metric)) next.metric = metrics[0]
    setControls(next)
    setFilters(parsed.filters)
    setTableSort(parsed.sort)
    setHiddenColumns(new Set(parsed.hiddenColumns))
    setChartType(parsed.chartType)
    setTableLayout(parsed.tableLayout)
    setFiltersOpen(parsed.filters.length > 0)
  }

  function loadSearchParams(searchParams) {
    const search = String(searchParams).startsWith('?') ? String(searchParams) : `?${searchParams}`
    navigate({ search })
    applySearch(search)
  }

  useEffect(() => {
    const onPopState = () => applySearch(window.location.search)
    window.addEventListener('popstate', onPopState)
    return () => window.removeEventListener('popstate', onPopState)
  }, [dimensions, metrics])

  const spec = useMemo(() => mainSpec(controls, filters), [controls, filters])
  const breakdownSpec = useMemo(() => buildBreakdownSpec(spec), [spec])
  const compare = useMemo(() => comparisonFor(controls), [controls])
  const availableColumns = useMemo(() => resultColumns(rows, appliedView?.controls.metric || controls.metric, appliedView ? comparisonFor(appliedView.controls) : compare), [rows, controls.metric, compare, appliedView])
  // Dimensions are "loading" until the first schema fetch resolves and either
  // populates the list or records an error.
  const dimsLoading = dimensions.length === 0 && !dimsError

  useEffect(() => {
    let live = true
    Promise.all([json(`${API}/dimensions`), json(`${API}/schema`)])
      .then(([dims, schema]) => {
        if (!live) return
        const built = buildDimensionList([
          ...(dims.data?.dimensions || []).filter((d) => !['billing_currency', 'pricing_currency'].includes(d.name)),
          { name: 'billing_currency', label: 'Billing Currency', type: 'builtin' },
          { name: 'pricing_currency', label: 'Pricing Currency', type: 'builtin' },
        ], schema.data?.tag_keys || [])
        const metricCols = costMetricOptions(schema.data?.metrics)
        setDimensions(built)
        setMetrics(metricCols)
        setControls((c) => {
          const groupBy = built.some((d) => d.name === c.groupBy) ? c.groupBy : built[0]?.name || ''
          const metric = metricCols.includes(c.metric) ? c.metric : metricCols[0] || c.metric
          if (groupBy === c.groupBy && metric === c.metric) return c
          return { ...c, groupBy, metric }
        })
      })
      .catch((e) => {
        if (!live) return
        setDimsError(e.message)
      })
    return () => {
      live = false
    }
  }, [])

  useEffect(() => {
    if (!controls.metric || !controls.start || !controls.end || controls.start >= controls.end) return

    // Debounce bursty control/filter changes so typing a date or rapidly
    // toggling filters coalesces into one settled refresh.
    const run = debounce(() => {
      // Abort any superseded in-flight request (primary cancellation mechanism).
      abortRef.current?.abort()
      const controller = new AbortController()
      abortRef.current = controller

      const hadData = rows.length > 0
      if (hadData) setRefreshing(true)
      else setLoading(true)
      setError('')
      setRecovered(false)

      const seq = ++querySeq.current
      const opts = { method: 'POST', headers: { 'Content-Type': 'application/json' }, signal: controller.signal }
      Promise.all([
        apiFetch(`${API}/query`, { ...opts, body: JSON.stringify(spec) }),
        apiFetch(`${API}/query`, { ...opts, body: JSON.stringify(breakdownSpec) }),
        apiFetch(`${API}/query`, { ...opts, body: JSON.stringify(buildScopeSpec(timeRange(controls), filterTree(filters), compare, controls.metric)) }),
      ])
        .then(async ([mainResp, breakdownResp, scopeResp]) => {
          if (seq !== querySeq.current || controller.signal.aborted) return
          if (!mainResp.ok) {
            const body = await mainResp.json().catch(() => ({}))
            throw new Error(body?.error?.message || `Query failed: ${mainResp.status}`)
          }

          if (!breakdownResp.ok) {
            const body = await breakdownResp.json().catch(() => ({}))
            throw new Error(body?.error?.message || 'The cost breakdown could not be loaded. Please retry.')
          }

          // Keep the chart, period breakdown, overview, and their context together
          // if any part of the refresh fails.
          if (!scopeResp.ok) throw new Error('The overview could not be loaded. Please retry.')
          const [mainBody, breakdownBody, scopeBody] = await Promise.all([
            readDimensionResponse(controls.groupBy, mainResp),
            readDimensionResponse(controls.groupBy, breakdownResp),
            scopeResp.json(),
          ])
          if (seq !== querySeq.current || controller.signal.aborted) return
          setSeriesRows(mainBody.data?.rows || [])
          setRows(breakdownBody.data?.rows || [])
          setDetail(null)
          setAppliedView({ controls, filters, requestKey: JSON.stringify(spec) })
          setScope(scopeBody?.data?.rows?.[0] || null)
          setInputCoverage(breakdownBody.data?.coverage ?? null)
          setPriorInputCoverage(breakdownBody.data?.comparison_coverage ?? null)
          setError('')
          if (hadErrorRef.current) {
            setRecovered(true)
            hadErrorRef.current = false
          }
        })
        .catch((e) => {
          // Intended cancellation from a newer query — never an error.
          if (isAbortError(e)) return
          if (seq !== querySeq.current || controller.signal.aborted) return
          // Keep the last good view visible; qualify it as stale.
          hadErrorRef.current = true
          setRecovered(false)
          setError(refreshErrorMessage(e, hadData))
        })
        .finally(() => {
          if (seq !== querySeq.current || controller.signal.aborted) return
          setLoading(false)
          setRefreshing(false)
        })
    }, REFRESH_DEBOUNCE_MS)

    run()
    return () => {
      run.cancel()
      // Abort immediately on a dependency change. Waiting for the next
      // debounced run leaves a window where an obsolete response can win.
      abortRef.current?.abort()
    }
  }, [controls, filters, spec, breakdownSpec, retry])

  useEffect(() => {
    if (!availableColumns.length) return
    setTableSort((current) => adaptSort(current, availableColumns, appliedView?.controls.metric || controls.metric))
    setHiddenColumns((current) => {
      const next = new Set([...current].filter((column) => availableColumns.includes(column) || column === 'count'))
      return next.size === current.size && [...next].every((column) => current.has(column)) ? current : next
    })
  }, [availableColumns, controls.metric, appliedView])

  async function downloadCsv() {
    if (exportState === 'busy') return
    setExportState('busy')
    setExportError('')
    try {
      const resp = await apiFetch(`${API}/query`, {
        method: 'POST', headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ ...breakdownSpec, format: 'csv' }),
      })
      if (!resp.ok) throw new Error('Export could not be completed. Try again.')
      const blob = await resp.blob()
      const url = URL.createObjectURL(blob)
      const a = document.createElement('a')
      a.href = url
      a.download = 'costtorch-export.csv'
      a.click()
      URL.revokeObjectURL(url)
      setExportState('done')
    } catch {
      setExportState('')
      setExportError('Export could not be completed. Check your connection and try again.')
    }
  }

  async function saveChartDraft() {
    try {
      const record = await proposalApi('/change-sets', {
        title: `${draftDimensionLabel || 'Cloud'} cost analysis`,
        dimensions: [],
        charts: [{
          name: `analysis-${Date.now()}`,
          title: `${draftDimensionLabel || 'Cloud'} costs`,
          kind: spec.spec.include_time_series ? 'time_series' : 'bar',
          spec: spec.spec,
        }],
      })
      navigate(`/dimensions/drafts/${record.id}`)
    } catch (e) {
      setExportError(e.message)
    }
  }

  function resetView() {
    const reset = defaults()
    setControls(reset)
    setFilters([])
    setTableSort(defaultSort(reset.metric))
    setHiddenColumns(new Set(defaultHiddenColumns()))
  }

  function openMobileEditor(section = 'controls') {
    setMobileEditorSection(section)
    setMobileEditorOpen(true)
  }

  // A retained response always travels with the controls and filters that produced it.
  // Draft changes never relabel old numbers, even during the debounce interval.
  const resultControls = appliedView?.controls ?? controls
  const resultCompare = comparisonFor(resultControls)
  const invalidDates = !controls.start || !controls.end || controls.start >= controls.end
  const pendingView = Boolean(appliedView && appliedView.requestKey !== JSON.stringify(spec))
  const busyView = loading || refreshing || (pendingView && !error && !invalidDates)
  const retainedScope = appliedView?.filters.filter((filter) => filter.values.length).map((filter) => formatFilterChip(filter, dimensions).label).join(' · ') || 'All available cost data'
  const dimensionLabel = dimensions.find((d) => d.name === resultControls.groupBy)?.label || resultControls.groupBy
  const draftDimensionLabel = dimensions.find((d) => d.name === controls.groupBy)?.label || controls.groupBy
  const metricLabel = prettyCol(resultControls.metric || 'effective_cost')
  const canSaveView = Boolean(appliedView) && !busyView && !error && !invalidDates
  const currentViewSearch = canSaveView ? buildViewSearch(spec.spec, controls, {
    sort: tableSort, hiddenColumns, chartType, tableLayout,
  }) : ''
  const currentSaved = canSaveView && isViewSaved(savedViews, currentViewSearch)
  useEffect(() => {
    if (!currentViewSearch) return
    const write = debounce(() => {
      if (window.location.search !== currentViewSearch) {
        const url = new URL(window.location.href)
        url.search = currentViewSearch
        window.history.replaceState(window.history.state, '', url)
      }
      if (lastRecordedSearch.current === currentViewSearch) return
      lastRecordedSearch.current = currentViewSearch
      try {
        setRecentViews(pushRecent(currentViewSearch))
      } catch {
        // Browsers may disable localStorage. URL sharing and querying still work.
      }
    }, 100)
    write()
    return () => write.cancel()
  }, [currentViewSearch])
  const comparisonCoverage = resultCompare ? computeCoverage(rows, resultControls.metric) : null
  const inputCoverageNote = !loading ? [metricCoverageMessage(inputCoverage), resultCompare ? metricCoverageMessage(priorInputCoverage, "Prior") : ""].filter(Boolean).join(". ") : ""
  const comparisonCoverageNote = resultCompare && rows.length > 0 ? coverageMessage(comparisonCoverage) : ''
  const searchTerm = tableSearch.trim().toLowerCase()
  const breakdownLabel = tableLayout === 'date' ? dateTableGroupLabel : rowLabel
  const visibleRows = useMemo(() => searchTerm
    ? rows.filter((row) => breakdownLabel(row, resultControls.groupBy).toLowerCase().includes(searchTerm))
    : rows, [rows, breakdownLabel, resultControls.groupBy, searchTerm])
  const activeSort = useMemo(() => adaptSort(tableSort, availableColumns, resultControls.metric),
    [tableSort, availableColumns, resultControls.metric])
  const sortedRows = useMemo(() => sortRows(
    visibleRows,
    activeSort,
    availableColumns.filter((column) => isNumCol(column, resultControls.metric)),
  ), [visibleRows, activeSort, availableColumns, resultControls.metric])
  const requestedPageSize = Number(controls.limit)
  const pageSize = Number.isSafeInteger(requestedPageSize) && requestedPageSize > 0 ? requestedPageSize : 50
  const lastRowPage = Math.max(0, Math.ceil(visibleRows.length / pageSize) - 1)
  const currentRowPage = Math.min(rowPage, lastRowPage)
  const rowOffset = currentRowPage * pageSize
  const pageRows = sortedRows.slice(rowOffset, rowOffset + pageSize)
  useEffect(() => setRowPage(0), [appliedView?.requestKey, tableSort.column, tableSort.direction, searchTerm, pageSize])
  const totalMetric = rows.length ? sumDecimals(rows.map((row) => row[resultControls.metric])) : null
  const choices = drilldownChoices(controls.groupBy, dimensions, filters)
  const defaultNext = nextDrilldownDimension(controls.groupBy, choices)
  const nextDimension = nextDrilldownDimension(controls.groupBy, choices, drillPreferences)
  const override = drillPreferences[controls.groupBy] === nextDimension ? nextDimension : ''
  const nextLabel = choices.find((d) => d.name === nextDimension)?.label
  const canFilterGroup = canDrilldownFrom(dimensions.find((d) => d.name === resultControls.groupBy))
  const canDrill = canFilterGroup && canSaveView
  function changeDrillPreference(target) {
    const preferences = { ...drillPreferences }
    if (target) preferences[controls.groupBy] = target
    else delete preferences[controls.groupBy]
    setDrillPreferences(preferences)
    saveDrilldownPreferences(preferences)
  }
  const drillControl = choices.length > 0 ? (
    <ControlSelect label="Drill down to" value={override} onChange={changeDrillPreference}>
      <option value="">Default ({choices.find((d) => d.name === defaultNext)?.label})</option>
      {choices.map((d) => <option key={d.name} value={d.name}>{d.label}</option>)}
    </ControlSelect>
  ) : null
  const drillFilter = (value) => {
    if (!canDrill || value == null || value === '') return
    const source = resultControls.groupBy
    const nextControls = { ...controls, groupBy: nextDimension || source }
    const nextFilters = narrowToGroup(filters, source, value, () => nextFilterId++)
    const sort = tableSort.column === source ? { ...tableSort, column: nextControls.groupBy } : tableSort
    const search = buildViewSearch(mainSpec(nextControls, nextFilters).spec, nextControls, { sort, hiddenColumns, chartType, tableLayout })
    if (search === currentViewSearch) return
    // A click can beat the debounced URL write. Record its parent before pushing the child.
    if (window.location.search !== currentViewSearch) window.history.replaceState(window.history.state, '', currentViewSearch)
    navigate({ search })
    setControls(nextControls)
    setFilters(nextFilters)
    setTableSort(sort)
    setTableSearch('')
  }
  function renderGroup(value, label) {
    if (!canFilterGroup || value == null || value === '') return label
    return (
      <button type="button" disabled={!canDrill} aria-label={`Filter to ${label}`} title={nextLabel ? `Show ${nextLabel.toLowerCase()} for ${label}` : `Filter to ${label}`} onClick={() => drillFilter(value)}
        className="max-w-full truncate rounded-sm text-left font-semibold text-brand-800 underline-offset-2 hover:underline focus-visible:outline-2 focus-visible:outline-offset-2 disabled:text-zinc-500">
        {label}
      </button>
    )
  }
  const drillExclude = (value) => {
    if (!canDrill) return
    setFilters((current) => excludeFilterValue(current, resultControls.groupBy, value, () => nextFilterId++))
    setFiltersOpen(true)
  }
  useEffect(() => setTableSearch(''), [resultControls.groupBy])

  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <Heading>Cost Explorer</Heading>
        <div className="mobile-actions w-full gap-2 sm:hidden">
          <ViewsMenu
            className="min-w-0 flex-1"
            buttonClassName="w-full gap-x-1! px-2! text-sm!"
            onSaveChart={access.can_edit ? saveChartDraft : null}
            views={savedViews}
            recent={recentViews}
            currentSearch={currentViewSearch}
            onLoad={loadSearchParams}
            onRename={(id, name) => {
              renameView(id, name)
              setSavedViews(loadViews())
            }}
            onDelete={(id) => setSavedViews(deleteView(id))}
            onClearRecent={() => setRecentViews(clearRecent())}
          />
          <div className="min-w-0 flex-1">
            <Button color="brand" className="w-full gap-x-1! px-2! text-sm!" disabled={!canSaveView || currentSaved} onClick={() => setSaveDialogOpen(true)}>
              <svg data-slot="icon" viewBox="0 0 20 20" aria-hidden="true"><path fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinejoin="round" d="M4 3h12v14l-6-4-6 4V3Z" /></svg>
              <span>{currentSaved ? 'Saved' : 'Save view'}</span>
            </Button>
          </div>
          <div className="min-w-0 flex-1">
            <Button outline className="w-full gap-x-1! px-2! text-sm!" disabled={!canSaveView || exportState === 'busy'} onClick={downloadCsv}>
              <svg data-slot="icon" viewBox="0 0 20 20" aria-hidden="true"><path fill="currentColor" d="M9.25 2.5h1.5v8.19l2.72-2.72 1.06 1.06L10 13.56 5.47 9.03l1.06-1.06 2.72 2.72V2.5ZM4 14h12v3H4v-3Z" /></svg>
              <span className="sm:hidden">{exportState === 'busy' ? 'Exporting…' : 'Export'}</span>
              <span className="hidden sm:inline">Export CSV</span>
            </Button>
          </div>
        </div>
        <div className="hidden flex-wrap items-center justify-end gap-2 sm:flex">
          {access.can_edit ? <Button outline disabled={!canSaveView} onClick={saveChartDraft}>Save chart draft</Button> : null}
          <ViewsMenu
            views={savedViews}
            recent={recentViews}
            currentSearch={currentViewSearch}
            onLoad={loadSearchParams}
            onRename={(id, name) => {
              renameView(id, name)
              setSavedViews(loadViews())
            }}
            onDelete={(id) => setSavedViews(deleteView(id))}
            onClearRecent={() => setRecentViews(clearRecent())}
          />
          <Button color="brand" disabled={!canSaveView || currentSaved} onClick={() => setSaveDialogOpen(true)}>
            <svg data-slot="icon" viewBox="0 0 20 20" aria-hidden="true"><path fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinejoin="round" d="M4 3h12v14l-6-4-6 4V3Z" /></svg>
            {currentSaved ? <>Saved</> : <>Save view</>}
          </Button>
          <Button outline disabled={!canSaveView || exportState === 'busy'} onClick={downloadCsv}>
            <svg data-slot="icon" viewBox="0 0 20 20" aria-hidden="true"><path fill="currentColor" d="M9.25 2.5h1.5v8.19l2.72-2.72 1.06 1.06L10 13.56 5.47 9.03l1.06-1.06 2.72 2.72V2.5ZM4 14h12v3H4v-3Z" /></svg>
            {exportState === 'busy' ? 'Exporting…' : 'Export CSV'}
          </Button>
        </div>
      </div>

      <RefreshBar refreshing={refreshing} />

      <div className="sr-only" role="status" aria-live="polite">
        {statusAnnouncement({ loading, refreshing, error, recovered, rows })}
      </div>


      <MobileConstraintSummary
        controls={controls}
        dimensionLabel={draftDimensionLabel}
        dimensions={dimensions}
        filters={filters}
        onEdit={() => openMobileEditor('controls')}
        onEditFilters={() => openMobileEditor('filters')}
        onRemoveFilter={(id) => setFilters((current) => current.filter((filter) => filter.id !== id))}
      />

      <section aria-label="Analysis controls" className="analysis-controls panel hidden px-4 pt-3 pb-2 sm:block">
        <div className="grid grid-cols-2 items-end gap-3 xl:grid-cols-[repeat(4,minmax(0,1fr))_auto]">
          <ControlSelect label="Period" value={controls.preset} onChange={(preset) => {
            if (!preset) { setOptionsOpen(true); return setControls((c) => ({ ...c, preset })) }
            const range = presetRange(preset)
            setControls((c) => ({ ...c, preset, start: range.start, end: range.end }))
          }}>
            <option value="">Custom dates</option>
            {Object.entries(PERIOD_LABELS).map(([value, label]) => <option key={value} value={value}>{label}</option>)}
          </ControlSelect>
          <ControlSelect label="Metric" value={controls.metric} onChange={(metric) => setControls((c) => ({ ...c, metric }))}>
            {metrics.map((m) => <option key={m} value={m}>{prettyCol(m)}</option>)}
          </ControlSelect>
          <DimensionCombobox label="Group by" dimensions={dimensions} value={controls.groupBy} onChange={(groupBy) => setControls((c) => ({ ...c, groupBy }))} loading={dimsLoading} error={dimsError} />
          {drillControl}
          <Button outline className="justify-self-start" aria-expanded={filtersOpen} aria-controls="desktop-filters" onClick={() => setFiltersOpen(!filtersOpen)}>
            <svg data-slot="icon" viewBox="0 0 20 20" aria-hidden="true"><path d="M2 4h16l-6 7v4l-4 2v-6L2 4Z" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinejoin="round" /></svg>
            Filters{activeFilterCount(filters) ? ` · ${activeFilterCount(filters)}` : ''}
          </Button>
        </div>
        <div className="mt-1.5 flex items-start justify-between gap-3">
          <details className="min-w-0 grow text-sm" open={optionsOpen} onToggle={(event) => setOptionsOpen(event.currentTarget.open)}>
            <summary className="group flex min-h-9 w-fit items-center gap-1.5 rounded font-medium text-zinc-600 hover:text-brand-800">
              <svg aria-hidden="true" viewBox="0 0 16 16" className="size-4 shrink-0 group-open:rotate-90"><path d="m6 4 4 4-4 4" stroke="currentColor" fill="none" strokeWidth="1.6" strokeLinecap="round" /></svg>
              Dates &amp; display options
            </summary>
            <div className="mt-2 grid gap-3 sm:grid-cols-2 2xl:grid-cols-4">
              <ControlInput label="Start date" type="date" value={controls.start} onChange={(start) => setControls((c) => ({ ...c, start, preset: '' }))} />
              <ControlInput label="End date (exclusive)" type="date" value={controls.end} onChange={(end) => setControls((c) => ({ ...c, end, preset: '' }))} />
              <ControlSelect label="Chart granularity" value={controls.granularity} onChange={(granularity) => setControls((c) => ({ ...c, granularity }))}>
                <option value="hourly">Hourly</option><option value="daily">Daily</option><option value="weekly">Weekly</option><option value="monthly">Monthly</option>
              </ControlSelect>
              <ControlSelect label="Rows per page" value={controls.limit} onChange={(limit) => setControls((c) => ({ ...c, limit }))}>
                <option value="20">20</option><option value="50">50</option><option value="100">100</option><option value="500">500</option>
              </ControlSelect>
            </div>
            <div className="mt-4 flex flex-wrap items-center gap-3 text-xs text-zinc-500">
              <span>Previous window: {previousWindow(controls)} · UTC, end excluded</span>
              <Button plain href={dimensionBuilderHref(controls.groupBy)}>Create dimension from this grouping</Button>
            </div>
          </details>
          <Button plain className="shrink-0 text-zinc-600!" onClick={resetView}>Reset view</Button>
        </div>
        {filtersOpen ? <div id="desktop-filters" className="mt-4"><FilterPanel dimensions={dimensions} filters={filters} setFilters={setFilters} dimsLoading={dimsLoading} dimsError={dimsError} /></div> : null}
        {!filtersOpen && activeFilterCount(filters) > 0 ? (
          <div role="group" aria-label="Active filters" className="mt-3 flex flex-wrap items-center gap-2">
            {filters.filter((f) => f?.dim && f.values?.length).map((filter) => {
              const chip = formatFilterChip(filter, dimensions)
              return (
                <span key={filter.id} className="inline-flex max-w-full items-center rounded-full bg-brand-50 text-xs font-medium text-brand-800 ring-1 ring-inset ring-brand-600/15">
                  <button type="button" title={chip.label} onClick={() => setFiltersOpen(true)} className="max-w-72 truncate rounded-full py-1.5 pl-2.5 hover:underline">{chip.label}</button>
                  <button type="button" aria-label={`Remove filter ${chip.label}`} onClick={() => setFilters((current) => current.filter((item) => item.id !== filter.id))} className="grid size-7 place-items-center rounded-full text-brand-700 hover:bg-brand-100 focus:outline-2 focus:outline-offset-1 focus:outline-brand-600">
                    <svg viewBox="0 0 20 20" className="size-3.5" aria-hidden="true"><path fill="currentColor" d="m5.75 4.69 4.25 4.25 4.25-4.25 1.06 1.06L11.06 10l4.25 4.25-1.06 1.06L10 11.06l-4.25 4.25-1.06-1.06L8.94 10 4.69 5.75l1.06-1.06Z" /></svg>
                  </button>
                </span>
              )
            })}
            {activeFilterCount(filters) > 1 ? <Button plain onClick={() => setFilters([])}>Clear filters</Button> : null}
          </div>
        ) : null}
      </section>

      <div className="panel overflow-hidden">
        {invalidDates ? <p role="alert" className="border border-amber-200 bg-amber-50 p-4 text-sm text-amber-900">Choose a start date before the exclusive end date. {appliedView ? 'The results below still show your last successful view.' : 'A valid date range is needed to load costs.'}</p> : null}
        {error ? <div role="alert" className="flex flex-wrap items-center justify-between gap-3 border border-amber-200 bg-amber-50 p-4 text-sm text-amber-900"><div><p className="font-semibold">{appliedView ? 'Couldn’t refresh — showing previous results' : 'We couldn’t load this view'}</p><p className="mt-1">{appliedView ? `Results still reflect ${prettyCol(resultControls.metric)} by ${dimensionLabel}, ${displayRange(resultControls)}.` : error}</p></div><div className="flex flex-wrap gap-2">
            {appliedView && pendingView && <Button outline onClick={() => {
              setControls(appliedView.controls)
              setFilters(appliedView.filters)
              setError('')
            }}>Restore previous view</Button>}
            <Button outline onClick={() => setRetry((value) => value + 1)}>Retry</Button>
          </div></div> : null}
        {exportError ? <p role="alert" className="bg-red-50 p-3 text-sm text-red-700">{exportError}</p> : null}
        {exportState === 'done' ? <p role="status" className="bg-brand-50 px-5 py-2 text-sm text-brand-800">CSV export downloaded.</p> : null}
        {busyView && appliedView ? <p role="status" className="px-5 pt-3 text-sm text-zinc-500">Updating view… Previous results remain below until the new view is ready.</p> : null}

        {appliedView && (busyView || error || invalidDates) ? (
          <p className="border-b border-amber-200 bg-amber-50 px-4 pb-3 text-sm font-semibold text-amber-950 wrap-anywhere">Results scope: {retainedScope}</p>
        ) : null}
        <Stats
          controls={resultControls}
          scope={scope}
          loading={loading && !appliedView}
          coverageNote={appliedView ? inputCoverageNote : ''}
          partial={inputCoverage?.some((item) => item.status === 'partial')}
          missing={inputCoverage?.some((item) => item.status === 'missing')}
          priorPartial={priorInputCoverage?.some((item) => ['partial', 'missing'].includes(item.status))}
        />
      </div>

      <div className="trend-grid">
        <CostChart
            descriptionId="results-table-description"
          rows={seriesRows}
          controls={resultControls}
          dimensionLabel={dimensionLabel}
          metricLabel={metricLabel}
          loading={loading && !appliedView}
          error={error}
          onReset={resetView}
          onRetry={() => setRetry((value) => value + 1)}
          chartType={chartType}
          onChartTypeChange={setChartType}
          onDrilldown={canDrill ? drillFilter : null}
        />

        {resultCompare ? <CostChanges rows={rows} controls={resultControls} dimensionLabel={dimensionLabel} onDetail={setDetail} /> : null}
      </div>

      <section className="panel overflow-hidden">
        <div className="flex flex-wrap items-center justify-between gap-3 border-b border-zinc-100 px-5 py-4">
          <div>
            <div className="flex flex-wrap items-center gap-2">
              <h2 className="text-[1.0625rem] font-semibold text-zinc-950">Cost breakdown</h2>
              <ResultCount matching={visibleRows.length} total={rows.length} />
            </div>
            <p id="results-table-description" className="text-sm text-zinc-500">
              {tableLayout === 'date'
                ? `${prettyCol(resultControls.granularity)} ${metricLabel.toLowerCase()}${dimensionLabel ? ` by ${dimensionLabel.toLowerCase()}` : ''} (UTC).`
                : `Total ${metricLabel.toLowerCase()} by ${dimensionLabel.toLowerCase()} for the entire selected period.`}
            </p>

            {tableLayout !== 'date' && comparisonCoverageNote ? <p id="comparison-coverage-note" className="mt-1 text-sm font-medium text-amber-700">{comparisonCoverageNote}</p> : null}
          </div>
          <div className="flex flex-wrap items-center gap-2">
            <div role="group" aria-label="Breakdown layout" className="inline-flex rounded-lg bg-zinc-100 p-0.5">
              {[['summary', 'Summary'], ['date', 'By date']].map(([value, label]) => (
                <button key={value} type="button" aria-pressed={tableLayout === value} onClick={() => setTableLayout(value)} className={`min-h-9 rounded-md px-2.5 text-xs font-medium focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-brand-700 ${tableLayout === value ? 'bg-surface text-zinc-950 shadow-sm' : 'text-zinc-600 hover:text-zinc-950'}`}>
                  {label}
                </button>
              ))}
            </div>
            {rows.length > 1 ? (
              <div className="w-full min-w-0 sm:w-48">
                <Input type="search" aria-label="Filter breakdown rows" placeholder="Search these rows…" value={tableSearch} onChange={(event) => setTableSearch(event.target.value)} />
              </div>
            ) : null}
            {tableLayout !== 'date' ? <ColumnChooser
              metric={resultControls.metric}
              columns={availableColumns}
              hiddenColumns={hiddenColumns}
              lockedColumns={[resultControls.groupBy, resultControls.metric]}
              onChange={setHiddenColumns}
            /> : null}
          </div>
        </div>
        {tableLayout === 'date' && (appliedView || !error) ? <DateBreakdownTable
          key={appliedView?.requestKey}
          rows={pageRows}
          seriesRows={seriesRows}
          groupBy={resultControls.groupBy}
          dimensionLabel={dimensionLabel}
          metric={resultControls.metric}
          renderGroup={renderGroup}
          granularity={resultControls.granularity}
          searching={Boolean(searchTerm)}
          loading={loading && !appliedView}
          limitReached={seriesRows.length >= EXPLORER_QUERY_LIMIT}
        /> : <ResultsTable
          rows={visibleRows}
          shown={pageRows}
          searching={Boolean(searchTerm)}
          totalMetric={searchTerm ? sumDecimals(visibleRows.map((row) => row[resultControls.metric])) : totalMetric}
          allMetric={totalMetric}
          controls={resultControls}
          compare={resultCompare}
          loading={loading}
          refreshing={refreshing}
          error={error}
          activeSort={activeSort}
          onSort={setTableSort}
          hiddenColumns={hiddenColumns}
          onDetail={setDetail}
          renderGroup={renderGroup}
          onExclude={canFilterGroup ? drillExclude : null}
          drillDisabled={!canDrill}
        />}
        {lastRowPage > 0 ? (
          <nav aria-label="Breakdown row pages" className="flex flex-wrap items-center justify-between gap-2 border-t border-zinc-100 px-5 py-3">
            <p aria-live="polite" className="text-xs text-zinc-600">Rows {rowOffset + 1}–{rowOffset + pageRows.length} of {visibleRows.length}</p>
            <div className="flex gap-1">
              <Button plain disabled={currentRowPage === 0} onClick={() => setRowPage(currentRowPage - 1)}>Previous rows</Button>
              <Button plain disabled={currentRowPage === lastRowPage} onClick={() => setRowPage(currentRowPage + 1)}>Next rows</Button>
            </div>
          </nav>
        ) : null}
        {rows.length >= EXPLORER_QUERY_LIMIT ? (
          <p role="note" className="border-t border-zinc-100 px-5 py-3 text-xs text-amber-800">The breakdown reached the {EXPLORER_QUERY_LIMIT.toLocaleString()}-row query limit. Narrow the date range or add filters to see more groups.</p>
        ) : null}
      </section>

      <DetailDialog row={detail} controls={resultControls} compare={resultCompare} onClose={() => setDetail(null)} />
      <SaveViewDialog
        open={saveDialogOpen}
        defaultName={describeSearchParams(currentViewSearch)}
        onClose={() => setSaveDialogOpen(false)}
        onSave={(name) => {
          saveView(name, currentViewSearch)
          setSavedViews(loadViews())
          setSaveDialogOpen(false)
        }}
      />
      <MobileViewEditor
        open={mobileEditorOpen}
        initialSection={mobileEditorSection}
        drillControl={drillControl}
        controls={controls}
        setControls={setControls}
        dimensions={dimensions}
        metrics={metrics}
        filters={filters}
        setFilters={setFilters}
        dimsLoading={dimsLoading}
        dimsError={dimsError}
        onReset={resetView}
        onClose={() => setMobileEditorOpen(false)}
      />
    </div>
  )
}

function ControlSelect({ label, value, onChange, children, className }) {
  return (
    <Field className={className}>
      <Label className="text-sm font-medium text-zinc-700">{label}</Label>
      <Select value={value} onChange={(e) => onChange(e.target.value)}>{children}</Select>
    </Field>
  )
}

function ControlInput({ label, value, onChange, className, ...props }) {
  return (
    <Field className={className}>
      <Label className="text-sm font-medium text-zinc-700">{label}</Label>
      <Input {...props} value={value} onChange={(e) => onChange(e.target.value)} />
    </Field>
  )
}

function MobileConstraintSummary({ controls, dimensionLabel, dimensions, filters, onEdit, onEditFilters, onRemoveFilter }) {
  const activeFilters = filters.filter((filter) => filter?.dim && filter.values?.length)
  const visibleFilters = activeFilters.slice(0, 3)
  const overflow = activeFilterCount(activeFilters) - visibleFilters.length
  const period = PERIOD_LABELS[controls.preset] || displayRange(controls)

  return (
    <section aria-label="Active view constraints" className="sticky top-2 z-20 sm:hidden">
      <div className="rounded-xl border border-zinc-200 bg-surface p-2.5 shadow-sm">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="min-w-0 basis-36 grow">
            <p className="wrap-anywhere text-sm font-semibold text-zinc-950">{prettyCol(controls.metric)} by {dimensionLabel}</p>
            <p className="text-xs text-zinc-600">{period}</p>
          </div>
          <Button outline onClick={onEdit} aria-label="Edit view controls">
            <svg data-slot="icon" viewBox="0 0 20 20" aria-hidden="true"><path fill="currentColor" d="M13.9 2.85 17.15 6.1l-9.4 9.4-4.1.85.85-4.1 9.4-9.4Zm0 2.1-8.02 8.02-.27 1.42 1.42-.27 8.02-8.02-1.15-1.15Z" /></svg>
            Edit
          </Button>
        </div>
        {activeFilters.length > 0 && <div className="mt-2.5 flex flex-wrap gap-2 pb-0.5" aria-label="Applied constraints">
          {visibleFilters.map((filter) => {
            const chip = formatFilterChip(filter, dimensions)
            return (
              <span key={filter.id} className="inline-flex shrink-0 items-center rounded-full bg-brand-50 text-xs font-medium text-brand-800 ring-1 ring-inset ring-brand-600/15">
                <span className="max-w-52 truncate py-1.5 pl-2.5">{chip.label}</span>
                <button type="button" aria-label={`Remove filter ${chip.label}`} onClick={() => onRemoveFilter(filter.id)} className="grid size-7 place-items-center rounded-full text-brand-600 hover:bg-brand-100 focus:outline-2 focus:outline-offset-1 focus:outline-brand-600">
                  <svg viewBox="0 0 20 20" className="size-3.5" aria-hidden="true"><path fill="currentColor" d="m5.75 4.69 4.25 4.25 4.25-4.25 1.06 1.06L11.06 10l4.25 4.25-1.06 1.06L10 11.06l-4.25 4.25-1.06-1.06L8.94 10 4.69 5.75l1.06-1.06Z" /></svg>
                </button>
              </span>
            )
          })}
          {overflow > 0 ? <button type="button" onClick={onEditFilters} className="max-w-full break-words rounded-full bg-zinc-100 px-2.5 py-1.5 text-xs font-semibold text-zinc-700 ring-1 ring-inset ring-zinc-500/10 hover:bg-zinc-200">+{overflow} more</button> : null}
        </div>}
      </div>
    </section>
  )
}

function MobileViewEditor({ open, initialSection, controls, setControls, dimensions, metrics, filters, setFilters, dimsLoading, dimsError, drillControl, onReset, onClose }) {
  const filtersSection = useRef(null)

  useEffect(() => {
    if (!open || initialSection !== 'filters') return
    requestAnimationFrame(() => filtersSection.current?.scrollIntoView({ block: 'start' }))
  }, [open, initialSection])

  return (
    <Dialog open={open} onClose={onClose} size="md" className="max-h-[85vh] overflow-hidden">
      <DialogTitle>Edit current view</DialogTitle>
      <DialogBody className="-mx-4 max-h-[calc(85vh-9rem)] space-y-6 overflow-y-auto px-4 pb-2">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <p className="text-sm text-zinc-600">Changes apply live.</p>
          <Button plain onClick={onReset}>Reset view</Button>
        </div>
        <div className="grid gap-4">
          <DimensionCombobox
            label="Group by"
            dimensions={dimensions}
            value={controls.groupBy}
            onChange={(groupBy) => setControls((current) => ({ ...current, groupBy }))}
            loading={dimsLoading}
            error={dimsError}
          />
          <Button outline href={dimensionBuilderHref(controls.groupBy)}>Create dimension from this grouping</Button>
          {drillControl}
          <ControlSelect label="Metric" value={controls.metric} onChange={(metric) => setControls((current) => ({ ...current, metric }))}>
            {metrics.map((metric) => <option key={metric} value={metric}>{prettyCol(metric)}</option>)}
          </ControlSelect>
          <ControlSelect label="Chart granularity" value={controls.granularity} onChange={(granularity) => setControls((current) => ({ ...current, granularity }))}>
            <option value="hourly">Hourly</option>
            <option value="daily">Daily</option>
            <option value="weekly">Weekly</option>
            <option value="monthly">Monthly</option>
          </ControlSelect>
          <ControlSelect label="Period" value={controls.preset} onChange={(preset) => {
            if (!preset) return setControls((current) => ({ ...current, preset }))
            const range = presetRange(preset)
            setControls((current) => ({ ...current, preset, start: range.start, end: range.end }))
          }}>
            <option value="">Custom dates</option>
            {Object.entries(PERIOD_LABELS).map(([value, label]) => <option key={value} value={value}>{label}</option>)}
          </ControlSelect>
          <div className="grid grid-cols-2 gap-3">
            <ControlInput label="Start" type="date" value={controls.start} onChange={(start) => setControls((current) => ({ ...current, start, preset: '' }))} />
            <ControlInput label="End (exclusive)" type="date" value={controls.end} onChange={(end) => setControls((current) => ({ ...current, end, preset: '' }))} />
          </div>
          <ControlSelect label="Rows per page" value={controls.limit} onChange={(limit) => setControls((current) => ({ ...current, limit }))}>
            <option value="20">20</option>
            <option value="50">50</option>
            <option value="100">100</option>
            <option value="500">500</option>
          </ControlSelect>
          <p className="text-xs leading-5 text-zinc-500">Previous window: {previousWindow(controls)} · end excluded</p>
        </div>
        <div ref={filtersSection} className="scroll-mt-4">
          <FilterPanel dimensions={dimensions} filters={filters} setFilters={setFilters} dimsLoading={dimsLoading} dimsError={dimsError} />
        </div>
      </DialogBody>
      <DialogActions>
        <Button color="brand" onClick={onClose}>Done</Button>
      </DialogActions>
    </Dialog>
  )
}

function SaveViewDialog({ open, defaultName, onClose, onSave }) {
  const [name, setName] = useState(defaultName)
  const [error, setError] = useState('')

  useEffect(() => {
    if (!open) return
    setName(defaultName)
    setError('')
  }, [open, defaultName])

  function submit(event) {
    event.preventDefault()
    try {
      onSave(name)
    } catch (saveError) {
      setError(saveError.message)
    }
  }

  return (
    <Dialog open={open} onClose={onClose} size="sm">
      <form onSubmit={submit}>
        <DialogTitle>Save this view</DialogTitle>
        <DialogBody className="space-y-3">
          <Text>Keep this exact analysis in this browser so you can return to it later.</Text>
          <Field>
            <Label>View name</Label>
            <Input autoFocus value={name} maxLength={80} onChange={(event) => setName(event.target.value)} aria-describedby={error ? 'save-view-error' : undefined} />
          </Field>
          {error ? <p id="save-view-error" role="alert" className="text-sm font-medium text-red-700">{error}</p> : null}
        </DialogBody>
        <DialogActions>
          <Button plain type="button" onClick={onClose}>Cancel</Button>
          <Button color="brand" type="submit">Save view</Button>
        </DialogActions>
      </form>
    </Dialog>
  )
}

function ViewsMenu({ views, recent, currentSearch, onSaveChart, onLoad, onRename, onDelete, onClearRecent, className = '', buttonClassName = '' }) {
  const [renaming, setRenaming] = useState(null)
  const [renameName, setRenameName] = useState('')
  const [renameError, setRenameError] = useState('')
  const [confirmDelete, setConfirmDelete] = useState(null)

  function beginRename(view) {
    setRenaming(view.id)
    setRenameName(view.name)
    setRenameError('')
    setConfirmDelete(null)
  }

  function submitRename(event, id) {
    event.preventDefault()
    try {
      onRename(id, renameName)
      setRenaming(null)
    } catch (error) {
      setRenameError(error.message)
    }
  }

  return (
    <Popover className={className}>
      <PopoverButton as={Button} outline className={buttonClassName} aria-label="My views">
        <svg data-slot="icon" viewBox="0 0 20 20" aria-hidden="true"><path fill="currentColor" d="M3 4h14v3H3V4Zm0 5h14v7H3V9Zm2 2v3h10v-3H5Z" /></svg>
        <span>My views</span>
        {views.length ? <span className="hidden rounded-full bg-zinc-100 px-1.5 text-xs tabular-nums text-zinc-600 sm:inline-flex">{views.length}</span> : null}
      </PopoverButton>
      <PopoverPanel as="section" aria-label="My views" anchor={{ to: 'bottom end', gap: 8, padding: 16 }} className="z-30 w-[min(24rem,calc(100vw-2rem))] overflow-y-auto rounded-2xl border border-zinc-200 bg-surface shadow-xl shadow-zinc-950/10">
        {({ close }) => <>
          <CopyViewLink search={currentSearch} />
          {onSaveChart && <div className="border-b border-zinc-100 px-4 py-3">
            <Button outline disabled={!currentSearch} onClick={() => { close(); onSaveChart() }}>Save chart draft</Button>
          </div>}
          <div className="border-b border-zinc-100 px-4 py-3">
            <h2 className="text-sm font-semibold text-zinc-950">Saved views</h2>
            <p className="text-xs text-zinc-500">Stored only in this browser.</p>
          </div>
          <div className="max-h-72 overflow-y-auto p-2">
            {views.length === 0 ? <p className="px-3 py-5 text-center text-sm text-zinc-500">No saved views yet.</p> : null}
            {views.map((view) => (
              <div key={view.id} className="rounded-xl p-2 hover:bg-zinc-50">
                {renaming === view.id ? (
                  <form className="space-y-2" onSubmit={(event) => submitRename(event, view.id)}>
                    <Input aria-label={`Rename ${view.name}`} autoFocus maxLength={80} value={renameName} onChange={(event) => setRenameName(event.target.value)} />
                    {renameError ? <p role="alert" className="text-xs font-medium text-red-700">{renameError}</p> : null}
                    <div className="flex justify-end gap-1">
                      <Button plain type="button" onClick={() => setRenaming(null)}>Cancel</Button>
                      <Button color="brand" type="submit">Rename</Button>
                    </div>
                  </form>
                ) : confirmDelete === view.id ? (
                  <div className="space-y-2">
                    <p className="text-sm text-zinc-700">Delete <span className="font-semibold">{view.name}</span>?</p>
                    <div className="flex justify-end gap-1">
                      <Button plain onClick={() => setConfirmDelete(null)}>Cancel</Button>
                      <Button color="red" onClick={() => { onDelete(view.id); setConfirmDelete(null) }}>Delete</Button>
                    </div>
                  </div>
                ) : (
                  <div className="flex items-center gap-2">
                    <button type="button" className="min-w-0 flex-1 rounded-lg px-2 py-1.5 text-left hover:bg-surface" onClick={() => { close(); onLoad(view.searchParams) }}>
                      <span className="block truncate text-sm font-medium text-zinc-900">{view.name}</span>
                      <span className="block truncate text-xs text-zinc-500">{describeSearchParams(view.searchParams)} · {relativeTime(view.updatedAt)}</span>
                    </button>
                    <Button plain aria-label={`Rename ${view.name}`} onClick={() => beginRename(view)}>
                      <svg data-slot="icon" viewBox="0 0 20 20" aria-hidden="true"><path fill="currentColor" d="m13.9 2.85 3.25 3.25-9.4 9.4-4.1.85.85-4.1 9.4-9.4Zm0 2.1-8.02 8.02-.27 1.42 1.42-.27 8.02-8.02-1.15-1.15Z" /></svg>
                    </Button>
                    <Button plain aria-label={`Delete ${view.name}`} onClick={() => { setConfirmDelete(view.id); setRenaming(null) }}>
                      <svg data-slot="icon" viewBox="0 0 20 20" aria-hidden="true"><path fill="currentColor" d="M7 3h6l1 2h3v1.5h-1L15.25 17H4.75L4 6.5H3V5h3l1-2Zm.75 2h4.5l-.25-.5H8l-.25.5ZM5.5 6.5l.65 9h7.7l.65-9h-9Z" /></svg>
                    </Button>
                  </div>
                )}
              </div>
            ))}
          </div>
          <div className="border-t border-zinc-100 bg-zinc-50/70">
            <div className="flex items-center justify-between px-4 py-2.5">
              <h2 className="text-sm font-medium text-zinc-700">Recent</h2>
              {recent.length ? <button type="button" className="text-xs font-medium text-zinc-500 hover:text-zinc-900" onClick={onClearRecent}>Clear recent</button> : null}
            </div>
            <div className="max-h-52 overflow-y-auto px-2 pb-2">
              {recent.length === 0 ? <p className="px-3 pb-3 text-sm text-zinc-500">No recent views.</p> : null}
              {recent.map((entry) => (
                <button key={entry.searchParams} type="button" className="block w-full rounded-lg px-3 py-2 text-left hover:bg-surface" onClick={() => { close(); onLoad(entry.searchParams) }}>
                  <span className="block truncate text-sm text-zinc-700">{describeSearchParams(entry.searchParams)}</span>
                  <span className="text-xs text-zinc-500">{relativeTime(entry.updatedAt)}</span>
                </button>
              ))}
            </div>
          </div>
        </>}
      </PopoverPanel>
    </Popover>
  )
}

function Stats({ controls, scope, loading, partial, missing, priorPartial, coverageNote }) {
  const trend = trendFor(scope, controls)
  const currency = metricCurrency(scope, controls.metric)
  const amount = scope?.[controls.metric]
  const previous = scope?.[`${controls.metric}_previous`]
  const delta = scope?.[`${controls.metric}_delta`]
  const warning = missing ? 'Missing values for this period'
    : partial ? 'Partial total · observed values only'
    : priorPartial ? 'Incomplete previous period'
    : 'Coverage information unavailable'
  const priorDates = comparisonWindow(controls.start, controls.end, comparisonFor(controls))
  const display = (value) => currency ? formatCost(value, currency) : fmtNum(value)

  return (
    <section aria-label="Cost overview">
      <div className="grid grid-cols-2 gap-y-4 px-4 py-4 sm:grid-cols-[1.15fr_1fr_1fr] sm:px-5 sm:py-5">
        <div className="col-span-2 min-w-0 sm:col-span-1 sm:pr-4">
          <h2 className="text-sm font-medium text-zinc-600">{prettyCol(controls.metric)}</h2>
          <strong className="my-1 block text-3xl/9 font-semibold tracking-[-.04em] text-zinc-950 tabular-nums wrap-anywhere sm:text-2xl/9 xl:text-[2rem]/9">
            {loading ? 'Loading…' : display(amount)}
          </strong>
          <p className="text-xs text-zinc-600">{displayRange(controls)} · UTC{scope?.count != null && <> · {fmtNum(scope.count)} {String(scope.count) === '1' ? 'record' : 'records'}</>}</p>
        </div>
        {priorDates && <>
          <div className="min-w-0 pr-3 sm:border-l sm:border-zinc-200 sm:px-4 xl:px-6">
            <h3 className="text-sm font-medium text-zinc-600">Previous period</h3>
            <p className="my-1 text-base font-semibold tracking-tight tabular-nums wrap-anywhere sm:text-lg/9 xl:text-2xl/9">{display(previous)}</p>
            <p className="text-xs text-zinc-600">{displayRange(priorDates)}</p>
          </div>
          <div className="min-w-0 border-l border-zinc-200 pl-3 sm:pl-4 xl:pl-6">
            <h3 className="text-sm font-medium text-zinc-600">Net change</h3>
            <p className="my-1 text-base font-semibold tracking-tight tabular-nums wrap-anywhere sm:text-lg/9 xl:text-2xl/9">{delta == null ? '—' : formatCostChange(delta, currency)}</p>
            {trend && <span className={`inline-flex items-center rounded-md px-1.5 py-0.5 text-xs font-semibold tabular-nums ${trend.neutral ? 'bg-zinc-100 text-zinc-700' : trend.good ? 'bg-emerald-50 text-emerald-800' : 'bg-rose-50 text-rose-800'}`}>{trend.label}</span>}
          </div>
        </>}
      </div>
      {coverageNote ? (
        <details className="border-t border-amber-200/70 bg-amber-50/80 px-4 text-xs text-amber-900 sm:px-5">
          <summary className="group flex flex-wrap items-center gap-x-2 gap-y-1 py-2.5">
            <svg className="size-4 shrink-0" aria-hidden="true" viewBox="0 0 20 20" stroke="currentColor" fill="none" strokeWidth="1.6"><circle cx="10" cy="10" r="8" /><path d="M10 5.5v6m0 2v1.2" /></svg>
            <span className="font-medium">{warning}</span>
            <span className="ml-auto flex items-center gap-1 font-semibold">Details
              <svg className="size-4 group-open:rotate-180" aria-hidden="true" viewBox="0 0 16 16"><path d="m4 6 4 4 4-4" stroke="currentColor" fill="none" strokeWidth="1.6" /></svg>
            </span>
          </summary>
          <p role="note" className="pb-3 leading-5">{coverageNote}.</p>
        </details>
      ) : null}
    </section>
  )
}

function FilterPanel({ dimensions, filters, setFilters, dimsLoading, dimsError }) {
  return (
    <section className="border-t border-zinc-200 py-3">
      <div className="mb-4 flex items-start justify-between gap-3">
        <div>
          <h2 className="font-semibold tracking-tight text-zinc-950">Filters</h2>
        </div>
        <Button outline onClick={() => setFilters((f) => [...f, { id: nextFilterId++, dim: dimensions[0]?.name || '', op: 'is', values: [] }])}>
          <svg data-slot="icon" viewBox="0 0 20 20" aria-hidden="true"><path fill="currentColor" d="M9.25 3h1.5v6.25H17v1.5h-6.25V17h-1.5v-6.25H3v-1.5h6.25V3Z" /></svg>
          Add filter
        </Button>
      </div>
      <div className="space-y-3">
        {filters.length === 0 ? (
          <div className="rounded-xl border border-dashed border-zinc-300 bg-zinc-50/70 px-4 py-5 text-center text-sm text-zinc-500">
            All cost data is included. Add a filter to focus the view.
          </div>
        ) : null}
        {filters.map((filter) => (
          <FilterRow
            key={filter.id}
            dimensions={dimensions}
            dimsLoading={dimsLoading}
            dimsError={dimsError}
            filter={filter}
            onChange={(patch) => setFilters((fs) => fs.map((f) => (f.id === filter.id ? { ...f, ...patch } : f)))}
            onRemove={() => setFilters((fs) => fs.filter((f) => f.id !== filter.id))}
          />
        ))}
      </div>
    </section>
  )
}

function FilterRow({ dimensions, dimsLoading, dimsError, filter, onChange, onRemove }) {
  return (
    <div className="grid gap-3 rounded-xl border border-zinc-200 bg-zinc-50/80 p-3 lg:grid-cols-[minmax(12rem,1fr)_8rem_minmax(12rem,1.2fr)_auto]">
      <DimensionCombobox
        ariaLabel="Filter dimension"
        dimensions={dimensions}
        value={filter.dim}
        onChange={(dim) => onChange({ dim, values: [] })}
        loading={dimsLoading}
        error={dimsError}
      />
      <Select aria-label="Filter operator" value={filter.op} onChange={(e) => onChange({ op: e.target.value })}>
        <option value="is">is</option>
        <option value="is_not">is not</option>
      </Select>
      <ValuePicker dim={filter.dim} values={filter.values} onChange={(values) => onChange({ values })} />
      <Button plain onClick={onRemove} aria-label="Remove filter">
        <svg data-slot="icon" viewBox="0 0 20 20" aria-hidden="true"><path fill="currentColor" d="m5.75 4.69 4.25 4.25 4.25-4.25 1.06 1.06L11.06 10l4.25 4.25-1.06 1.06L10 11.06l-4.25 4.25-1.06-1.06L8.94 10 4.69 5.75l1.06-1.06Z" /></svg>
      </Button>
    </div>
  )
}

const VALUE_LIMIT = 100

function ValuePicker({ dim, values, onChange }) {
  const trigger = useRef(null)
  const listboxId = useId()
  const root = useRef(null)
  const [open, setOpen] = useState(false)
  const [search, setSearch] = useState('')
  const [options, setOptions] = useState([])
  const [valueState, setValueState] = useState('loading')
  const [valueRetry, setValueRetry] = useState(0)
  const [activeIndex, setActiveIndex] = useState(0)

  useEffect(() => {
    let live = true
    setOptions([])
    setValueState('loading')
    loadDimValues(dim).then((vals) => {
      if (live) { setOptions(vals); setValueState('ready') }
    }).catch(() => { if (live) setValueState('error') })
    return () => {
      live = false
    }
  }, [dim, valueRetry])

  useEffect(() => {
    if (!open) return undefined
    const close = (event) => {
      if (root.current && !root.current.contains(event.target)) setOpen(false)
    }
    const closeOnEscape = (event) => {
      if (event.key !== 'Escape') return
      event.preventDefault()
      setOpen(false)
      trigger.current?.focus()
    }
    document.addEventListener('pointerdown', close)
    document.addEventListener('keydown', closeOnEscape)
    return () => {
      document.removeEventListener('pointerdown', close)
      document.removeEventListener('keydown', closeOnEscape)
    }
  }, [open])

  const filtered = options.filter((v) => !search || v.label.toLowerCase().includes(search.toLowerCase()))
  const trimmed = search.trim()
  const canAddCustom = Boolean(trimmed) && valueState !== 'loading' && !options.some((v) => v.value === trimmed) && !values.includes(trimmed)
  const label = values.length === 0 ? 'Select values…' : values.length <= 2 ? values.join(', ') : `${values.length} selected`
  const toggle = (value, checked) => onChange(checked ? [...values, value] : values.filter((v) => v !== value))
  const active = Math.min(activeIndex, Math.max(filtered.length - 1, 0))

  useEffect(() => setActiveIndex(0), [search, open])
  useEffect(() => {
    if (open) document.getElementById(`${listboxId}-${active}`)?.scrollIntoView({ block: 'nearest' })
  }, [open, active, listboxId])

  function addCustom() {
    onChange([...values, trimmed])
    setSearch('')
  }

  function onSearchKeyDown(event) {
    if (event.key === 'ArrowDown') {
      event.preventDefault()
      setActiveIndex(Math.max(0, Math.min(active + 1, filtered.length - 1)))
    } else if (event.key === 'ArrowUp') {
      event.preventDefault()
      setActiveIndex(Math.max(active - 1, 0))
    } else if (event.key === 'Enter') {
      event.preventDefault()
      const option = filtered[active]
      if (option) toggle(option.value, !values.includes(option.value))
      else if (canAddCustom) addCustom()
    }
  }

  return (
    <div ref={root} className="relative">
      <Button ref={trigger} outline className="w-full justify-start" aria-controls={open ? listboxId : undefined} aria-expanded={open} aria-haspopup="listbox" onClick={() => setOpen((v) => !v)}>{label}</Button>
      {open ? (
        <div className="absolute z-20 mt-2 w-full min-w-0 rounded-xl border border-zinc-200 bg-surface p-3 shadow-xl shadow-zinc-950/10">
          <Input
            autoFocus
            role="combobox"
            aria-expanded="true"
            aria-controls={listboxId}
            aria-label="Search filter values"
            aria-activedescendant={filtered[active] ? `${listboxId}-${active}` : undefined}
            type="text"
            placeholder="Search values…"
            value={search}
            onChange={(e) => setSearch(e.target.value)}
            onKeyDown={onSearchKeyDown}
          />
          {values.length > 0 || (filtered.length > 0 && filtered.length <= 20) ? (
            <div className="mt-2 flex items-center justify-between gap-2 text-xs">
              {filtered.length > 0 && filtered.length <= 20
                ? <button type="button" className="font-medium text-brand-700 hover:underline" onClick={() => onChange([...new Set([...values, ...filtered.map((v) => v.value)])])}>Select shown</button>
                : <span />}
              {values.length > 0 ? <button type="button" className="font-medium text-zinc-600 hover:underline" onClick={() => onChange([])}>Clear</button> : null}
            </div>
          ) : null}
          <div className="mt-2 max-h-64 space-y-1 overflow-y-auto" id={listboxId} role="listbox" aria-label="Filter values" aria-multiselectable="true">
            {valueState === 'error' ? <div role="alert" className="p-2 text-sm text-red-700">Couldn’t load filter values.<Button plain onClick={() => setValueRetry((value) => value + 1)}>Retry values</Button></div> : valueState === 'loading' ? <p role="status" className="p-3 text-sm text-zinc-500">Loading values…</p> : filtered.length === 0 && !canAddCustom ? <div className="p-3 text-center text-sm text-zinc-500">No matching values</div> : null}
            {filtered.map((v, index) => {
              const selected = values.includes(v.value)
              return (
                <button key={v.value} id={`${listboxId}-${index}`} type="button" role="option" aria-selected={selected} data-active={index === active} onClick={() => toggle(v.value, !selected)} className="flex w-full items-center gap-3 rounded-lg px-3 py-2 text-left text-sm hover:bg-zinc-100 data-[active=true]:bg-zinc-100">
                  <span aria-hidden="true" className={`grid size-4 shrink-0 place-items-center rounded border ${selected ? 'border-brand-700 bg-action text-on-action' : 'border-zinc-300 bg-surface'}`}>
                    {selected ? <svg viewBox="0 0 14 14" className="size-3" fill="none"><path d="M3 8l3 3 5-7" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" /></svg> : null}
                  </span>
                  <span className="min-w-0 flex-1 truncate">{v.label}</span>
                </button>
              )
            })}
          </div>
          {canAddCustom ? <Button plain className="mt-2 w-full justify-start" onClick={addCustom}>Add “{trimmed}”</Button> : null}
          {options.length >= VALUE_LIMIT ? <p className="mt-2 text-xs text-zinc-500">Showing the first {VALUE_LIMIT} values — type any exact value to add it.</p> : null}
        </div>
      ) : null}
    </div>
  )
}

function ResultCount({ matching, total }) {
  if (!total) return null
  if (matching !== total) return <Badge color="zinc">{matching} of {total} rows</Badge>
  return <Badge color="zinc">{total} row{total === 1 ? '' : 's'}</Badge>
}

function ColumnChooser({ metric, columns, hiddenColumns, lockedColumns, onChange }) {
  const [open, setOpen] = useState(false)
  const root = useRef(null)
  const locked = new Set(lockedColumns)

  useEffect(() => {
    if (!open) return undefined
    const close = (event) => {
      if (!root.current?.contains(event.target)) setOpen(false)
    }
    const closeOnEscape = (event) => {
      if (event.key !== 'Escape') return
      setOpen(false)
      root.current?.querySelector('button')?.focus()
    }
    document.addEventListener('pointerdown', close)
    document.addEventListener('keydown', closeOnEscape)
    return () => {
      document.removeEventListener('pointerdown', close)
      document.removeEventListener('keydown', closeOnEscape)
    }
  }, [open])

  if (!columns.length) return null
  const toggle = (column, visible) => {
    if (locked.has(column)) return
    const next = new Set(hiddenColumns)
    if (visible) next.delete(column)
    else next.add(column)
    onChange(next)
  }

  return (
    <div ref={root} className="relative">
      <Button outline aria-expanded={open} aria-haspopup="menu" onClick={() => setOpen((value) => !value)}>
        Columns
        <svg data-slot="icon" viewBox="0 0 20 20" aria-hidden="true"><path fill="currentColor" d="M3 4h14v2H3V4Zm0 5h14v2H3V9Zm0 5h14v2H3v-2Z" /></svg>
      </Button>
      {open ? (
        <div className="absolute right-0 z-30 mt-2 w-[min(22rem,calc(100vw-2rem))] rounded-xl border border-zinc-200 bg-surface p-3 shadow-xl shadow-zinc-950/10" role="menu" aria-label="Visible result columns">
          <div className="space-y-1">
            {columns.map((column) => {
              const isLocked = locked.has(column)
              const checked = isLocked || !hiddenColumns.has(column)
              return (
                <label key={column} className={`flex items-center gap-3 rounded-lg px-2 py-2 text-sm ${isLocked ? 'text-zinc-500' : 'cursor-pointer text-zinc-700 hover:bg-zinc-50'}`}>
                  <Checkbox aria-label={resultColumnLabel(column, metric)} checked={checked} disabled={isLocked} onChange={(visible) => toggle(column, visible)} />
                  <span className="flex-1">{resultColumnLabel(column, metric)}</span>
                  {isLocked ? <span className="text-xs">Always shown</span> : null}
                </label>
              )
            })}
          </div>
          <Button plain className="mt-2 w-full justify-center border-t border-zinc-100 pt-3" onClick={() => onChange(new Set(defaultHiddenColumns()))}>Reset to defaults</Button>
        </div>
      ) : null}
    </div>
  )
}

/// Thin top progress bar shown while a refresh is in flight over existing data.
/// Non-blocking: data stays visible; this only signals "updating".
function RefreshBar({ refreshing }) {
  if (!refreshing) return null
  return (
    <div className="fixed inset-x-0 top-0 z-50 h-0.5 overflow-hidden" role="status" aria-hidden="true">
      <div className="h-full w-1/3 animate-[refreshbar_1.1s_ease-in-out_infinite] rounded-r-full bg-brand-600" />
    </div>
  )
}

/// Screen-reader announcement for every query lifecycle state.
function statusAnnouncement({ loading, refreshing, error, recovered, rows }) {
  if (loading) return 'Loading cost results'
  if (refreshing) return 'Refreshing cost results'
  if (error) return rows.length > 0 ? 'Refresh failed — showing previous results' : `Cost results unavailable: ${error}`
  if (recovered) return 'Cost results updated'
  return `${rows.length} cost result rows loaded`
}

function resultColumnLabel(column, metric) {
  if (column === `${metric}_previous`) return 'Previous'
  if (column === `${metric}_delta`) return 'Change'
  if (column === `${metric}_delta_pct`) return 'Change %'
  return prettyCol(column)
}

function ResultsTable({ rows, shown, searching, totalMetric, allMetric, controls, compare, loading, refreshing, error, activeSort, onSort, hiddenColumns, onDetail, renderGroup, onExclude, drillDisabled }) {
  // Full spinner only when there is no prior data to show (initial mount / hard reset).
  if (loading && rows.length === 0) return (
    <div className="grid min-h-40 place-items-center p-8 text-center" role="status">
      <div>
        <span className="mx-auto block size-6 animate-spin rounded-full border-2 border-brand-600 border-r-transparent" aria-hidden="true" />
        <span className="mt-3 block text-sm font-medium text-zinc-600">Updating results…</span>
      </div>
    </div>
  )
  // Hard error with no prior data: show the full error card (no recovery data available).
  if (error && rows.length === 0) return (
    <div className="grid min-h-40 place-items-center p-8 text-center" role="status">
      <div className="max-w-md">
        <span className="mx-auto grid size-10 place-items-center rounded-full bg-red-50 text-red-700" aria-hidden="true">!</span>
        <p className="mt-3 font-medium text-zinc-950">We couldn’t load this cost view</p>
        <p className="mt-1 text-sm text-zinc-500">{error}. Check the data service status and try again.</p>
      </div>
    </div>
  )
  if (!rows?.length) return <div className="grid min-h-40 place-items-center p-8 text-center text-sm text-zinc-500" role="status">{searching ? 'No rows match your search.' : 'No costs match this view yet.'}</div>

  const available = resultColumns(rows, controls.metric, compare)
  const locked = [controls.groupBy, controls.metric]
  const cols = visibleResultColumns(available, hiddenColumns, locked)
  // Shares and totals only make sense when every row uses one currency.
  const singleCurrency = new Set(rows.map((row) => metricCurrency(row, controls.metric))).size <= 1
  const canExclude = (row) => Boolean(onExclude && controls.groupBy && row[controls.groupBy] !== null && row[controls.groupBy] !== undefined && row[controls.groupBy] !== '')

  return (
    <div className="relative">
      {refreshing ? (
        <div className="pointer-events-none absolute inset-0 z-10 grid place-items-center bg-surface/40 backdrop-blur-[1px]" aria-hidden="true">
          <span className="block size-6 animate-spin rounded-full border-2 border-brand-600 border-r-transparent" />
        </div>
      ) : null}
      {error ? (
        <div className="flex items-center gap-2 border-b border-amber-200 bg-amber-50 px-4 py-2 text-sm text-amber-800" role="status">
          <span aria-hidden="true">⚠</span>
          <span>{error}.</span>
        </div>
      ) : null}
      <ul className="divide-y divide-zinc-100 sm:hidden" aria-label="Cost breakdown results">
        {shown.map((row, i) => (
          <MobileResultCard
            key={i}
            row={row}
            index={i}
            controls={controls}
            compare={compare}
            share={singleCurrency ? shareLabel(row[controls.metric], allMetric) : null}
            visibleColumns={cols}
            onDetail={onDetail}
            renderGroup={renderGroup}
            onExclude={canExclude(row) ? () => onExclude(String(row[controls.groupBy])) : null}
            drillDisabled={drillDisabled}
          />
        ))}
      </ul>
      <div className="hidden sm:block">
      <Table bleed dense className="max-h-[70vh] overflow-auto" aria-describedby="results-table-description">
      <TableHead>
        <TableRow>
          {cols.map((column) => {
            const active = activeSort.column === column
            const direction = active ? activeSort.direction : null
            return (
              <Fragment key={column}>
                <TableHeader
                  aria-sort={active ? (direction === 'asc' ? 'ascending' : 'descending') : 'none'}
                  className={`sticky top-0 z-10 bg-zinc-50 text-zinc-600 ${isNumCol(column, controls.metric) ? 'text-right' : ''}`}
                >
                  <button
                    type="button"
                    className={`inline-flex w-full items-center gap-1 rounded-md py-1 font-medium hover:text-zinc-950 focus:outline-2 focus:outline-offset-2 focus:outline-brand-500 ${isNumCol(column, controls.metric) ? 'justify-end' : 'justify-start'}`}
                    onClick={() => onSort(nextSort(activeSort, column, column === controls.groupBy))}
                  >
                    {resultColumnLabel(column, controls.metric)}
                    <span aria-hidden="true" className={active ? 'text-brand-700' : 'text-zinc-500'}>{active ? (direction === 'asc' ? '▲' : '▼') : '↕'}</span>
                  </button>
                </TableHeader>
                {column === controls.metric && singleCurrency ? <TableHeader className="sticky top-0 z-10 bg-zinc-50 text-zinc-600 text-right">Share</TableHeader> : null}
              </Fragment>
            )
          })}
          <TableHeader className="sticky top-0 z-10 bg-zinc-50 text-zinc-600"><span className="sr-only">Actions</span></TableHeader>
        </TableRow>
      </TableHead>
      <TableBody>
        {shown.map((row, i) => (
          <TableRow key={i} className="transition-colors hover:bg-brand-50/50">
            {cols.map((c) => (
              <Fragment key={c}>
                <ResultCell renderGroup={renderGroup} row={row} col={c} controls={controls} compare={compare} share={c === controls.metric && singleCurrency ? shareLabel(row[c], allMetric) : null} />
                {c === controls.metric && singleCurrency ? <TableCell className="text-right tabular-nums text-zinc-500">{shareLabel(row[c], allMetric) ?? '—'}</TableCell> : null}
              </Fragment>
            ))}
            <TableCell className="text-right">
              {canExclude(row) ? <Button plain disabled={drillDisabled} aria-label={`Exclude ${rowLabel(row, controls.groupBy)}`} title="Hide this value" onClick={() => onExclude(String(row[controls.groupBy]))}>Exclude</Button> : null}
              <Button plain aria-label={`View details for ${rowLabel(row, controls.groupBy)}`} onClick={() => onDetail(row)}>
                View
                <svg data-slot="icon" viewBox="0 0 20 20" aria-hidden="true"><path fill="currentColor" d="m7.22 4.72 1.06-1.06L14.62 10l-6.34 6.34-1.06-1.06L12.5 10 7.22 4.72Z" /></svg>
              </Button>
            </TableCell>
          </TableRow>
        ))}
      </TableBody>
      {controls.groupBy && rows.length > 1 && singleCurrency ? (
        <tfoot>
          <TableRow>
            {cols.map((c) => (
              <Fragment key={c}>
                <TableCell className={`font-semibold ${isNumCol(c, controls.metric) ? 'text-right tabular-nums' : ''}`}>
                  {c === controls.groupBy ? (searching ? 'Total (matching rows)' : 'Total') : c === controls.metric ? formatCost(totalMetric, metricCurrency(rows[0], c)) : null}
                </TableCell>
                {c === controls.metric ? <TableCell className="text-right font-semibold tabular-nums">{shareLabel(totalMetric, allMetric) ?? ''}</TableCell> : null}
              </Fragment>
            ))}
            <TableCell />
          </TableRow>
        </tfoot>
      ) : null}
      </Table>
      </div>
    </div>
  )
}

function ShareBar({ share }) {
  // Credits can put an individual group above 100% of the net total.
  if (!share || compareDecimals(share.slice(0, -1), '100') > 0) return null
  return (
    <div className="mt-1.5 h-1 rounded-full bg-zinc-200/70" aria-hidden="true">
      <div className="h-full rounded-full bg-brand-600" style={{ width: share }} />
    </div>
  )
}

function shareLabel(value, total) {
  if (value === null || value === undefined || value === '' || total === null || total === undefined) return null
  if (compareDecimals(total, '0') <= 0 || compareDecimals(value, '0') < 0) return null
  const share = percentageDecimal(value, total, 4)
  return share === null ? null : `${roundDecimal(share, 1)}%`
}

const MOBILE_DELTA_TONE = {
  positive: 'bg-red-50 text-red-700 ring-red-600/15',
  negative: 'bg-emerald-50 text-emerald-700 ring-emerald-600/15',
  neutral: 'bg-zinc-100 text-zinc-600 ring-zinc-500/10',
}

function MobileResultCard({ row, index, controls, compare, share, visibleColumns, onDetail, renderGroup, onExclude, drillDisabled }) {
  const metric = controls.metric
  const summary = mobileComparisonFor(row, metric)
  const label = rowLabel(row, controls.groupBy)
  const titleId = `mobile-result-${index}`


  return (
    <li className="min-w-0 px-4 py-4">
      <article aria-labelledby={titleId}>
        <div className="flex min-w-0 items-start justify-between gap-3">
          <h3 id={titleId} title={label} className="min-w-0 truncate font-semibold text-zinc-950">{renderGroup(row[controls.groupBy], label)}</h3>
          {row.period && visibleColumns.includes('period') ? <Badge color="zinc" className="shrink-0">{fmtPeriod(row.period, controls.granularity)}</Badge> : null}
        </div>

        <div className="mt-3 rounded-xl bg-zinc-50 p-3 ring-1 ring-zinc-950/5">
          <div className="flex items-baseline justify-between gap-3">
            <span className="text-sm font-medium text-zinc-700">Current</span>
            <span className="min-w-0 text-right text-lg font-semibold tabular-nums text-zinc-950 wrap-anywhere">{formatCost(summary.current, metricCurrency(row, metric))}</span>
          </div>
          <ShareBar share={share} />
          {share ? <p className="mt-1.5 text-right text-xs tabular-nums text-zinc-500">{share} of total</p> : null}

          {compare && visibleColumns.some((column) => [`${metric}_previous`, `${metric}_delta`, `${metric}_delta_pct`].includes(column)) ? (
            <div className="mt-3 grid gap-2 border-t border-zinc-200/80 pt-3">
              <dl className="grid grid-cols-[auto_minmax(0,1fr)] items-baseline gap-x-3 gap-y-1 text-sm wrap-anywhere">
                {visibleColumns.includes(`${metric}_previous`) ? <><dt className="text-zinc-500">Previous</dt><dd className="text-right font-medium tabular-nums text-zinc-700">{formatCost(summary.previous, metricCurrency(row, metric))}</dd></> : null}
                {visibleColumns.includes(`${metric}_delta`) ? <><dt className="text-zinc-500">Change</dt><dd className="text-right font-medium tabular-nums text-zinc-950">{formatCostChange(summary.delta, metricCurrency(row, metric))}</dd></> : null}
              </dl>
              {visibleColumns.includes(`${metric}_delta_pct`) ? <span className={`justify-self-end rounded-full px-2.5 py-1 text-xs font-semibold ring-1 ring-inset ${MOBILE_DELTA_TONE[summary.tone]}`}>
                {summary.percentLabel}
              </span> : null}
            </div>
          ) : null}
        </div>

        <div className="mt-2 flex flex-wrap justify-end gap-1">
          {onExclude ? <Button plain disabled={drillDisabled} aria-label={`Exclude ${label}`} onClick={onExclude}>Exclude</Button> : null}
          <Button plain aria-label={`View details for ${label}`} onClick={() => onDetail(row)}>
            View details
            <svg data-slot="icon" viewBox="0 0 20 20" aria-hidden="true"><path fill="currentColor" d="m7.22 4.72 1.06-1.06L14.62 10l-6.34 6.34-1.06-1.06L12.5 10 7.22 4.72Z" /></svg>
          </Button>
        </div>
      </article>
    </li>
  )
}

function rowLabel(row, dimension) {
  const value = dimension ? row[dimension] : null
  return value === null || value === undefined || value === '' ? 'cost row' : String(value)
}

function ResultCell({ row, col, controls, compare, share, renderGroup }) {
  const metric = controls.metric
  const value = row[col]
  const numeric = isNumCol(col, metric)

  if (col === controls.groupBy) {
    return <TableCell className="max-w-72">{renderGroup(value, value ?? '—')}</TableCell>
  }
  if (col === metric) {

    return (
      <TableCell className="min-w-40 text-right font-medium tabular-nums">
        <div>{formatCost(value, metricCurrency(row, col))}</div>
        <ShareBar share={share} />
      </TableCell>
    )
  }

  if (compare && col === `${metric}_delta_pct`) {
    if (value === null || value === undefined) return <TableCell className="text-right text-zinc-500">—</TableCell>
    const direction = compareDecimals(value, '0')
    const positive = direction > 0
    return <TableCell className={`text-right font-medium tabular-nums ${direction === 0 || !metric.includes('cost') ? 'text-zinc-600' : positive ? 'text-red-700' : 'text-emerald-700'}`}>{positive ? '+' : ''}{roundDecimal(value, 2)}%</TableCell>
  }

  if (compare && (col.endsWith('_previous') || col.endsWith('_delta'))) {
    const format = col.endsWith('_delta') && value != null ? formatCostChange : formatCost
    return <TableCell className="text-right text-zinc-600 tabular-nums">{format(value, metricCurrency(row, col))}</TableCell>
  }

  if (col === 'period') {
    return <TableCell><Badge color="zinc">{fmtPeriod(value, controls.granularity)}</Badge></TableCell>
  }

  if (numeric) return <TableCell className="text-right tabular-nums">{formatCost(value, metricCurrency(row, col))}</TableCell>
  return <TableCell><span className="inline-flex max-w-72 truncate rounded-md bg-zinc-100 px-2 py-1 font-medium text-zinc-700">{value ?? '—'}</span></TableCell>
}
