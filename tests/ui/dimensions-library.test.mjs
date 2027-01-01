import assert from 'node:assert/strict'
import test from 'node:test'
import { dimensionEditorIssue, dimensionLibrary, filterLibrary, previewRangeError } from '../../frontend/src/lib/dimensions-library.mjs'

test('library preserves editable definitions and merges discovered tags without duplicates', () => {
  const saved = { name: 'teams', label: 'Teams', type: 'custom', revision: 7, rules: [{ value: 'Platform' }] }
  const dimensions = [{ name: 'provider', label: 'Provider', type: 'builtin' }, saved, { name: 'tag:Team', label: 'Team', type: 'tag' }]
  const library = dimensionLibrary(dimensions, ['Team', 'Owner', 'Owner'])
  assert.equal(library.length, 4)
  assert.equal(library.find((item) => item.name === 'teams'), saved)
  assert.equal(library.filter((item) => item.name === 'tag:Team').length, 1)
  assert.equal(library.find((item) => item.name === 'tag:Owner').type, 'tag')
})

test('library filters by type and searches labels and raw names with trimmed case-insensitive input', () => {
  const library = dimensionLibrary([
    { name: 'business_unit', label: 'Business unit', type: 'custom' },
    { name: 'shared', label: 'Shared teams', type: 'allocation' },
    { name: 'provider', label: 'Cloud provider', type: 'builtin' },
  ], ['Team'])
  assert.deepEqual(filterLibrary(library, '  BUSINESS_UNIT ', 'saved').map((item) => item.name), ['business_unit'])
  assert.deepEqual(filterLibrary(library, '', 'saved').map((item) => item.name), ['business_unit', 'shared'])
  assert.deepEqual(filterLibrary(library, 'team', 'tags').map((item) => item.name), ['tag:Team'])
  assert.deepEqual(filterLibrary(library, 'cloud', 'standard').map((item) => item.name), ['provider'])
  assert.deepEqual(filterLibrary(library, 'missing', 'all'), [])
})

test('preview date validation rejects empty, impossible, reversed and zero-length exclusive ranges', () => {
  assert.equal(previewRangeError('2026-01-01', '2026-02-01'), '')
  assert.match(previewRangeError('', '2026-02-01'), /Choose both/)
  assert.match(previewRangeError('2026-02-30', '2026-03-02'), /valid dates/)
  assert.match(previewRangeError('2026-02-01', '2026-02-01'), /after/)
  assert.match(previewRangeError('2026-03-01', '2026-02-01'), /after/)
})

test('advanced saved rules are guarded before a visual edit can lose conditions or extraction', () => {
  assert.match(dimensionEditorIssue({ type: 'custom', rules: [{ extract: { column: 'resource_name', pattern: 'team-(.*)' } }] }), /extraction/)
  const nested = { type: 'or', filters: [{ type: 'condition', column: 'provider_name', op: 'eq', value: 'AWS' }] }
  assert.match(dimensionEditorIssue({ type: 'allocation', allocation: { rules: [{ spend_filter: nested, method: { type: 'even' } }] } }), /advanced filter/)
  assert.match(dimensionEditorIssue({ type: 'allocation', allocation: { rules: [{ spend_filter: { type: 'condition' }, method: { type: 'proportional', basis_filter: nested } }] } }), /advanced filter/)
  assert.match(dimensionEditorIssue({ type: 'allocation', allocation: { rules: [{ spend_filter: { type: 'and', filters: [nested] }, method: { type: 'even' } }] } }), /advanced filter/)
})

test('simple groupings and flat allocation filters remain editable', () => {
  assert.equal(dimensionEditorIssue({ type: 'custom', rules: [{ conditions: [{ column: 'provider_name', op: 'eq', value: 'AWS' }], value: 'Amazon' }] }), '')
  assert.equal(dimensionEditorIssue({ type: 'custom', rules: [{ value_from: 'tag:Team' }] }), '')
  assert.equal(dimensionEditorIssue({ type: 'allocation', allocation: { rules: [{ spend_filter: { type: 'and', filters: [{ type: 'condition' }] }, method: { type: 'proportional', basis_filter: { type: 'condition' } } }] } }), '')
})
