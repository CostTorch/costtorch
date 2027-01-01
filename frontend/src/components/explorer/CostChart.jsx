import { useDarkMode } from '../../lib/appearance.mjs'
import { Button } from '../ui/Controls.jsx'
import Chart from 'chart.js/auto'
import { useEffect, useEffectEvent, useLayoutEffect, useRef, useState } from 'react'

import { buildLegendItems, pivotExactSeries, shouldCollapseLegend, toPercentDatasets } from '../../lib/chart.mjs'
import { decimalToNumber } from '../../lib/decimal.mjs'
import { fmtCompact, formatCost, metricCurrency, prettyCol } from '../../lib/format.mjs'
import { buildIndex, periodBuckets, periodKey } from '../../lib/time.mjs'

// The order is shared by all chart modes. Last swatch is reserved for Other.
const LIGHT = ['#315fc4', '#008275', '#b16b08', '#8455ba', '#107aa8', '#c44d68', '#475b87', '#777516', '#758395']
const DARK = ['#82aaff', '#49d6be', '#f0b458', '#be99fa', '#55bfea', '#fa8ca2', '#aabce3', '#d3d670', '#899bb6']

const FONT = "'Inter Variable', system-ui, sans-serif"
const FOCUS_RING = 'focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-brand-700'

const CHART_MODES = [
  ['stacked', 'Stacked'],
  ['line', 'Line'],
  ['percent', '100%'],
]

function useMediaQuery(query) {
  const [matches, setMatches] = useState(() => window.matchMedia(query).matches)
  useEffect(() => {
    const media = window.matchMedia(query)
    const update = () => setMatches(media.matches)
    media.addEventListener('change', update)
    return () => media.removeEventListener('change', update)
  }, [query])
  return matches
}

export function CostChart({ descriptionId, rows, controls, dimensionLabel, metricLabel, onDrilldown, loading, error, onReset, onRetry, chartType = 'stacked', onChartTypeChange }) {
  const dark = useDarkMode()
  const canvas = useRef(null)
  const chartRef = useRef(null)
  // Chart.js owns the listeners. Read the latest drill target without resetting
  // the plotted data and legend visibility on every parent render.
  const drillRef = useRef(onDrilldown)
  useLayoutEffect(() => { drillRef.current = onDrilldown }, [onDrilldown])
  const reducedMotion = useMediaQuery('(prefers-reduced-motion: reduce)')
  const [legendItems, setLegendItems] = useState(null)
  const [hiddenDatasets, setHiddenDatasets] = useState(() => new Set())
  // Chart.js caches shared drawing options. Recreate the canvas on a palette
  // change, carrying visibility across only for the same analysis.
  const view = useRef(null)
  const currentHidden = useEffectEvent(() => hiddenDatasets)
  const dim = controls.groupBy
  const currency = metricCurrency(rows[0], controls.metric)
  const canSwitchMode = Boolean(onChartTypeChange && dim && rows.length > 0 && Object.hasOwn(rows[0], 'period'))

  useEffect(() => {
    if (!canvas.current || !controls.start || !controls.end) {
      setLegendItems(null)
      return
    }
    const prior = view.current
    const sameView = prior?.rows === rows && prior.controls === controls && prior.chartType === chartType
    view.current = { rows, controls, chartType }
    const hidden = sameView ? currentHidden() : new Set()
    const chart = renderChart(canvas.current, rows, controls, drillRef, { chartType, currency, reducedMotion, dark, hidden })
    chartRef.current = chart
    if (!sameView) setHiddenDatasets(hidden)
    setLegendItems(buildLegendItems(chart.data.datasets))
    return () => {
      chartRef.current = null
      chart.destroy()
    }
  }, [rows, controls, chartType, currency, reducedMotion, dark])

  function toggleDataset(index) {
    const chart = chartRef.current
    if (!chart) return
    const visible = chart.isDatasetVisible(index)
    chart.setDatasetVisibility(index, !visible)
    chart.update()
    setHiddenDatasets((current) => {
      const next = new Set(current)
      if (visible) next.add(index)
      else next.delete(index)
      return next
    })
  }

  function showAllDatasets() {
    const chart = chartRef.current
    if (!chart) return
    for (const index of hiddenDatasets) chart.setDatasetVisibility(index, true)
    chart.update()
    setHiddenDatasets(new Set())
  }

  return (
    <section className="panel flex h-full min-w-0 flex-col px-4 pt-4 pb-3.5 sm:px-5" style={{ fontFamily: FONT }}>
      <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-2.5">
        <div className="min-w-0">
          <h2 className="text-[1.0625rem]/6 font-semibold tracking-[-0.025em] text-zinc-950 [overflow-wrap:anywhere]">{metricLabel}{dim ? ` by ${dimensionLabel}` : ''}</h2>
          <p className="mt-0.5 text-xs/4.5 text-zinc-500">
            {controls.granularity} trend{currency ? ` · ${currency}` : ''}
          </p>
        </div>
        {canSwitchMode ? (
          <div role="group" aria-label="Chart display mode" className="inline-flex max-w-full flex-wrap rounded-lg bg-zinc-100 p-[3px] ring-1 ring-zinc-200/70 ring-inset">
            {CHART_MODES.map(([mode, label]) => (
              <button
                key={mode}
                type="button"
                aria-pressed={chartType === mode}
                onClick={() => onChartTypeChange(mode)}
                className={`inline-flex min-h-8 cursor-pointer items-center justify-center gap-1.5 rounded-md px-2.5 text-xs font-medium motion-safe:transition-colors sm:min-h-7 ${FOCUS_RING} ${chartType === mode ? 'bg-surface text-brand-800 shadow-sm ring-1 ring-zinc-900/5' : 'text-zinc-600 hover:text-zinc-950'}`}
              >
                <svg aria-hidden="true" viewBox="0 0 16 16" className="size-3.5" fill="none" stroke="currentColor" strokeLinecap="round" strokeWidth="1.8">
                  {mode === 'line' ? <path d="m1.5 12 4-5 4 2 5-6" /> : (
                    <path strokeWidth="3" strokeLinecap="butt" d={mode === 'stacked' ? 'M3 14V9m0-1.5V5M8 14V7m0-1.5V2M13 14v-4m0-1.5V4' : 'M3 14V9m0-1.5V2M8 14V6m0-1.5V2M13 14v-3m0-1.5V2'} />
                  )}
                </svg>
                {label}
              </button>
            ))}
          </div>
        ) : null}
      </div>
      {legendItems ? <ChartLegend items={legendItems} hiddenDatasets={hiddenDatasets} onToggle={toggleDataset} onShowAll={showAllDatasets} /> : null}
      <div className="relative mt-2 min-h-[234px] min-w-0 flex-1">
        {rows.length === 0 ? (
          <div className="absolute inset-0 grid place-items-center rounded-xl border border-dashed border-zinc-200 bg-zinc-50/70 text-center">
            <div>
              <svg className="mx-auto size-8 text-zinc-300" viewBox="0 0 20 20" aria-hidden="true"><path fill="currentColor" d="M3 15.5h14V17H3v-1.5Zm1-2 3.4-4 3 2.5L15 6l1.2.9-5.6 7.3-3-2.5-2.5 2.9L4 13.5Z" /></svg>
              <p className="mt-3 text-sm font-medium text-zinc-700">{loading ? 'Loading your cost view…' : error ? 'Chart unavailable' : 'No costs match this view'}</p>
              <p className="mt-1 text-xs text-zinc-500">{loading ? 'Retrieving cost data and coverage.' : error ? 'Retry when the data service is available.' : 'Try a wider date range or remove filters.'}</p>
              {!loading ? <Button outline className="mt-4" onClick={error ? onRetry : onReset}>{error ? 'Retry query' : 'Reset view'}</Button> : null}
            </div>
          </div>
        ) : (
          <canvas
            ref={canvas}
            className="absolute inset-0"
            role="img"
            aria-label={`${metricLabel} cost chart${dim ? ` grouped by ${dimensionLabel}` : ''}`}
            aria-describedby={descriptionId}
          />
        )}
      </div>
    </section>
  )
}

function ChartLegend({ items, hiddenDatasets, onToggle, onShowAll }) {
  const [expanded, setExpanded] = useState(false)
  const isMobile = useMediaQuery('(max-width: 639px)')
  const collapsible = shouldCollapseLegend(items.length, isMobile)
  const previewCount = isMobile ? 2 : 4
  const visible = collapsible && !expanded ? items.slice(0, previewCount) : items

  useEffect(() => setExpanded(false), [items.length])

  return (
    <div role="group" aria-label="Chart series legend" className="-mx-1.5 mt-2 flex min-w-0 flex-wrap items-center gap-x-2 gap-y-0.5 text-xs/4.5">
      {visible.map((item) => {
        const active = !hiddenDatasets.has(item.index)
        const label = item.name || 'No value'
        return (
          <button
            key={item.index}
            type="button"
            aria-label={`${active ? 'Hide' : 'Show'} ${label}`}
            aria-pressed={active}
            title={label}
            onClick={() => onToggle(item.index)}
            className={`inline-flex min-h-8 max-w-full cursor-pointer items-center gap-2 rounded-md px-1.5 py-1 text-left font-medium hover:bg-zinc-100 motion-safe:transition-colors sm:min-h-7 ${FOCUS_RING} ${active ? 'text-zinc-700' : 'text-zinc-500 line-through'}`}
          >
            <span
              aria-hidden="true"
              className="size-2.5 shrink-0 rounded-[3px] border ring-1 ring-zinc-950/10 ring-inset"
              style={{ borderColor: item.color, backgroundColor: active ? item.color : 'transparent' }}
            />
            <span className="min-w-0 [overflow-wrap:anywhere]">{label}</span>
          </button>
        )
      })}
      {collapsible ? (
        <button
          type="button"
          aria-expanded={expanded}
          aria-label={expanded ? 'Show fewer cost series' : `Show ${items.length - previewCount} more cost series`}
          onClick={() => setExpanded((value) => !value)}
          className={`min-h-8 cursor-pointer rounded-md px-1.5 font-medium text-brand-800 hover:bg-brand-50 sm:min-h-7 ${FOCUS_RING}`}
        >
          {expanded ? 'Show fewer' : `+${items.length - previewCount} more`}
        </button>
      ) : null}
      {hiddenDatasets.size > 0 ? (
        <button type="button" onClick={onShowAll} className={`min-h-8 cursor-pointer rounded-md px-1.5 font-medium text-brand-800 hover:bg-brand-50 sm:min-h-7 ${FOCUS_RING}`}>Show all</button>
      ) : null}
    </div>
  )
}

function renderChart(canvas, rows, controls, drillRef, { chartType, currency, reducedMotion, dark, hidden }) {
  const palette = dark ? DARK : LIGHT
  const dim = controls.groupBy
  const metric = controls.metric
  const hasPeriod = Object.hasOwn(rows[0], 'period')
  const buckets = hasPeriod ? periodBuckets(controls.start, controls.end, controls.granularity) : []
  const options = { currency, reducedMotion, dark }

  if (dim && hasPeriod) {
    const idx = buildIndex(rows, dim, controls.granularity)
    const { labels, datasets: exactSeries } = pivotExactSeries(rows, buckets, dim, metric, idx, palette)
    exactSeries.forEach((series, index) => { series.hidden = hidden.has(index) })
    const percent = chartType === 'percent'
    const line = chartType === 'line'
    const plotted = percent ? toPercentDatasets(exactSeries) : exactSeries
    const datasets = plotted.map((dataset) => line
      ? {
          ...dataset,
          borderColor: dataset.backgroundColor,
          borderWidth: 2.25,
          fill: false,
          cubicInterpolationMode: 'monotone',
          pointRadius: labels.length > 40 ? 0 : 2.5,
          pointHitRadius: 6,
          pointHoverRadius: 4,
        }
      : { ...dataset, borderRadius: 4, borderSkipped: 'start' })
    return new Chart(canvas, {
      type: line ? 'line' : 'bar',
      data: { labels, datasets },
      options: chartOptions({
        ...options, stacked: !line, percent,
        drillRef, groupAt: (hit) => datasets[hit.datasetIndex]?.dimensionValue,
      }),
    })
  }

  if (hasPeriod) {
    const idx = new Map()
    for (const r of rows) {
      const key = periodKey(r.period, controls.granularity)
      if (key) idx.set(key, r)
    }
    const datasets = [{
      label: prettyCol(metric),
      exactData: buckets.map((b) => idx.has(b.key) ? idx.get(b.key)[metric] : '0'),
      data: buckets.map((b) => decimalToNumber(idx.has(b.key) ? idx.get(b.key)[metric] : '0')),
      borderColor: palette[0],
      backgroundColor: palette[0] + '20',
      borderWidth: 2.5,
      fill: true,
      cubicInterpolationMode: 'monotone',
      pointRadius: buckets.length > 40 ? 0 : 2.5,
      pointBackgroundColor: palette[0],
    }]
    return new Chart(canvas, {
      type: 'line',
      data: { labels: buckets.map((b) => b.label), datasets },
      options: chartOptions(options),
    })
  }

  const labelColumn = dim || Object.keys(rows[0]).find((c) => c !== metric)
  return new Chart(canvas, {
    type: 'bar',
    data: {
      labels: rows.map((r) => String(r[labelColumn] ?? '')),
      datasets: [{
        label: prettyCol(metric),
        exactData: rows.map((r) => r[metric]),
        data: rows.map((r) => decimalToNumber(r[metric])),
        backgroundColor: palette[0],
        borderRadius: 4,
      }],
    },
    options: chartOptions({
      ...options, indexAxis: 'y',
      drillRef, groupAt: (hit) => rows[hit.index]?.[dim],
    }),
  })
}

// Reserve space for the full decimal amount before shortening a series name.
function fitLabel(chart, label, width, suffix = '') {
  const { ctx } = chart
  ctx.save()
  ctx.font = `12px ${FONT}`
  const available = width - ctx.measureText(suffix).width
  if (ctx.measureText(label).width > available) {
    let lo = 0
    let hi = label.length
    while (lo < hi) {
      const mid = Math.ceil((lo + hi) / 2)
      if (ctx.measureText(label.slice(0, mid) + '…').width <= available) lo = mid
      else hi = mid - 1
    }
    label = label.slice(0, lo) + '…'
  }
  ctx.restore()
  return label + suffix
}

function chartOptions({ stacked = false, percent = false, indexAxis, currency, reducedMotion, dark, drillRef, groupAt }) {
  const horizontal = indexAxis === 'y'
  const ticks = { color: dark ? '#afc1df' : '#516684', font: { family: FONT, size: 12 }, padding: 8, maxRotation: 0, autoSkipPadding: 14 }
  const categoryAxis = {
    stacked,
    border: { display: false },
    grid: { display: false },
    ticks: {
      ...ticks,
      ...(horizontal ? {
        callback(value) {
          return fitLabel(this.chart, this.getLabelForValue(value), this.chart.width * 0.35)
        },
      } : {}),
    },
  }
  const valueAxis = {
    stacked,
    beginAtZero: true,
    ...(percent ? { max: 100 } : {}),
    border: { display: false },
    grid: { color: dark ? '#34445f' : '#dee6f2', drawTicks: false },
    ticks: { ...ticks, maxTicksLimit: 6, callback: (v) => (percent ? `${v}%` : fmtCompact(v)) },
  }
  const scales = horizontal ? { x: valueAxis, y: categoryAxis } : { x: categoryAxis, y: valueAxis }

  // Pointer hits (not the shared index) decide which series a click targets.
  function selectedGroup(event, chart) {
    if (!drillRef?.current) return null
    const [hit] = chart.getElementsAtEventForMode(event, 'nearest', { intersect: true }, false)
    const group = hit && groupAt(hit)
    return group === '' ? null : group
  }

  return {
    responsive: true,
    maintainAspectRatio: false,
    indexAxis,
    animation: reducedMotion ? false : { duration: 240 },
    datasets: {
      bar: { categoryPercentage: 0.78, barPercentage: 0.86, maxBarThickness: horizontal ? 30 : 60 },
    },
    interaction: { mode: 'index', axis: indexAxis || 'x', intersect: false },
    onClick: (event, _elements, chart) => {
      const value = selectedGroup(event, chart)
      if (value != null) drillRef.current(value)
    },
    onHover: (event, _elements, chart) => {
      const target = event?.native?.target
      if (target) target.style.cursor = selectedGroup(event, chart) != null ? 'pointer' : 'default'
    },
    plugins: {
      legend: { display: false },
      tooltip: {
        mode: 'index',
        intersect: false,
        backgroundColor: '#132435',
        titleFont: { family: FONT, size: 13, weight: 600 },
        bodyFont: { family: FONT, size: 12 },
        titleMarginBottom: 8,
        bodySpacing: 6,
        boxWidth: 9,
        boxHeight: 9,
        boxPadding: 5,
        cornerRadius: 8,
        padding: 12,
        callbacks: {
          title: ([c]) => c && fitLabel(c.chart, c.label, c.chart.width * 0.8),
          label: (c) => {
            const amount = formatCost(c.dataset.exactData?.[c.dataIndex] ?? c.raw, currency)
            const share = c.dataset.shareData?.[c.dataIndex]
            const suffix = share ? `: ${amount} (${share})` : `: ${amount}`
            return fitLabel(c.chart, c.dataset.label, c.chart.width - 52, suffix)
          },
        },
      },
    },
    scales,
  }
}
