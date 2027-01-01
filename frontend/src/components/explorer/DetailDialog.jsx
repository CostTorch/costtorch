import { Button } from '../ui/Controls.jsx'
import { DescriptionDetails, DescriptionList, DescriptionTerm } from '../ui/Data.jsx'
import { Dialog, DialogActions, DialogBody, DialogTitle } from '../ui/Dialog.jsx'
import { useEffect, useRef, useState } from 'react'

import { compareDecimals, roundDecimal } from '../../lib/decimal.mjs'
import { groupRowFields } from '../../lib/detail.mjs'
import { fmtNum, formatCost, formatCostChange } from '../../lib/format.mjs'
import { mobileComparisonFor } from '../../lib/results.mjs'
import { fmtPeriod } from '../../lib/time.mjs'

const DETAIL_DELTA_TONE = {
  positive: 'bg-red-50 text-red-700 ring-red-600/15',
  negative: 'bg-emerald-50 text-emerald-700 ring-emerald-600/15',
  neutral: 'bg-zinc-100 text-zinc-600 ring-zinc-500/10',
}

export function DetailDialog({ row, controls, compare, onClose }) {
  const [copied, setCopied] = useState(false)
  const copiedTimer = useRef(null)
  const rawDetails = useRef(null)
  const rawPre = useRef(null)
  const groups = groupRowFields(row, controls, Boolean(compare))
  const comparison = row ? mobileComparisonFor(row, controls.metric) : { tone: 'neutral' }

  useEffect(() => {
    setCopied(false)
  }, [row])

  useEffect(() => () => clearTimeout(copiedTimer.current), [])

  async function copyJson() {
    const raw = JSON.stringify(row, null, 2)
    try {
      if (!navigator.clipboard?.writeText) throw new Error('Clipboard unavailable')
      await navigator.clipboard.writeText(raw)
      setCopied(true)
      clearTimeout(copiedTimer.current)
      copiedTimer.current = setTimeout(() => setCopied(false), 2000)
    } catch {
      if (rawDetails.current) rawDetails.current.open = true
      requestAnimationFrame(() => {
        if (!rawPre.current) return
        const range = document.createRange()
        range.selectNodeContents(rawPre.current)
        const selection = window.getSelection()
        selection?.removeAllRanges()
        selection?.addRange(range)
      })
    }
  }

  return (
    <Dialog open={Boolean(row)} onClose={onClose} size="2xl">
      <DialogTitle>Cost result details</DialogTitle>
      <DialogBody className="space-y-6">
        <p className="text-sm text-zinc-500">Totals for {controls.start} → {controls.end} (end excluded).</p>
        <DetailSection title="Identity" fields={groups.identity} controls={controls} />
        <DetailSection
          title="Cost & comparison"
          fields={[...groups.cost, ...groups.comparison]}
          controls={controls}
          comparisonKeys={new Set(groups.comparison.map((field) => field.key))}
          tone={comparison.tone}
        />
        <DetailSection title="All fields" fields={groups.other} controls={controls} empty="No additional fields in this result." />

        <details ref={rawDetails} className="group rounded-xl border border-zinc-200 bg-zinc-50">
          <summary className="cursor-pointer list-none px-4 py-3 text-sm font-medium text-zinc-700 marker:hidden">
            <span className="flex items-center justify-between gap-3">
              Raw data (JSON)
              <svg viewBox="0 0 20 20" className="size-4 text-zinc-400 transition-transform group-open:rotate-180" aria-hidden="true"><path fill="currentColor" d="m5.72 7.72 1.06-1.06L10 9.88l3.22-3.22 1.06 1.06L10 12 5.72 7.72Z" /></svg>
            </span>
          </summary>
          <pre ref={rawPre} className="max-h-64 overflow-auto border-t border-zinc-200 bg-zinc-100 p-4 text-xs whitespace-pre-wrap break-all text-zinc-950">{JSON.stringify(row, null, 2)}</pre>
        </details>
      </DialogBody>
      <DialogActions>
        <Button outline onClick={copyJson}>
          <svg data-slot="icon" viewBox="0 0 20 20" aria-hidden="true"><path fill="currentColor" d="M6 2h9a2 2 0 0 1 2 2v9h-2V4H6V2Zm-3 4a2 2 0 0 1 2-2h7a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V6Zm2 0v10h7V6H5Z" /></svg>
          {copied ? 'Copied!' : 'Copy as JSON'}
        </Button>
        <Button onClick={onClose}>Close</Button>
      </DialogActions>
    </Dialog>
  )
}

function DetailSection({ title, fields, controls, comparisonKeys = new Set(), tone = 'neutral', empty }) {
  return (
    <section aria-labelledby={`detail-${title.toLowerCase().replaceAll(/[^a-z]+/g, '-')}`}>
      <div className="mb-2 flex items-center gap-2">
        <span className="size-1.5 rounded-full bg-brand-600" aria-hidden="true" />
        <h3 id={`detail-${title.toLowerCase().replaceAll(/[^a-z]+/g, '-')}`} className="text-xs font-semibold uppercase tracking-[0.12em] text-zinc-500">{title}</h3>
      </div>
      {fields.length ? (
        <DescriptionList className="rounded-xl border border-zinc-200 px-4">
          {fields.map((field) => (
            <DetailField key={field.key} field={field} controls={controls} comparison={comparisonKeys.has(field.key)} tone={tone} />
          ))}
        </DescriptionList>
      ) : <p className="rounded-xl border border-dashed border-zinc-200 px-4 py-3 text-sm text-zinc-500">{empty || 'No fields available.'}</p>}
    </section>
  )
}

function DetailField({ field, controls, comparison, tone }) {
  const emphasize = field.format === 'metric'
  const directional = field.format === 'delta' || field.format === 'percent'
  return (
    <>
      <DescriptionTerm>{field.label}</DescriptionTerm>
      <DescriptionDetails className="min-w-0">
        <span
          title={field.missing ? undefined : String(field.value)}
          className={`inline-flex max-w-full break-all tabular-nums ${emphasize ? 'font-semibold' : ''} ${directional ? `rounded-full px-2.5 py-1 text-xs font-semibold ring-1 ring-inset ${DETAIL_DELTA_TONE[tone]}` : ''}`}
        >
          {detailFieldValue(field, controls, comparison)}
        </span>
      </DescriptionDetails>
    </>
  )
}

function detailFieldValue(field, controls, comparison) {
  if (field.missing) return comparison ? 'No prior data' : '—'
  if (field.format === 'period') return fmtPeriod(field.value, controls.granularity)
  if (field.format === 'count') return fmtNum(field.value)
  if (field.format === 'metric') return formatCost(field.value, field.currency)
  if (field.format === 'delta') return formatCostChange(field.value, field.currency)
  if (field.format === 'percent') {
    return `${compareDecimals(field.value, '0') > 0 ? '+' : ''}${roundDecimal(field.value, 2)}%`
  }
  if (field.format === 'cost') return formatCost(field.value, field.currency)
  return String(field.value)
}
