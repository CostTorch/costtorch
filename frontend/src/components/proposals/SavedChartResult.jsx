import { useId } from 'react'
import { CostChart } from '../explorer/CostChart.jsx'

export function ResultTable({ rows = [] }) {
  if (!rows.length) {
    return (
      <p className="py-4 text-sm text-zinc-500">
        No matching records in this scope. Try a wider period.
      </p>
    )
  }
  const columns = Object.keys(rows[0])
  return (
    <div className="overflow-x-auto">
      <table className="w-full text-left text-sm">
        <thead>
          <tr>
            {columns.map((c) => (
              <th className="border-b p-2 font-medium" key={c}>
                {c.replaceAll('_', ' ')}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {rows.slice(0, 100).map((r, i) => (
            <tr key={i}>
              {columns.map((c) => (
                <td
                  className="border-b border-zinc-100 p-2 tabular-nums"
                  key={c}
                >
                  {r[c] == null ? '—' : String(r[c])}
                </td>
              ))}
            </tr>
          ))}
        </tbody>
      </table>
      {rows.length > 100 ? (
        <p className="p-2 text-xs text-zinc-500">
          Showing 100 of {rows.length} result rows.
        </p>
      ) : null}
    </div>
  )
}

export function SavedChartResult({ chart, result }) {
  const descriptionId = useId()
  const spec = result?.query || chart.spec
  return (
    <div className="min-w-0 space-y-3">
      <h3 className="font-semibold break-words">{chart.title}</h3>
      <p id={descriptionId} className="text-xs text-zinc-500">
        {spec.time_range.start} to {spec.time_range.end} ·{' '}
        {spec.metrics.join(', ')} · {result?.row_count ?? 0} result rows
      </p>
      {chart.kind !== 'table' && result?.rows ? (
        <CostChart
          descriptionId={descriptionId}
          rows={result.rows}
          controls={{
            groupBy: spec.dimensions[0],
            metric: spec.metrics[0],
            start: spec.time_range.start,
            end: spec.time_range.end,
            granularity: spec.time_range.granularity,
          }}
          dimensionLabel={spec.dimensions[0] || 'All costs'}
          metricLabel={spec.metrics[0]}
          onDrilldown={() => {}}
          loading={false}
          onReset={() => {}}
          onRetry={() => {}}
        />
      ) : null}
      <ResultTable rows={result?.rows} />
      {result?.coverage?.some((c) => ['partial', 'missing'].includes(c.status)) ? (
        <p className="text-sm text-amber-800">
          Some metric inputs are missing. Review coverage before using these results.
        </p>
      ) : null}
    </div>
  )
}
