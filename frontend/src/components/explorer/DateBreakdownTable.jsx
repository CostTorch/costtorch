import { Button } from '../ui/Controls.jsx'
import { useMemo, useState } from 'react'

import { dateTableGroupLabel, dateTableValue, indexDateTable } from '../../lib/date-table.mjs'
import { fmtPeriod } from '../../lib/time.mjs'

const COLUMNS_PER_PAGE = 12

export function DateBreakdownTable({ rows, seriesRows, groupBy, dimensionLabel, metric, granularity, searching, loading, limitReached, renderGroup }) {
  const { periods, byGroup } = useMemo(() => indexDateTable(seriesRows, groupBy, granularity), [seriesRows, groupBy, granularity])
  const [page, setPage] = useState(0)
  const lastPage = Math.max(0, Math.ceil(periods.length / COLUMNS_PER_PAGE) - 1)
  const currentPage = Math.min(page, lastPage)
  const end = periods.length - currentPage * COLUMNS_PER_PAGE
  const start = Math.max(0, end - COLUMNS_PER_PAGE)
  const columns = periods.slice(start, end)
  const empty = searching ? 'No rows match your search.' : 'No dated costs match this view.'

  if (loading || columns.length === 0 || rows.length === 0) {
    return <p role="status" className="px-5 py-10 text-center text-sm text-zinc-500">{loading ? 'Updating results…' : empty}</p>
  }

  return (
    <>
      <div className="space-y-1 border-b border-zinc-100 px-5 py-3 text-xs leading-5 text-zinc-600">
        <p>The table shows reported periods. Dashes indicate unavailable values. CSV exports the period summary.</p>
        {limitReached ? <p role="note" className="font-medium text-amber-800">The date query reached its row limit. Some dates or groups may be missing. Narrow the date range or add filters to see more detail.</p> : null}
      </div>
      {lastPage > 0 ? (
        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-zinc-100 px-5 py-2">
          <p aria-live="polite" className="text-xs text-zinc-600">Date columns {start + 1}–{end} of {periods.length}</p>
          <div className="flex gap-1">
            <Button plain disabled={currentPage === lastPage} onClick={() => setPage(currentPage + 1)}>Older dates</Button>
            <Button plain disabled={currentPage === 0} onClick={() => setPage(currentPage - 1)}>Newer dates</Button>
          </div>
        </div>
      ) : null}
      <div tabIndex={0} aria-label="Scrollable cost breakdown by date" role="region" className="max-h-[70vh] max-w-full overflow-auto focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-brand-700">
        <table className="min-w-full text-left text-sm" aria-label="Cost breakdown by date" aria-describedby="results-table-description">
          <thead className="text-zinc-600">
            <tr>
              <th scope="col" className="sticky top-0 left-0 z-20 border-b border-zinc-200 bg-zinc-50 px-4 py-3 font-medium">{groupBy ? dimensionLabel : 'Scope'}</th>
              {columns.map((period) => (
                <th scope="col" className="sticky top-0 z-10 border-b border-zinc-200 bg-zinc-50 px-4 py-3 text-right font-medium whitespace-nowrap" key={period}>
                  <time dateTime={period} title={period}>{fmtPeriod(period, granularity)}</time>
                </th>
              ))}
            </tr>
          </thead>
          <tbody className="text-zinc-800">
            {rows.map((row) => {
              const group = groupBy ? row[groupBy] ?? null : null
              const label = dateTableGroupLabel(row, groupBy)
              const observations = byGroup.get(group)
              return (
                <tr key={JSON.stringify(group)} className="border-b border-zinc-100 last:border-b-0">
                  <th scope="row" className="sticky left-0 z-10 min-w-24 max-w-40 truncate bg-surface px-4 py-2.5 font-medium sm:max-w-56" title={label}>{renderGroup(group, label)}</th>
                  {columns.map((period) => {
                    const value = dateTableValue(observations?.get(period), metric)
                    return (
                      <td key={period} className="px-4 py-2.5 text-right tabular-nums">
                        {value === null ? <><span aria-hidden="true" className="text-zinc-500">—</span><span className="sr-only">Unavailable</span></> : <span className="block max-w-48 truncate" title={value}>{value}</span>}
                      </td>
                    )
                  })}
                </tr>
              )
            })}
          </tbody>
        </table>
      </div>
    </>
  )
}
