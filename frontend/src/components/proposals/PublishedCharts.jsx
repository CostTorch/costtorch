import { Heading } from '../ui/Data.jsx'
import { useEffect, useState } from 'react'
import { Link, useParams } from 'react-router-dom'

import { prettyCol } from '../../lib/format.mjs'
import { proposalApi } from '../../lib/proposals.mjs'
import { SavedChartResult } from './SavedChartResult.jsx'

export function PublishedCharts() {
  const [charts, setCharts] = useState(null)
  const [error, setError] = useState('')
  useEffect(() => {
    proposalApi('/charts').then(setCharts).catch((error) => setError(error.message))
  }, [])
  return (
    <div className="space-y-5">
      <Link className="text-sm text-brand-700" to="/explore">← Cost Explorer</Link>
      <Heading>Published charts</Heading>
      {error && <p role="alert">{error}</p>}
      {!charts && !error && <p role="status">Loading charts…</p>}
      {charts?.length === 0 && <p className="text-sm text-zinc-600">No charts have been published to this workspace yet.</p>}
      <div className="grid gap-3 md:grid-cols-2">
        {charts?.map((chart) => (
          <Link key={chart.name} to={`/charts/${encodeURIComponent(chart.name)}`}
            className="group flex items-center justify-between gap-4 rounded-xl border border-zinc-200 bg-surface p-5 hover:border-brand-600">
            <div className="min-w-0">
              <h2 className="wrap-anywhere font-semibold">{chart.title}</h2>
              <p className="mt-1 text-sm text-zinc-600">{[...chart.spec.metrics, ...chart.spec.dimensions].map(prettyCol).join(' · ')}</p>
            </div>
            <span className="text-brand-700" aria-hidden="true">→</span>
          </Link>
        ))}
      </div>
    </div>
  )
}

export function PublishedChart() {
  const { name } = useParams()
  const [chart, setChart] = useState(null)
  const [result, setResult] = useState(null)
  const [error, setError] = useState('')
  useEffect(() => {
    let live = true
    proposalApi(`/charts/${encodeURIComponent(name)}/result`)
      .then(({ chart, result }) => {
        if (live) {
          setChart(chart)
          setResult(result)
        }
      })
      .catch((e) => {
        if (live) setError(e.message)
      })
    return () => {
      live = false
    }
  }, [name])
  return (
    <div className="space-y-5">
      <Link className="text-brand-700 text-sm" to="/charts">
        ← Published charts
      </Link>
      {error ? (
        <p role="alert">{error}</p>
      ) : chart && result ? (
        <SavedChartResult chart={chart} result={result} />
      ) : (
        <p role="status">Loading published analysis…</p>
      )}
    </div>
  )
}
