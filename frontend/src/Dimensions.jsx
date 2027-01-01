import { Badge, Heading, Table, TableBody, TableCell, TableHead, TableHeader, TableRow, Text } from './components/ui/Data.jsx'
import { Button, Field, Label, Input, Select } from './components/ui/Controls.jsx'
import { Dialog, DialogActions, DialogDescription, DialogTitle } from './components/ui/Dialog.jsx'
import { useEffect, useMemo, useRef, useState } from 'react'
import { Link, useLocation, useNavigate } from 'react-router-dom'

import { DimensionTabs } from './components/DimensionTabs.jsx'
import { fmtMoney, fmtNum, prettyCol } from './lib/format.mjs'
import {
  LIST_OPERATORS,
  VALUELESS_OPERATORS,
  blankAllocationDimension,
  blankAllocationRule,
  blankCondition,
  blankDimension,
  blankRule,
  dimensionPayload,
  draftFingerprint,
  explorerHref,
  previewRequest,
} from './lib/dimensions.mjs'
import { presetRange } from './lib/time.mjs'
import { dimensionEditorIssue, dimensionLibrary, filterLibrary, previewRangeError } from './lib/dimensions-library.mjs'
import { apiFetch } from './lib/access.mjs'
import { useAccess } from './lib/access-context.jsx'

const API = '/api/v1'
const OPERATORS = [
  ['eq', 'equals'],
  ['neq', 'does not equal'],
  ['in', 'is one of'],
  ['not_in', 'is not one of'],
  ['contains', 'contains'],
  ['starts_with', 'starts with'],
  ['ends_with', 'ends with'],
  ['like', 'matches SQL pattern'],
  ['regex', 'matches regex'],
  ['is_null', 'is empty'],
  ['is_not_null', 'is not empty'],
]

async function api(path, options) {
  const response = await apiFetch(`${API}${path}`, options)
  const body = await response.json().catch(() => ({}))
  if (!response.ok) {
    throw new Error(body?.error?.details || body?.error?.message || `Request failed: ${response.status}`)
  }
  return body.data
}

function initialRange() {
  return presetRange('last-12-months')
}

function availableFields(dimensions, schema) {
  const fields = []
  const seen = new Set()
  const schemaColumns = new Map((schema?.columns || []).map((column) => [column.name, column]))
  for (const dimension of dimensions || []) {
    if (
      dimension.type !== 'builtin'
      || !dimension.expression
      || !schemaColumns.has(dimension.expression)
      || seen.has(dimension.expression)
    ) continue
    seen.add(dimension.expression)
    fields.push({ value: dimension.expression, label: dimension.label || dimension.name, group: 'FOCUS™ columns' })
  }
  for (const column of schema?.columns || []) {
    if (seen.has(column.name) || column.data_type !== 'text') continue
    seen.add(column.name)
    fields.push({ value: column.name, label: prettyCol(column.name), group: 'FOCUS™ columns' })
  }
  for (const key of schema?.tag_keys || []) {
    const value = `tag:${key}`
    if (seen.has(value)) continue
    seen.add(value)
    fields.push({ value, label: `Tag · ${key}`, group: 'Tags' })
  }
  return fields
}

function fieldForSource(source, dimensions) {
  if (!source) return ''
  if (source.startsWith('tag:')) return source
  const dimension = dimensions.find((item) => item.name === source)
  return dimension?.type === 'builtin' ? dimension.expression || '' : ''
}

function uiCondition(condition) {
  return {
    ...condition,
    value: Array.isArray(condition?.value) ? condition.value.join(', ') : condition?.value ?? '',
  }
}

function filterConditions(filter) {
  if (!filter) return []
  if (filter.type === 'condition') return [uiCondition(filter)]
  if (filter.type === 'and' && (filter.filters || []).every((item) => item.type === 'condition')) {
    return filter.filters.map(uiCondition)
  }
  return []
}

export function Dimensions() {
  const access = useAccess()
  const { search } = useLocation()
  const navigate = useNavigate()
  const stageHeading = useRef(null)
  const keepEditingButton = useRef(null)
  const requestedCreate = useMemo(() => new URLSearchParams(search).get('create') || '', [search])
  const requestedSource = useMemo(() => new URLSearchParams(search).get('from') || '', [search])
  const range = useMemo(initialRange, [])
  const [dimensions, setDimensions] = useState([])
  const [streams, setStreams] = useState([])
  const [schema, setSchema] = useState(null)
  const [draft, setDraft] = useState(blankDimension())
  const [editingName, setEditingName] = useState('')
  const [start, setStart] = useState(range.start)
  const [end, setEnd] = useState(range.end)
  const [preview, setPreview] = useState(null)
  const [previewedFingerprint, setPreviewedFingerprint] = useState('')
  const [previewedHash, setPreviewedHash] = useState('')
  const [editingRevision, setEditingRevision] = useState(null)
  const [busy, setBusy] = useState('')
  const [notice, setNotice] = useState(null)
  const [loading, setLoading] = useState(true)
  const [loadError, setLoadError] = useState('')
  const [loadVersion, setLoadVersion] = useState(0)
  const [editor, setEditor] = useState(Boolean(requestedSource || requestedCreate))
  const [step, setStep] = useState('define')
  const [libraryQuery, setLibraryQuery] = useState('')
  const [category, setCategory] = useState('all')
  const [previewContext, setPreviewContext] = useState(null)
  const [editorIssue, setEditorIssue] = useState('')
  const [inspectedDefinition, setInspectedDefinition] = useState(null)
  const [initialFingerprint, setInitialFingerprint] = useState('')
  const [discardDialogOpen, setDiscardDialogOpen] = useState(false)

  const fields = useMemo(() => availableFields(dimensions, schema), [dimensions, schema])
  const candidate = useMemo(() => dimensionPayload(draft), [draft])
  const fingerprint = useMemo(() => draftFingerprint(candidate, start, end), [candidate, start, end])
  const tested = previewedFingerprint === fingerprint && preview !== null
  const hasDraftChanges = !editorIssue && initialFingerprint !== '' && fingerprint !== initialFingerprint
  const library = useMemo(() => dimensionLibrary(dimensions, schema?.tag_keys), [dimensions, schema])
  const visibleDimensions = useMemo(() => filterLibrary(library, libraryQuery, category), [library, libraryQuery, category])
  const baseDimensions = library.filter((dimension) => dimension.type !== 'allocation')
  const rangeError = previewRangeError(start, end)

  async function reload() {
    const [dimensionData, schemaData, streamData] = await Promise.all([api('/dimensions'), api('/schema'), api('/allocation-streams')])
    setDimensions(dimensionData.dimensions || [])
    setSchema(schemaData)
    setStreams(streamData.streams || [])
    return dimensionData.dimensions || []
  }

  useEffect(() => {
    let live = true
    setLoading(true)
    setLoadError('')
    Promise.all([api('/dimensions'), api('/schema'), api('/allocation-streams')])
      .then(([dimensionData, schemaData, streamData]) => {
        if (!live) return
        const loaded = dimensionData.dimensions || []
        setDimensions(loaded)
        setSchema(schemaData)
        setStreams(streamData.streams || [])
        const sourceField = fieldForSource(requestedSource, loaded)
        if (requestedSource || requestedCreate) {
          const initialField = sourceField || availableFields(loaded, schemaData)[0]?.value || ''
          const sourceDraft = requestedCreate === 'allocation' ? blankAllocationDimension(loaded.find((dimension) => dimension.type !== 'allocation')?.name || 'service', initialField) : blankDimension(initialField)
          setDraft(sourceDraft)
          setInitialFingerprint(draftFingerprint(dimensionPayload(sourceDraft), start, end))
          setEditorIssue('')
          setInspectedDefinition(null)
          setEditingName('')
          setEditingRevision(null)
          setPreview(null)
          setPreviewedFingerprint('')
          setPreviewedHash('')
          setEditor(true)
          setStep('define')
          if (requestedSource && !sourceField) setNotice({ type: 'error', text: 'That source is unavailable. Choose a field in the rule below to continue.' })
        }
      })
      .catch((error) => live && setLoadError(error.message))
      .finally(() => live && setLoading(false))
    return () => {
      live = false
    }
  }, [requestedSource, requestedCreate, loadVersion])

  useEffect(() => {
    if (!loading && editor) stageHeading.current?.focus()
  }, [editor, step, loading])

  function startNew(type = 'custom') {
    setEditorIssue('')
    setInspectedDefinition(null)
    setEditor(true)
    setStep('define')
    setEditingName('')
    setEditingRevision(null)
    const nextDraft = type === 'allocation'
      ? blankAllocationDimension(baseDimensions[0]?.name || '', fields[0]?.value || '')
      : blankDimension(fields[0]?.value || '')
    setDraft(nextDraft)
    setInitialFingerprint(draftFingerprint(dimensionPayload(nextDraft), start, end))
    setPreview(null)
    setPreviewedFingerprint('')
    setPreviewedHash('')
    setNotice(null)
  }

  function editDimension(dimension) {
    setEditorIssue(dimensionEditorIssue(dimension))
    setInspectedDefinition(dimension)
    setEditor(true)
    setStep('define')
    setEditingName(dimension.name)
    setEditingRevision(dimension.revision)
    let nextDraft
    if (dimension.type === 'allocation') {
      nextDraft = {
        name: dimension.name,
        label: dimension.label,
        type: 'allocation',
        rules: [],
        fallback: dimension.fallback || 'Unallocated',
        allocation: {
          base_dimension: dimension.allocation?.base_dimension || '',
          rules: (dimension.allocation?.rules || []).map((rule) => ({
            name: rule.name || '',
            conditions: filterConditions(rule.spend_filter),
            method: rule.method?.type || 'even',
            basisConditions: filterConditions(rule.method?.basis_filter),
            stream: rule.method?.stream || '',
            include: (rule.recipients?.include || []).join(', '),
            exclude: (rule.recipients?.exclude || []).join(', '),
          })),
        },
      }
    } else {
      nextDraft = {
        name: dimension.name,
        label: dimension.label,
        type: 'custom',
        rules: (dimension.rules || []).map((rule) => ({
          conditions: (rule.conditions || []).map(uiCondition),
          resultMode: rule.value_from ? 'source' : 'fixed',
          value: rule.value || '',
          valueFrom: rule.value_from || rule.conditions?.[0]?.column || '',
          extract: rule.extract || null,
        })),
        fallback: dimension.fallback || 'Other',
      }
    }
    setDraft(nextDraft)
    setInitialFingerprint(draftFingerprint(dimensionPayload(nextDraft), start, end))
    setPreview(null)
    setPreviewedFingerprint('')
    setPreviewedHash('')
    setNotice(null)
    window.scrollTo({ top: 0, behavior: 'smooth' })
  }

  function backToLibrary() {
    if (hasDraftChanges) {
      setDiscardDialogOpen(true)
      return
    }
    leaveEditor()
  }

  function leaveEditor() {
    setDiscardDialogOpen(false)
    setInitialFingerprint('')
    setDraft(blankDimension())
    setEditingName('')
    setEditingRevision(null)
    setEditorIssue('')
    setInspectedDefinition(null)
    setStart(range.start)
    setEnd(range.end)
    setPreviewContext(null)
    if (requestedSource || requestedCreate) navigate('/dimensions', { replace: true })
    setEditor(false)
    setNotice(null)
    setPreview(null)
    setPreviewedFingerprint('')
    setPreviewedHash('')
  }

  function patchRule(ruleIndex, patch) {
    setDraft((current) => ({
      ...current,
      rules: current.rules.map((rule, index) => index === ruleIndex ? { ...rule, ...patch } : rule),
    }))
  }

  function patchCondition(ruleIndex, conditionIndex, patch) {
    const conditions = draft.rules[ruleIndex].conditions.map((condition, index) => (
      index === conditionIndex ? { ...condition, ...patch } : condition
    ))
    patchRule(ruleIndex, { conditions })
  }

  function removeCondition(ruleIndex, conditionIndex) {
    const conditions = draft.rules[ruleIndex].conditions.filter((_, index) => index !== conditionIndex)
    patchRule(ruleIndex, { conditions })
  }

  function moveRule(index, direction) {
    const target = index + direction
    if (target < 0 || target >= draft.rules.length) return
    const rules = [...draft.rules]
    ;[rules[index], rules[target]] = [rules[target], rules[index]]
    setDraft((current) => ({ ...current, rules }))
  }

  function patchAllocationRule(ruleIndex, patch) {
    setDraft((current) => ({
      ...current,
      allocation: {
        ...current.allocation,
        rules: current.allocation.rules.map((rule, index) => index === ruleIndex ? { ...rule, ...patch } : rule),
      },
    }))
  }

  function patchAllocationCondition(ruleIndex, key, conditionIndex, patch) {
    const conditions = draft.allocation.rules[ruleIndex][key].map((condition, index) => (
      index === conditionIndex ? { ...condition, ...patch } : condition
    ))
    patchAllocationRule(ruleIndex, { [key]: conditions })
  }

  async function validateDraft() {
    if (editorIssue) return
    setBusy('validate')
    setNotice(null)
    try {
      const result = await api('/dimensions/validate', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ dimension: candidate }),
      })
      setDraft((current) => ({ ...current, label: current.label || result.dimension.label }))
      setStep('preview')
      window.scrollTo({ top: 0, behavior: 'smooth' })
    } catch (error) {
      setNotice({ type: 'error', text: error.message })
    } finally {
      setBusy('')
    }
  }

  async function testDraft() {
    if (rangeError || editorIssue) return
    setBusy('preview')
    setNotice(null)
    try {
      const result = await api('/dimensions/preview', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(previewRequest(candidate, start, end)),
      })
      setPreview(result)
      setPreviewContext({ dimension: candidate, start, end })
      setPreviewedFingerprint(fingerprint)
      setPreviewedHash(result.dimension.definition_hash || '')
      setNotice(null)
    } catch (error) {
      setPreview(null)
      setPreviewedFingerprint('')
      setPreviewedHash('')
      setNotice({ type: 'error', text: error.message })
    } finally {
      setBusy('')
    }
  }

  async function applyDraft() {
    if (!(access.can_edit ?? access.can_write)) {
      setNotice({ type: 'error', text: 'Editor access is required to save a dimension draft.' })
      return
    }
    if (!tested || !previewedHash || editorIssue) return
    setBusy('apply')
    setNotice(null)
    try {
      const proposal = await api('/change-sets', {
        method: 'POST', headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({title: `${candidate.label || candidate.name} draft`, dimensions: [candidate], charts: [{name: `dimension-${candidate.name.replaceAll(':','-')}`,title: candidate.label || candidate.name,kind:'bar',spec:{dimensions:[candidate.name],metrics:['effective_cost'],time_range:{start,end,granularity:'monthly'},sort:[],limit:100,include_time_series:false}}]}),
      })
      navigate(`/dimensions/drafts/${proposal.id}`)
    } catch (error) {
      setNotice({ type: 'error', text: error.message })
    } finally {
      setBusy('')
    }
  }

  return (
    <div className="space-y-6">
      <div className="flex flex-wrap items-start justify-between gap-4">
        <div className="min-w-0 max-w-full">
          <Heading className="text-2xl/8! tracking-tight wrap-anywhere sm:text-3xl/10!">{editor ? editingName ? `${editorIssue ? 'Inspect' : 'Edit'} ${draft.label || editingName}` : draft.type === 'allocation' ? 'New allocation' : 'New grouping' : 'Dimensions'}</Heading>
          {editor && <Text className="mt-2 max-w-2xl">{editorIssue ? 'Review the saved definition and its cost breakdown.' : 'Preview your rules before saving a draft.'}</Text>}
        </div>
        {editor ? <Button outline disabled={Boolean(busy)} onClick={backToLibrary}>Back to dimensions</Button> : (
          <div className="flex flex-wrap gap-2">
            <Button outline disabled={loading || Boolean(loadError)} onClick={() => startNew('allocation')}>New allocation</Button>
            <Button color="brand" disabled={loading || Boolean(loadError)} onClick={() => startNew('custom')}>New grouping</Button>
          </div>
        )}
      </div>

      {!editor ? <DimensionTabs /> : null}

      {!(access.can_edit ?? access.can_write) ? (
        <div role="note" className="flex flex-wrap items-center gap-x-3 gap-y-1 rounded-xl border border-zinc-200 bg-zinc-50 px-4 py-3 text-sm text-zinc-600">
          <Badge color="zinc">{access.mode === 'demo' ? 'Read-only demo' : 'Read-only access'}</Badge>
          <span>You can preview rules. Saving a draft requires editor access.</span>
        </div>
      ) : null}
      {notice ? <Notice notice={notice} /> : null}

      {loading ? (
        <section aria-busy="true" aria-label="Loading dimensions" className="rounded-2xl border border-zinc-200 bg-surface p-6">
          <p role="status" className="text-sm text-zinc-600">Loading dimensions and available fields…</p>
          <div aria-hidden="true" className="mt-5 grid gap-4 sm:grid-cols-3">{[1, 2, 3].map((item) => <div key={item} className="h-24 animate-pulse rounded-xl bg-zinc-100" />)}</div>
        </section>
      ) : loadError ? (
        <section role="alert" className="rounded-2xl border border-red-200 bg-surface p-6">
          <h2 className="font-semibold text-zinc-950">Dimensions could not be loaded</h2>
          <p className="mt-2 text-sm text-zinc-600">{loadError}</p>
          <Button className="mt-4" outline onClick={() => setLoadVersion((version) => version + 1)}>Try again</Button>
        </section>
      ) : !editor ? (
          <section className="overflow-hidden rounded-2xl border border-zinc-200 bg-surface">
            <div className="flex flex-wrap items-end justify-between gap-4 border-b border-zinc-200 p-5 sm:p-6">
              <h2 className="font-semibold text-zinc-950">Group by dimension</h2>
              <div className="w-full sm:w-72"><Input type="search" aria-label="Search dimensions" placeholder="Search name or tag…" value={libraryQuery} onChange={(event) => setLibraryQuery(event.target.value)} /></div>
              <div className="flex w-full flex-wrap gap-2" role="group" aria-label="Filter dimensions">
                {[['all', 'All dimensions'], ['saved', 'Saved rules'], ['standard', 'Standard fields'], ['tags', 'Tags']].map(([value, label]) => (
                  <button key={value} type="button" aria-pressed={category === value} onClick={() => setCategory(value)} className={`rounded-lg px-3 py-2 text-sm font-medium transition focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-brand-600 ${category === value ? 'bg-brand-50 text-brand-800 ring-1 ring-brand-200' : 'text-zinc-600 hover:bg-zinc-50'}`}>{label}</button>
                ))}
              </div>
            </div>
            {visibleDimensions.length ? (
              <div className="grid divide-y divide-zinc-100 sm:grid-cols-2 sm:divide-y-0">
                {visibleDimensions.map((dimension) => {
                  const editable = ['custom', 'allocation'].includes(dimension.type)
                  const inspectOnly = !(access.can_edit ?? access.can_write) || Boolean(dimensionEditorIssue(dimension))
                  const ruleCount = dimension.type === 'allocation' ? dimension.allocation?.rules?.length || 0 : dimension.rules?.length || 0
                  return (
                    <article key={dimension.name} className="min-w-0 border-b border-zinc-100 sm:odd:border-r">
                      <h3>
                        <Link to={explorerHref(dimension.name)} aria-label={`Explore ${dimension.label || dimension.name}`}
                          className="flex items-center gap-3 px-5 py-4 font-medium text-brand-800 hover:bg-brand-50 focus-visible:outline-offset-[-3px]">
                          <span className="min-w-0 flex-1 wrap-anywhere">{dimension.label || dimension.name}</span>
                          {editable || dimension.type === 'tag' ? <Badge color={editable ? 'teal' : 'zinc'}>{dimension.type === 'allocation' ? 'Allocation' : editable ? 'Grouping' : 'Tag'}</Badge> : null}
                          <span aria-hidden="true">→</span>
                        </Link>
                      </h3>
                      {editable && <div className="flex flex-wrap items-center gap-2 px-5 pb-3 text-sm text-zinc-600">
                        <span>{ruleCount} {ruleCount === 1 ? 'rule' : 'rules'} · Unmatched costs: {dimension.fallback || 'Other'}</span>
                        <Button plain onClick={() => editDimension(dimension)} aria-label={`${inspectOnly ? 'Inspect' : 'Edit'} rules for ${dimension.label || dimension.name}`}>{inspectOnly ? 'Inspect rules' : 'Edit rules'}</Button>
                      </div>}
                    </article>
                  )
                })}
              </div>
            ) : (
              <div className="px-6 py-14 text-center">
                <h3 className="font-semibold text-zinc-900">{libraryQuery ? 'No dimensions match your search' : category === 'saved' ? 'No saved rules yet' : 'No dimensions available yet'}</h3>
                <p className="mx-auto mt-2 max-w-md text-sm text-zinc-500">{libraryQuery ? 'Try another name or tag.' : category === 'saved' ? 'Start with a grouping for teams or environments. Preview every rule before applying it.' : 'Dimensions and tags will appear here when cost data is available.'}</p>
                {libraryQuery ? <Button className="mt-5" outline onClick={() => setLibraryQuery('')}>Clear search</Button> : category === 'saved' ? <Button className="mt-5" color="brand" onClick={() => startNew('custom')}>Create a grouping</Button> : null}
              </div>
            )}
            <div role="status" className="border-t border-zinc-100 px-5 py-3 text-xs text-zinc-500">Showing {visibleDimensions.length} of {library.length} dimensions</div>
          </section>
      ) : editorIssue ? (
        <section className="rounded-2xl border border-zinc-200 bg-surface p-5 sm:p-6">
          <Badge color="zinc">Advanced definition</Badge>
          <h2 ref={stageHeading} tabIndex={-1} className="mt-4 text-lg font-semibold text-zinc-950">This definition is available for inspection</h2>
          <p className="mt-2 max-w-2xl text-sm leading-6 text-zinc-600">{editorIssue} To preserve its behavior, this definition cannot be changed here. It can still be managed through the dimensions API.</p>
          <Button className="mt-5" color="brand" href={explorerHref(editingName)}>Explore saved dimension</Button>
          <details className="mt-6 rounded-xl border border-zinc-200 bg-zinc-50 p-4">
            <summary className="text-sm font-medium text-zinc-700">View saved definition</summary>
            <pre tabIndex={0} aria-label="Saved dimension definition" className="mt-4 max-h-96 overflow-auto whitespace-pre-wrap break-all text-xs leading-6 text-zinc-600">{JSON.stringify(inspectedDefinition, null, 2)}</pre>
          </details>
        </section>
      ) : (
        <>
          <ol aria-label="Dimension workflow" className="grid grid-cols-3 gap-2 rounded-xl border border-zinc-200 bg-surface p-3 sm:gap-4 sm:p-4">
            {[['Define', 'Choose rules'], ['Test', 'Preview real costs'], ['Apply', 'Use in Explorer']].map(([label, description], index) => {
              const active = step === 'define' ? index === 0 : tested ? index === 2 : index === 1
              const completed = step === 'preview' && (index === 0 || (index === 1 && tested))
              return <li key={label} aria-current={active ? 'step' : undefined} className={`flex min-w-0 items-center gap-2 rounded-lg px-1 py-2 sm:px-3 ${active ? 'bg-brand-50 text-brand-900' : 'text-zinc-500'}`}><span aria-hidden="true" className={`flex size-7 shrink-0 items-center justify-center rounded-full text-xs font-semibold ${active || completed ? 'bg-action text-on-action' : 'bg-zinc-100 text-zinc-500'}`}>{completed ? '✓' : index + 1}</span><span><span className="block text-sm font-semibold">{label}</span><span className="hidden text-xs sm:block">{description}</span></span></li>
            })}
          </ol>
          {step === 'define' ? (
            <div className="grid items-start gap-6 xl:grid-cols-[minmax(0,1fr)_16rem]">
              <section className="min-w-0 rounded-2xl border border-zinc-200 bg-surface p-5 sm:p-6">
                <h2 ref={stageHeading} tabIndex={-1} className="text-lg font-semibold text-zinc-950">Define {draft.type === 'allocation' ? 'the allocation' : 'the grouping'}</h2>
                <p className="mt-1 text-sm text-zinc-500">{draft.type === 'allocation' ? 'Choose who owns direct spend, then define the shared costs to distribute.' : 'Give the dimension a name, then decide how matching costs should be grouped.'}</p>
                <fieldset disabled={Boolean(busy)} className="mt-6 min-w-0 space-y-6">
                  <div className="grid gap-4 sm:grid-cols-2">
                    <Field>
                      <Label>Display label</Label>
                      <Input value={draft.label} placeholder="Business unit" onChange={(event) => setDraft((current) => ({ ...current, label: event.target.value }))} />
                      <p className="mt-1.5 text-xs text-zinc-500">The name your team sees in Cost Explorer.</p>
                    </Field>
                    <Field>
                      <Label>Name</Label>
                      <Input value={draft.name} disabled={Boolean(editingName)} placeholder="business_unit" onChange={(event) => setDraft((current) => ({ ...current, name: event.target.value }))} />
                      <p className="mt-1.5 text-xs text-zinc-500">{editingName ? 'This identifier stays fixed for saved dimensions.' : 'Unique identifier, such as business_unit.'}</p>
                    </Field>
                  </div>
                  {draft.type === 'allocation' ? (
                    <div className="space-y-4">
                      <Field>
                        <Label>Base grouping dimension</Label>
                        <Select value={draft.allocation.base_dimension} onChange={(event) => setDraft((current) => ({ ...current, allocation: { ...current.allocation, base_dimension: event.target.value } }))}>
                          <option value="">Select the dimension that owns attributable spend</option>
                          {baseDimensions.map((dimension) => <option key={dimension.name} value={dimension.name}>{dimension.label || dimension.name}</option>)}
                        </Select>
                      </Field>
                      <p className="rounded-lg bg-zinc-50 p-3 text-sm text-zinc-600">Costs outside these shared pools keep their owner from the base dimension. Each cost is allocated by the first pool it matches.</p>
                      {draft.allocation.rules.map((rule, ruleIndex) => (
                        <AllocationRuleEditor key={ruleIndex} index={ruleIndex} rule={rule} fields={fields} streams={streams} canRemove={draft.allocation.rules.length > 1}
                          onPatch={(patch) => patchAllocationRule(ruleIndex, patch)}
                          onPatchCondition={(key, conditionIndex, patch) => patchAllocationCondition(ruleIndex, key, conditionIndex, patch)}
                          onRemove={() => setDraft((current) => ({ ...current, allocation: { ...current.allocation, rules: current.allocation.rules.filter((_, index) => index !== ruleIndex) } }))} />
                      ))}
                      <Button outline onClick={() => setDraft((current) => ({ ...current, allocation: { ...current.allocation, rules: [...current.allocation.rules, blankAllocationRule(fields[0]?.value || '')] } }))}>Add shared-cost pool</Button>
                    </div>
                  ) : (
                    <div className="space-y-4">
                      {draft.rules.map((rule, ruleIndex) => (
                        <RuleEditor key={ruleIndex} index={ruleIndex} rule={rule} fields={fields} canRemove={draft.rules.length > 1} canMoveUp={ruleIndex > 0} canMoveDown={ruleIndex < draft.rules.length - 1}
                          onPatch={(patch) => patchRule(ruleIndex, patch)}
                          onPatchCondition={(conditionIndex, patch) => patchCondition(ruleIndex, conditionIndex, patch)}
                          onRemoveCondition={(conditionIndex) => removeCondition(ruleIndex, conditionIndex)}
                          onRemove={() => setDraft((current) => ({ ...current, rules: current.rules.filter((_, index) => index !== ruleIndex) }))}
                          onMoveUp={() => moveRule(ruleIndex, -1)} onMoveDown={() => moveRule(ruleIndex, 1)} />
                      ))}
                      <Button outline onClick={() => setDraft((current) => ({ ...current, rules: [...current.rules, blankRule(fields[0]?.value || '')] }))}>Add grouping rule</Button>
                    </div>
                  )}
                  <Field>
                    <Label>Fallback bucket</Label>
                    <Input value={draft.fallback} placeholder="Unallocated" onChange={(event) => setDraft((current) => ({ ...current, fallback: event.target.value }))} />
                    <p className="mt-1.5 text-xs text-zinc-500">Where costs go when no rule can assign them.</p>
                  </Field>
                </fieldset>
                <div className="mt-6 flex flex-wrap items-center gap-3 border-t border-zinc-100 pt-5">
                  <Button color="brand" disabled={Boolean(busy)} onClick={validateDraft}>{busy === 'validate' ? 'Checking rules…' : 'Continue to preview'}</Button>
                  <span className="text-xs text-zinc-500">Checks your definition. No changes are saved.</span>
                </div>
              </section>
              <aside className="space-y-4 rounded-xl bg-zinc-100/70 p-5 text-sm text-zinc-600">
                <h2 className="font-semibold text-zinc-900">A clear path to useful costs</h2>
                <p>{draft.type === 'allocation' ? 'Start with one shared service, such as a networking pool. Choose the recipients and a distribution method.' : 'For example: when the Team tag equals “platform”, group those costs under “Platform”.'}</p>
                <p>Rules run from top to bottom. Put specific matches before broader ones.</p>
                <p>Next, preview the resulting buckets against your cost data before applying the definition.</p>
                {requestedSource && !editingName ? <p className="break-all rounded-lg bg-brand-50 p-2 text-xs text-brand-800">Started from {requestedSource}</p> : null}
              </aside>
            </div>
          ) : (
            <div className="space-y-5">
              <section className="rounded-2xl border border-zinc-200 bg-surface p-5 sm:p-6">
                <div className="flex flex-wrap items-start justify-between gap-3">
                  <div><h2 ref={stageHeading} tabIndex={-1} className="text-lg font-semibold text-zinc-950">Preview {candidate.label || candidate.name}</h2><p className="mt-1 text-sm text-zinc-500">Check the distribution and fallback costs for a representative period.</p></div>
                  <Button outline disabled={Boolean(busy)} onClick={() => { setStep('define'); setNotice(null) }}>Back to definition</Button>
                </div>
                <fieldset disabled={Boolean(busy)} className="mt-5 grid min-w-0 gap-4 sm:grid-cols-2 lg:grid-cols-[1fr_1fr_auto]">
                  <Field><Label>Test from</Label><Input type="date" value={start} onChange={(event) => setStart(event.target.value)} /></Field>
                  <Field><Label>Test until (exclusive)</Label><Input type="date" value={end} onChange={(event) => setEnd(event.target.value)} /></Field>
                  <div className="flex items-end"><Button color="brand" disabled={Boolean(busy) || Boolean(rangeError)} onClick={testDraft}>{busy === 'preview' ? 'Testing costs…' : 'Test on cost data'}</Button></div>
                </fieldset>
                <p className="mt-3 text-xs text-zinc-500">Start date is included; end date is excluded. These dates limit the preview only.</p>
                {rangeError ? <p role="alert" className="mt-2 text-sm text-red-700">{rangeError}</p> : null}
              </section>
              {preview && !tested ? <Notice notice={{ type: 'warning', text: 'The draft or dates have changed. These results are from the previous test. Test again before saving the draft.' }} /> : null}
              {preview ? <Preview dimension={previewContext.dimension} preview={preview} start={previewContext.start} end={previewContext.end} /> : (
                <section className="rounded-2xl border border-dashed border-zinc-300 bg-surface/60 px-6 py-12 text-center">
                  <h3 className="font-semibold text-zinc-900">See the impact before saving a draft</h3>
                  <p className="mx-auto mt-2 max-w-md text-sm text-zinc-500">Run a test to see cost buckets, matched records, and any costs assigned to your fallback.</p>
                </section>
              )}
              <section className="flex flex-wrap items-center justify-between gap-4 rounded-2xl border border-zinc-200 bg-surface p-5 sm:p-6">
                <div className="max-w-xl"><h2 className="font-semibold text-zinc-950">{tested ? preview.summary.total_records === 0 ? 'Preview completed with no cost records' : 'Ready to save a draft?' : 'Save a draft after testing'}</h2><p className="mt-1 text-sm text-zinc-500">{!(access.can_edit ?? access.can_write) ? 'You can review the preview here. Editor access is required to save a draft.' : tested ? preview.summary.total_records === 0 ? 'This test could not show how the rules distribute spend. Try a wider period, or save the draft with this limitation.' : 'Save a draft, then validate its results and promote it to make the dimension available. Users and agents can use the same workflow.' : 'A successful test of the current draft and date range is required before saving the draft.'}</p></div>
                <div className="flex flex-wrap gap-2"><Button color="brand" disabled={!(access.can_edit ?? access.can_write) || !tested || Boolean(busy) || !previewedHash} onClick={applyDraft}>{busy === 'apply' ? 'Saving draft…' : 'Save draft'}</Button>{editingName ? <Button outline href={explorerHref(editingName)}>Open in Explorer</Button> : null}</div>
              </section>
            </div>
          )}
        </>
      )}
      <Dialog open={discardDialogOpen} onClose={() => setDiscardDialogOpen(false)} initialFocus={keepEditingButton} size="sm">
        <DialogTitle>Discard draft changes?</DialogTitle>
        <DialogDescription>Your changes and preview will be lost. {editingName ? 'The saved dimension will stay unchanged.' : 'This draft has not been saved.'}</DialogDescription>
        <DialogActions>
          <Button ref={keepEditingButton} outline onClick={() => setDiscardDialogOpen(false)}>Keep editing</Button>
          <Button color="red" onClick={leaveEditor}>Discard changes</Button>
        </DialogActions>
      </Dialog>
    </div>
  )
}

function Notice({ notice }) {
  const error = notice.type === 'error'
  const warning = notice.type === 'warning'
  return (
    <div role={error ? 'alert' : 'status'} className={`rounded-xl px-4 py-3 text-sm ring-1 ${error ? 'bg-red-50 text-red-700 ring-red-200' : warning ? 'bg-amber-50 text-amber-800 ring-amber-200' : 'bg-brand-50 text-brand-800 ring-brand-200'}`}>
      {notice.text}
      {notice.href ? <Button className="ml-2" plain href={notice.href}>Open in Explorer</Button> : null}
    </div>
  )
}

function RuleEditor({ index, rule, fields, canRemove, canMoveUp, canMoveDown, onPatch, onPatchCondition, onRemoveCondition, onRemove, onMoveUp, onMoveDown }) {
  return (
    <div className="rounded-xl border border-zinc-200 p-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-2">
          <Badge color="teal">Rule {index + 1}</Badge>
          <span className="text-xs text-zinc-500">All conditions must match</span>
        </div>
        <div className="flex gap-1">
          <Button plain aria-label={`Move rule ${index + 1} up`} disabled={!canMoveUp} onClick={onMoveUp}>↑</Button>
          <Button plain aria-label={`Move rule ${index + 1} down`} disabled={!canMoveDown} onClick={onMoveDown}>↓</Button>
          {canRemove ? <Button plain onClick={onRemove}>Remove rule</Button> : null}
        </div>
      </div>

      <div className="mt-4 space-y-3">
        {rule.conditions.map((condition, conditionIndex) => (
          <ConditionEditor
            key={conditionIndex}
            condition={condition}
            fields={fields}
            canRemove={rule.conditions.length > 1}
            onPatch={(patch) => onPatchCondition(conditionIndex, patch)}
            onRemove={() => onRemoveCondition(conditionIndex)}
          />
        ))}
        <Button plain onClick={() => onPatch({ conditions: [...rule.conditions, blankCondition(fields[0]?.value || '')] })}>+ AND condition</Button>
      </div>

      <div className="mt-4 grid gap-3 md:grid-cols-2">
        <Field>
          <Label>When matched</Label>
          <Select value={rule.resultMode || 'fixed'} onChange={(event) => onPatch({ resultMode: event.target.value })}>
            <option value="fixed">Assign a fixed element</option>
            <option value="source">Use the value from a field or tag</option>
          </Select>
        </Field>
        {rule.resultMode === 'source' ? (
          <Field>
            <Label>Element name comes from</Label>
            <Select value={rule.valueFrom || ''} onChange={(event) => onPatch({ valueFrom: event.target.value })}>
              <option value="">Select a source</option>
              <FieldOptions fields={fields} />
            </Select>
          </Field>
        ) : (
          <Field>
            <Label>Element name</Label>
            <Input value={rule.value} placeholder="Platform" onChange={(event) => onPatch({ value: event.target.value })} />
          </Field>
        )}
      </div>
    </div>
  )
}

function AllocationRuleEditor({ index, rule, fields, streams, canRemove, onPatch, onPatchCondition, onRemove }) {
  function removeCondition(key, conditionIndex) {
    onPatch({ [key]: rule[key].filter((_, index) => index !== conditionIndex) })
  }

  function addCondition(key) {
    onPatch({ [key]: [...rule[key], blankCondition(fields[0]?.value || '')] })
  }

  const selectedStream = streams.find((stream) => stream.name === rule.stream)
  return (
    <div className="rounded-xl border border-zinc-200 bg-zinc-50/50 p-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-2">
          <Badge color="teal">Shared pool {index + 1}</Badge>
          <span className="text-xs text-zinc-500">A cost row is allocated by the first pool it matches</span>
        </div>
        {canRemove ? <Button plain onClick={onRemove}>Remove pool</Button> : null}
      </div>

      <Field className="mt-4">
        <Label>Pool name</Label>
        <Input value={rule.name} placeholder="Shared networking" onChange={(event) => onPatch({ name: event.target.value })} />
      </Field>

      <div className="mt-4">
        <div className="text-sm font-medium text-zinc-950">Which costs are shared?</div>
        <p className="mb-3 text-xs text-zinc-500">Match SaaS subscriptions, networking, databases, or untagged infrastructure using FOCUS fields and tags.</p>
        <div className="space-y-3">
          {rule.conditions.map((condition, conditionIndex) => (
            <ConditionEditor
              key={conditionIndex}
              condition={condition}
              fields={fields}
              canRemove={rule.conditions.length > 1}
              onPatch={(patch) => onPatchCondition('conditions', conditionIndex, patch)}
              onRemove={() => removeCondition('conditions', conditionIndex)}
            />
          ))}
          <Button plain onClick={() => addCondition('conditions')}>+ AND shared-cost condition</Button>
        </div>
      </div>

      <div className="mt-5 grid gap-4 md:grid-cols-2">
        <Field>
          <Label>Allocation method</Label>
          <Select value={rule.method} onChange={(event) => onPatch({ method: event.target.value })}>
            <option value="even">Even across recipients</option>
            <option value="proportional">Proportional to attributable spend</option>
            <option value="telemetry">Proportional to telemetry usage</option>
          </Select>
        </Field>
        {rule.method === 'telemetry' ? (
          <Field>
            <Label>Telemetry stream</Label>
            <Select value={rule.stream} onChange={(event) => onPatch({ stream: event.target.value })}>
              <option value="">Select an allocation stream</option>
              {streams.map((stream) => <option key={stream.name} value={stream.name}>{stream.name} · {stream.status}</option>)}
            </Select>
          </Field>
        ) : null}
      </div>

      {rule.method === 'telemetry' ? (
        <div className={`mt-3 rounded-lg p-3 text-sm ring-1 ${selectedStream?.status === 'available' ? 'bg-emerald-50 text-emerald-800 ring-emerald-200' : 'bg-amber-50 text-amber-800 ring-amber-200'}`}>
          {selectedStream ? `${selectedStream.record_count} active measurements · ${selectedStream.granularity} · ${selectedStream.status}` : 'Create or ingest a telemetry stream through the allocation-stream API before testing this draft.'}
        </div>
      ) : null}

      {rule.method === 'proportional' ? (
        <div className="mt-5">
          <div className="text-sm font-medium text-zinc-950">Weighting basis</div>
          <p className="mb-3 text-xs text-zinc-500">By default, CostTorch uses all attributable effective cost outside every shared pool. Add conditions to use a narrower cost driver.</p>
          <div className="space-y-3">
            {rule.basisConditions.map((condition, conditionIndex) => (
              <ConditionEditor
                key={conditionIndex}
                condition={condition}
                fields={fields}
                canRemove
                onPatch={(patch) => onPatchCondition('basisConditions', conditionIndex, patch)}
                onRemove={() => removeCondition('basisConditions', conditionIndex)}
              />
            ))}
            <Button plain onClick={() => addCondition('basisConditions')}>+ Narrow the weighting basis</Button>
          </div>
        </div>
      ) : null}

      <div className="mt-5 grid gap-4 md:grid-cols-2">
        <Field>
          <Label>Only these recipients (optional)</Label>
          <Input value={rule.include} placeholder="checkout, search" onChange={(event) => onPatch({ include: event.target.value })} />
        </Field>
        <Field>
          <Label>Exclude recipients (optional)</Label>
          <Input value={rule.exclude} placeholder="Unallocated, sandbox" onChange={(event) => onPatch({ exclude: event.target.value })} />
        </Field>
      </div>
    </div>
  )
}

function ConditionEditor({ condition, fields, canRemove, onPatch, onRemove }) {
  const valueless = VALUELESS_OPERATORS.has(condition.op)
  return (
    <div className="grid gap-2 lg:grid-cols-[minmax(0,1.2fr)_minmax(0,1fr)_minmax(0,1.2fr)_auto]">
      <Select aria-label="Field" value={condition.column} onChange={(event) => onPatch({ column: event.target.value })}>
        <option value="">Select a field</option>
        <FieldOptions fields={fields} />
      </Select>
      <Select aria-label="Operator" value={condition.op} onChange={(event) => onPatch({ op: event.target.value, value: '' })}>
        {OPERATORS.map(([value, label]) => <option key={value} value={value}>{label}</option>)}
      </Select>
      <Input
        aria-label="Match value"
        disabled={valueless}
        value={valueless ? '' : condition.value}
        placeholder={LIST_OPERATORS.has(condition.op) ? 'AWS, Azure, GCP' : 'Value'}
        onChange={(event) => onPatch({ value: event.target.value })}
      />
      {canRemove ? <Button plain aria-label="Remove condition" onClick={onRemove}>×</Button> : <span />}
    </div>
  )
}

function FieldOptions({ fields }) {
  const groups = new Map()
  for (const field of fields) {
    if (!groups.has(field.group)) groups.set(field.group, [])
    groups.get(field.group).push(field)
  }
  return [...groups].map(([group, items]) => (
    <optgroup key={group} label={group}>
      {items.map((field) => <option key={field.value} value={field.value}>{field.label}</option>)}
    </optgroup>
  ))
}

function Preview({ dimension, preview, start, end }) {
  const summary = preview.summary
  const coverage = summary.total_records > 0 ? (summary.matched_records / summary.total_records) * 100 : 0
  return (
    <section className="min-w-0 overflow-hidden rounded-2xl border border-zinc-200 bg-surface">
      <div className="flex flex-wrap items-center justify-between gap-3 border-b border-zinc-950/5 p-4">
        <div>
          <h2 className="font-semibold text-zinc-950">Test results</h2>
          <p className="mt-1 text-sm text-zinc-500">{start} to {end} (exclusive) · Up to 100 result rows</p>
        </div>
        <div className="flex flex-wrap gap-2">
          {summary.total_records > 0 ? <Badge color={summary.matched_records === summary.total_records ? 'green' : 'amber'}>{coverage.toFixed(1)}% matched in returned records</Badge> : null}
          <Badge color="zinc">{fmtNum(summary.total_records)} returned records</Badge>
          <Badge color="zinc">{summary.buckets} buckets</Badge>
        </div>
      </div>
      {summary.total_records === 0 ? (
        <div className="px-6 py-10 text-center"><h3 className="font-semibold text-zinc-900">No cost records in this period</h3><p className="mt-2 text-sm text-zinc-500">Try a wider date range to see how the rules distribute your costs.</p></div>
      ) : <div className="px-5"><Table bleed dense className="[--gutter:1.25rem]" tabIndex={0} role="region" aria-label="Preview cost buckets">
        <TableHead>
          <TableRow>
            <TableHeader>{dimension.label || dimension.name}</TableHeader>
            <TableHeader className="text-right">Effective cost</TableHeader>
            <TableHeader className="text-right">Records</TableHeader>
          </TableRow>
        </TableHead>
        <TableBody>
          {preview.rows.map((row, index) => (
            <TableRow key={`${row[dimension.name]}-${index}`}>
              <TableCell>
                <span className="font-medium text-zinc-950">{row[dimension.name] ?? 'Null'}</span>
                {row[dimension.name] === dimension.fallback ? <Badge className="ml-2" color="amber">Fallback</Badge> : null}
              </TableCell>
              <TableCell className="text-right tabular-nums">{fmtMoney(row.effective_cost, row.billing_currency)}</TableCell>
              <TableCell className="text-right tabular-nums">{fmtNum(row.count)}</TableCell>
            </TableRow>
          ))}
        </TableBody>
      </Table></div>}
    </section>
  )
}
