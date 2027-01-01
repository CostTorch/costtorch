import { Button, Textarea } from '../ui/Controls.jsx'
import { useEffect, useRef, useState } from 'react'

import { proposalApi } from '../../lib/proposals.mjs'

export function Assistant({ record, onRecord, disabled }) {
  const [conversation, setConversation] = useState([])
  const [message, setMessage] = useState('')
  const [reply, setReply] = useState('')
  const [actions, setActions] = useState([])
  const [busy, setBusy] = useState(false)
  const abort = useRef(null)
  useEffect(() => () => abort.current?.abort(), [])
  useEffect(() => {
    const history = (record?.events || [])
      .filter((event) => event.event === 'conversation')
      .map((event) => event.detail)
    setConversation(
      history
        .map((detail) => ({
          request: detail.request,
          response: detail.question || detail.explanation,
        }))
        .slice(-12),
    )
    const last = history.at(-1)
    setReply(last?.question || last?.explanation || '')
    setActions(last?.actions || [])
  }, [record?.id])

  async function submit(e) {
    e.preventDefault()
    setBusy(true)
    setReply('')
    setActions([])
    abort.current = new AbortController()
    try {
      const result = await proposalApi(
        '/assistant',
        {
          message,
          conversation,
          change_set_id: record?.id || null,
          expected_revision: record?.revision || null,
        },
        abort.current.signal,
      )
      setReply(result.question || result.explanation)
      setActions(result.actions || [])
      setConversation((items) =>
        [
          ...items,
          { request: message, response: result.question || result.explanation },
        ].slice(-12),
      )
      if (result.change_set) {
        onRecord(result.change_set)
        setMessage('')
      }
    } catch (e) {
      if (e.name !== 'AbortError') setReply(e.message)
    } finally {
      setBusy(false)
    }
  }

  return (
    <form
      onSubmit={submit}
      className="rounded-2xl border border-brand-200 bg-brand-50/40 p-5 space-y-3"
    >
      <h2 className="font-semibold">Describe your analysis</h2>
      <p className="text-sm text-zinc-600">
        Ask for a breakdown or refine the rules. Your draft stays separate from
        published costs.
      </p>
      <label className="sr-only" htmlFor="analysis-request">
        Analysis request
      </label>
      <Textarea
        id="analysis-request"
        placeholder="Show weekly costs by product. Use the product tag and put untagged costs in Unassigned."
        value={message}
        onChange={(e) => setMessage(e.target.value)}
        disabled={disabled || busy}
        rows={3}
      />
      <div className="flex flex-wrap gap-2">
        <Button
          type="submit"
          color="brand"
          disabled={disabled || busy || !message.trim()}
        >
          {busy ? 'Preparing draft…' : 'Ask assistant'}
        </Button>
        {busy ? (
          <Button outline type="button" onClick={() => abort.current?.abort()}>
            Cancel
          </Button>
        ) : null}
      </div>
      {reply ? (
        <p role="status" className="text-sm whitespace-pre-wrap">
          {reply}
        </p>
      ) : null}
      {actions.length ? (
        <ul
          className="space-y-1 text-xs text-zinc-600"
          aria-label="Assistant activity"
        >
          {actions.map((action, index) => (
            <li key={index}>
              {{
                preview_query: 'Previewed data',
                save_proposal: 'Saved draft',
                validate_proposal: 'Validated draft',
              }[action.tool] || 'Checked draft'}
              {action.success
                ? action.validation_status
                  ? ` · ${action.validation_status === 'passed' ? 'validation passed' : action.validation_status === 'running' ? 'validation running' : 'validation needs attention'}`
                  : ' · completed'
                : ' · needs attention'}
            </li>
          ))}
        </ul>
      ) : null}
    </form>
  )
}
