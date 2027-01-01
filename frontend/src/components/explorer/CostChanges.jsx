import { useMemo } from 'react'

import { rankChanges } from '../../lib/comparison.mjs'
import { absoluteDecimal, compareDecimals, percentageDecimal } from '../../lib/decimal.mjs'
import { formatCostChange, metricCurrency } from '../../lib/format.mjs'

export function CostChanges({ rows, controls, dimensionLabel, onDetail }) {
  const { groupBy, metric } = controls
  const { increases, decreases } = useMemo(() => rankChanges(rows, metric), [rows, metric])
  if (!groupBy || (!increases.length && !decreases.length)) return null

  // A common scale preserves relative magnitude across both directions.
  const amounts = [...increases, ...decreases].map((row) => absoluteDecimal(row[`${metric}_delta`]))
  const maximum = amounts.reduce((max, amount) => compareDecimals(amount, max) > 0 ? amount : max)

  return (
    <section aria-labelledby="cost-changes" className="panel flex min-w-0 flex-col overflow-hidden">
      <header className="px-5 pt-4 pb-2">
        <h2 id="cost-changes" className="text-[1.0625rem] font-semibold text-zinc-950">Largest changes</h2>
        <p className="text-sm text-zinc-600">By {dimensionLabel.toLowerCase()} · compared with prior period</p>
      </header>
      <div className="grid gap-3 px-5 pb-3 sm:grid-cols-2 xl:grid-cols-1">
        <ChangeList maximum={maximum} title="Increases" rows={increases} controls={controls} onDetail={onDetail} amountClass="text-rose-700" />
        <ChangeList maximum={maximum} title="Decreases" rows={decreases} controls={controls} onDetail={onDetail} amountClass="text-emerald-700" />
      </div>
      <p className="mt-auto border-t border-zinc-100 px-5 py-3 text-xs text-zinc-600">Only groups with values in both periods are ranked.</p>
    </section>
  )
}

function ChangeList({ maximum, title, rows, controls, onDetail, amountClass }) {
  const { groupBy, metric } = controls
  return (
    <div className="min-w-0">
      <h3 className="text-xs font-semibold text-zinc-600">{title}</h3>
      {rows.length ? (
        <ul className="mt-1 space-y-1">
          {rows.map((row) => {
            const value = row[groupBy]
            const label = value == null ? 'Unassigned' : value === '' ? 'Empty value' : String(value)
            const amount = formatCostChange(row[`${metric}_delta`], metricCurrency(row, metric))
            const width = percentageDecimal(absoluteDecimal(row[`${metric}_delta`]), maximum, 2)
            return (
              <li key={JSON.stringify(value ?? null)}>
                <button type="button" title={label} aria-label={`Inspect ${label} change, ${amount}`} aria-haspopup="dialog" onClick={() => onDetail(row)} className="group block w-full rounded py-1 text-left text-sm hover:bg-zinc-50 focus-visible:outline-2 focus-visible:outline-brand-700">
                  <span className="flex items-baseline justify-between gap-2">
                    <span className="truncate font-medium text-zinc-950 group-hover:underline">{label}</span>
                    <span title={amount} className={`max-w-[60%] shrink-0 truncate text-right font-semibold tabular-nums ${amountClass}`}>{amount}</span>
                  </span>
                  <span className="mt-1.5 block h-1 rounded-full bg-zinc-100">
                    <span className={`block h-full rounded-full opacity-75 ${amountClass}`} style={{ width: `${width}%`, backgroundColor: 'currentColor' }} />
                  </span>
                </button>
              </li>
            )
          })}
        </ul>
      ) : <p className="pt-1 text-sm text-zinc-500">No comparable {title.toLowerCase()}</p>}
    </div>
  )
}
