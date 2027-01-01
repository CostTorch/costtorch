import { Button, Input } from '../ui/Controls.jsx'
import { useEffect, useRef, useState } from 'react'


export function CopyViewLink({ search }) {
  const [feedback, setFeedback] = useState(null)
  const fallbackInput = useRef(null)
  const currentFeedback = search === feedback?.search ? feedback : null

  useEffect(() => {
    if (!currentFeedback?.manualLink) return
    fallbackInput.current?.focus()
    fallbackInput.current?.select()
  }, [currentFeedback])

  async function copyLink() {
    const link = new URL(search, window.location.href).href
    try {
      await navigator.clipboard.writeText(link)
      setFeedback({ search })
    } catch {
      setFeedback({ search, manualLink: link })
    }
  }

  return (
    <div className="space-y-2 border-b border-zinc-100 px-4 py-3">
      <Button outline disabled={!search} onClick={copyLink}>
        <svg data-slot="icon" viewBox="0 0 20 20" fill="none" aria-hidden="true">
          <path d="M8.5 11.5l3-3m-5 2a3.5 3.5 0 0 1 0-5l2-2a3.54 3.54 0 0 1 5 0m0 6a3.5 3.5 0 0 1 0 5l-2 2a3.54 3.54 0 0 1-5 0" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" />
        </svg>
        Copy view link
      </Button>
      <p className="text-xs text-zinc-500">Anyone with access to this workspace can reopen these settings.</p>
      <div role="status" className="text-xs font-medium text-brand-800">
        {currentFeedback && (currentFeedback.manualLink ? 'Copy the selected link.' : 'View link copied.')}
      </div>
      {currentFeedback?.manualLink ? <Input ref={fallbackInput} aria-label="View link" readOnly value={currentFeedback.manualLink} /> : null}
    </div>
  )
}
