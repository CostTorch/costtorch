import { prettyCol } from './format.mjs'
import { serializeHiddenColumns, serializeSort } from './table.mjs'
import { PERIOD_LABELS } from './time.mjs'
import { parseTypedDimensionFilter } from './dimension-values.mjs'

export const SAVED_VIEWS_KEY = 'costtorch:saved-views'
export const RECENT_VIEWS_KEY = 'costtorch:recent-views'
export const MAX_VIEWS = 50
export const MAX_RECENT = 10

function resolveStorage(storage) {
  return storage || globalThis.localStorage
}

function readArray(key, storage) {
  try {
    const value = resolveStorage(storage)?.getItem(key)
    const parsed = value ? JSON.parse(value) : []
    return Array.isArray(parsed) ? parsed : []
  } catch {
    return []
  }
}

function writeArray(key, value, storage) {
  const target = resolveStorage(storage)
  if (!target?.setItem) throw new Error('Local storage is unavailable in this browser.')
  target.setItem(key, JSON.stringify(value))
}

function timestamp(options) {
  return options?.now ?? Date.now()
}

function makeId(options) {
  if (options?.id) return options.id
  return globalThis.crypto?.randomUUID?.() || `view-${Date.now()}-${Math.random().toString(36).slice(2, 10)}`
}

function validateName(name) {
  const trimmed = String(name ?? '').trim()
  if (!trimmed) throw new Error('Give this view a name.')
  if (trimmed.length > 80) throw new Error('View names must be 80 characters or fewer.')
  return trimmed
}

function normalizeSearch(searchParams) {
  const value = String(searchParams ?? '').trim()
  if (!value || value === '?') throw new Error('This analysis has no URL state to save yet.')
  return value.startsWith('?') ? value : `?${value}`
}

export function buildViewSearch(spec, { limit, preset }, { sort, hiddenColumns, chartType, tableLayout }) {
  const params = new URLSearchParams({ q: JSON.stringify(spec), limit })
  if (preset) params.set('preset', preset)
  const order = serializeSort(sort)
  if (order) params.set('sort', order)
  params.set('cols', serializeHiddenColumns(hiddenColumns))
  if (chartType !== 'stacked') params.set('chart', chartType)
  if (tableLayout === 'date') params.set('table', tableLayout)
  return `?${params}`
}

export function parseViewFilters(tree, nextId) {
  if (tree?.type !== 'and' || !Array.isArray(tree.filters)) return []

  return tree.filters.flatMap((condition) => {
    const typedFilter = parseTypedDimensionFilter(condition)
    if (typedFilter) return [{ id: nextId(), ...typedFilter }]
    if (condition?.type !== 'condition' || typeof condition.column !== 'string' || !condition.column) return []
    const isNot = condition.op === 'neq' || condition.op === 'not_in'
    if (!isNot && condition.op !== 'eq' && condition.op !== 'in') return []
    const values = Array.isArray(condition.value) ? condition.value : [condition.value]
    if (!values.length || values.some((value) => value == null || value === '' || typeof value === 'object')) return []
    return [{ id: nextId(), dim: condition.column, op: isNot ? 'is_not' : 'is', values }]
  })
}

function comparableSearch(search) {
  const params = new URLSearchParams(search)
  params.sort()
  return String(params)
}

export function loadViews(storage) {
  return readArray(SAVED_VIEWS_KEY, storage)
    .filter((view) => view && typeof view.id === 'string' && typeof view.name === 'string' && typeof view.searchParams === 'string')
    .sort((left, right) => Number(right.updatedAt || 0) - Number(left.updatedAt || 0))
}

export function saveView(name, searchParams, storage, options = {}) {
  const views = loadViews(storage)
  if (views.length >= MAX_VIEWS) throw new Error('You have 50 saved views. Delete one first.')
  const now = timestamp(options)
  const view = {
    id: makeId(options),
    name: validateName(name),
    searchParams: normalizeSearch(searchParams),
    createdAt: now,
    updatedAt: now,
  }
  writeArray(SAVED_VIEWS_KEY, [view, ...views], storage)
  return view
}

export function renameView(id, name, storage, options = {}) {
  let renamed
  const views = loadViews(storage).map((view) => {
    if (view.id !== id) return view
    renamed = { ...view, name: validateName(name), updatedAt: timestamp(options) }
    return renamed
  })
  if (!renamed) throw new Error('Saved view not found.')
  writeArray(SAVED_VIEWS_KEY, views, storage)
  return renamed
}

export function deleteView(id, storage) {
  const views = loadViews(storage).filter((view) => view.id !== id)
  writeArray(SAVED_VIEWS_KEY, views, storage)
  return views
}

export function isViewSaved(views, searchParams) {
  const current = comparableSearch(searchParams)
  return views.some((view) => comparableSearch(view.searchParams) === current)
}

export function loadRecent(storage) {
  return readArray(RECENT_VIEWS_KEY, storage)
    .filter((entry) => entry && typeof entry.searchParams === 'string')
    .slice(0, MAX_RECENT)
}

export function pushRecent(searchParams, storage, options = {}) {
  const normalized = normalizeSearch(searchParams)
  const entry = { searchParams: normalized, updatedAt: timestamp(options) }
  const recent = [entry, ...loadRecent(storage).filter((item) => item.searchParams !== normalized)].slice(0, MAX_RECENT)
  writeArray(RECENT_VIEWS_KEY, recent, storage)
  return recent
}

export function clearRecent(storage) {
  const target = resolveStorage(storage)
  if (target?.removeItem) target.removeItem(RECENT_VIEWS_KEY)
  return []
}

export function describeSearchParams(searchParams) {
  try {
    const params = new URLSearchParams(String(searchParams).replace(/^\?/, ''))
    const spec = JSON.parse(params.get('q') || '{}')
    const dimension = prettyCol(spec.dimensions?.[0] || 'All costs')
    const metric = prettyCol(spec.metrics?.[0] || 'Effective Cost')
    const presetId = params.get('preset')
    const preset = Object.hasOwn(PERIOD_LABELS, presetId) ? PERIOD_LABELS[presetId] : null
    const range = spec.time_range
    const period = preset || (range?.start && range?.end ? `${range.start} → ${range.end}` : 'Custom period')
    return `${dimension} · ${metric} · ${period}`
  } catch {
    return 'Recent analysis'
  }
}

export function relativeTime(timestampValue, now = Date.now()) {
  const seconds = Math.max(0, Math.floor((now - Number(timestampValue || 0)) / 1000))
  if (seconds < 60) return 'just now'
  const minutes = Math.floor(seconds / 60)
  if (minutes < 60) return `${minutes}m ago`
  const hours = Math.floor(minutes / 60)
  if (hours < 24) return `${hours}h ago`
  const days = Math.floor(hours / 24)
  return `${days}d ago`
}
