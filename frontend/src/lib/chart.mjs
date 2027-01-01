import { absoluteDecimal, addDecimals, compareDecimals, decimalToNumber, percentageDecimal, roundDecimal, sumDecimals } from './decimal.mjs'

export const CHART_TYPES = ['stacked', 'line', 'percent']

export function parseChartType(value) {
  return CHART_TYPES.includes(value) ? value : 'stacked'
}

// Convert exact series to each bucket's share of the stacked total (0-100).
// Exact amounts stay in `exactData`; `shareData` carries the display percentage.
export function toPercentDatasets(datasets = []) {
  const bucketCount = Math.max(0, ...datasets.map((dataset) => dataset.exactData?.length || 0))
  const totals = Array.from({ length: bucketCount }, (_, index) =>
    sumDecimals(datasets.map((dataset) => absoluteDecimal(dataset.exactData?.[index] ?? '0') ?? '0')))
  return datasets.map((dataset) => {
    const shares = totals.map((total, index) =>
      percentageDecimal(absoluteDecimal(dataset.exactData?.[index] ?? '0') ?? '0', total, 4) ?? '0')
    return {
      ...dataset,
      data: shares.map(decimalToNumber),
      shareData: shares.map((share) => `${roundDecimal(share, 1)}%`),
    }
  })
}

export function buildLegendItems(datasets = []) {
  return datasets.map((dataset, index) => ({
    index,
    name: String(dataset.dimensionValue ?? dataset.label ?? `Series ${index + 1}`),
    label: dataset.label || `Series ${index + 1}`,
    color: dataset.borderColor || dataset.backgroundColor || '#64748b',
  }))
}

export function shouldCollapseLegend(datasetCount, isMobile) {
  return datasetCount > (isMobile ? 4 : 6)
}

// Rank and aggregate financial values exactly; convert only the plotted coordinates.
export function pivotExactSeries(rows, buckets, dimension, metric, index, palette) {
  const totals = new Map()
  for (const row of rows) totals.set(row[dimension], addDecimals(totals.get(row[dimension]), row[metric]))
  const ranked = [...totals.keys()].sort((a, b) => compareDecimals(totals.get(b), totals.get(a)))
  const top = ranked.slice(0, 8), rest = ranked.slice(8)
  const valueFor = (bucket, value) => {
    const row = index.get(bucket.key)?.get(value)
    return row ? row[metric] : '0'
  }
  const datasets = top.map((value, position) => {
    const exactData = buckets.map(bucket => valueFor(bucket, value))
    return {label: value == null ? 'No value' : String(value), dimensionValue: value, exactData,
      data: exactData.map(decimalToNumber), backgroundColor: palette[position % palette.length], borderRadius: 0, borderSkipped: false}
  })
  if (rest.length) {
    const exactData = buckets.map(bucket => sumDecimals(rest.map(value => valueFor(bucket, value))))
    datasets.push({label: `Other (${rest.length})`, exactData, data: exactData.map(decimalToNumber), backgroundColor: '#cbd5e1', borderRadius: 0, borderSkipped: false})
  }
  return {labels: buckets.map(bucket => bucket.label), datasets}
}
