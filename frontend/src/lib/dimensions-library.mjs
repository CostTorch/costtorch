import { tagLabel } from './dimensions.mjs'

// Keep stored definitions intact so opening a library entry retains revision and rules.
export function dimensionLibrary(dimensions, tagKeys) {
  const byName = new Map(dimensions.map((dimension) => [dimension.name, dimension]))
  for (const key of tagKeys || []) {
    const name = `tag:${key}`
    if (!byName.has(name)) byName.set(name, { name, label: tagLabel(key), type: 'tag' })
  }
  return [...byName.values()].sort((left, right) => (left.label || left.name).localeCompare(right.label || right.name))
}

export function filterLibrary(dimensions, query, category) {
  const term = query.trim().toLowerCase()
  return dimensions.filter((dimension) => {
    const saved = ['custom', 'allocation'].includes(dimension.type)
    const matchesCategory = category === 'all'
      || (category === 'saved' && saved)
      || (category === 'tags' && dimension.type === 'tag')
      || (category === 'standard' && !saved && dimension.type !== 'tag')
    return matchesCategory && `${dimension.label || ''} ${dimension.name}`.toLowerCase().includes(term)
  })
}

export function previewRangeError(start, end) {
  if (!start || !end) return 'Choose both a start and end date.'
  const validDate = (value) => {
    if (!/^\d{4}-\d{2}-\d{2}$/.test(value)) return false
    const date = new Date(`${value}T00:00:00Z`)
    return !Number.isNaN(date.getTime()) && date.toISOString().slice(0, 10) === value
  }
  if (!validDate(start) || !validDate(end)) return 'Enter valid dates for the preview.'
  if (start >= end) return 'The end date must be after the start date.'
  return ''
}

// The visual editor handles flat conditions only. Never reconstruct a saved
// advanced definition from controls that cannot represent all of its behavior.
export function dimensionEditorIssue(dimension) {
  if (dimension.type === 'custom' && dimension.rules?.some((rule) => rule.extract)) {
    return 'This grouping uses a text extraction rule that the visual editor cannot represent.'
  }
  const flatFilter = (filter) => !filter || filter.type === 'condition'
    || (filter.type === 'and' && Array.isArray(filter.filters) && filter.filters.every((child) => child.type === 'condition'))
  if (dimension.type === 'allocation' && dimension.allocation?.rules?.some((rule) => (
    !flatFilter(rule.spend_filter) || !flatFilter(rule.method?.basis_filter)
  ))) {
    return 'This allocation uses an advanced filter that the visual editor cannot represent.'
  }
  return ''
}
