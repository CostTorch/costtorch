import { Button } from '../ui/Controls.jsx'
import { Heading } from '../ui/Data.jsx'
import { useEffect, useState } from 'react'
import { Link, useNavigate } from 'react-router-dom'

import { DimensionTabs } from '../DimensionTabs.jsx'
import { useAccess } from '../../lib/access-context.jsx'
import { proposalApi } from '../../lib/proposals.mjs'

export function PublicationHistory() {
  const [releases, setReleases] = useState(null)
  const [error, setError] = useState('')
  const navigate = useNavigate()
  const access = useAccess()
  useEffect(() => {
    proposalApi('/releases').then(setReleases).catch((error) => setError(error.message))
  }, [])
  return (
    <div className="space-y-6">
      <Heading>Dimensions</Heading>
      <DimensionTabs />
      <h2 className="font-semibold">Publication history</h2>
      {error && <p role="alert">{error}</p>}
      {!releases && !error && <p role="status">Loading history…</p>}
      {releases?.length === 0 && <p className="text-sm text-zinc-600">No published changes yet.</p>}
      <div className="space-y-3">
        {releases?.map((release) => (
          <div
            key={release.id}
            className="flex flex-wrap items-center justify-between gap-3 rounded-xl border p-4"
          >
            <div>
              <Link
                className="font-medium text-brand-700"
                to={`/dimensions/drafts/${release.change_set_id}`}
              >
                Release {release.id}
              </Link>
              <p className="text-xs text-zinc-500">
                {release.actor} · {release.created_at}
              </p>
            </div>
            {access.can_edit ? (
              <Button
                outline
                onClick={async () => {
                  try {
                    const draft = await proposalApi(
                      `/releases/${release.id}/rollback`,
                      {},
                    )
                    navigate(`/dimensions/drafts/${draft.id}`)
                  } catch (e) {
                    setError(e.message)
                  }
                }}
              >
                Stage rollback
              </Button>
            ) : null}
          </div>
        ))}
      </div>
    </div>
  )
}
