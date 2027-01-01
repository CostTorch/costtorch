import { prettyCol } from './format.mjs'

function dimensionLabel(name, dimensions) {
  return dimensions.find((dimension) => dimension.name === name)?.label || prettyCol(name)
}

export function formatFilterChip(filter, dimensions = []) {
  const values = Array.isArray(filter?.values) ? filter.values : []
  const prefix = `${dimensionLabel(filter?.dim || '', dimensions)}: `
  if (values.length === 0) return { label: `${prefix}no values`, removable: false }
  if (values.length === 1) {
    const operator = filter.op === 'is_not' ? '≠ ' : ''
    return { label: `${prefix}${operator}${values[0]}`, removable: true }
  }
  const operator = filter.op === 'is_not' ? 'not ' : ''
  return { label: `${prefix}${operator}${values.length} values`, removable: true }
}

export function activeFilterCount(filters = []) {
  return filters.filter((filter) => filter?.dim && Array.isArray(filter.values) && filter.values.length > 0).length
}
