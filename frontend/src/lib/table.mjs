import { compareDecimals } from './decimal.mjs'

const SAFE_COLUMN = /^[A-Za-z0-9_:.-]+$/

export function defaultSort(metric) {
  return { column: metric, direction: 'desc' }
}

export function nextSort(current, column, isDimension = false) {
  if (current?.column === column) {
    return { column, direction: current.direction === 'asc' ? 'desc' : 'asc' }
  }
  return { column, direction: isDimension ? 'asc' : 'desc' }
}

export function adaptSort(sort, availableColumns, metric) {
  return availableColumns.includes(sort?.column) ? sort : defaultSort(metric)
}

export function sortRows(rows, sort, numericColumns = []) {
  const numeric = new Set(numericColumns)
  const direction = sort?.direction === 'asc' ? 1 : -1
  const column = sort?.column
  if (!column) return [...rows]

  return rows
    .map((row, index) => ({ row, index }))
    .sort((a, b) => {
      const left = a.row[column]
      const right = b.row[column]
      const leftNull = left === null || left === undefined || left === ''
      const rightNull = right === null || right === undefined || right === ''
      if (leftNull || rightNull) {
        if (leftNull && rightNull) return a.index - b.index
        return leftNull ? 1 : -1
      }

      let compared
      if (numeric.has(column)) compared = compareDecimals(left, right)
      else compared = String(left).localeCompare(String(right), undefined, { numeric: true, sensitivity: 'base' })
      return compared === 0 ? a.index - b.index : compared * direction
    })
    .map(({ row }) => row)
}

export function resultColumns(rows, metric, compare) {
  if (!rows?.length) return []
  let columns = Object.keys(rows[0])
  const comparisonColumns = [`${metric}_previous`, `${metric}_delta`, `${metric}_delta_pct`]
  if (!compare) return columns.filter((column) => !comparisonColumns.includes(column))
  if (comparisonColumns.every((column) => columns.includes(column) && rows.every((row) => row[column] === null || row[column] === undefined))) {
    columns = columns.filter((column) => !comparisonColumns.includes(column))
  }
  return columns
}

export function defaultHiddenColumns() {
  return ['count']
}

export function visibleResultColumns(availableColumns, hiddenColumns, lockedColumns = []) {
  const locked = new Set(lockedColumns)
  return availableColumns.filter((column) => locked.has(column) || !hiddenColumns.has(column))
}

export function serializeSort(sort) {
  if (!sort?.column || !SAFE_COLUMN.test(sort.column)) return ''
  return `${sort.column}:${sort.direction === 'asc' ? 'asc' : 'desc'}`
}

export function parseSort(value, metric) {
  const match = typeof value === 'string' ? value.match(/^([A-Za-z0-9_:.-]+):(asc|desc)$/) : null
  return match ? { column: match[1], direction: match[2] } : defaultSort(metric)
}

export function serializeHiddenColumns(columns) {
  return [...new Set(columns)].filter((column) => SAFE_COLUMN.test(column)).sort().map((column) => `-${column}`).join(',')
}

export function parseHiddenColumns(value) {
  if (value == null) return defaultHiddenColumns()
  return [...new Set(String(value).split(',').map((column) => column.replace(/^-/, '')).filter((column) => SAFE_COLUMN.test(column)))]
}
