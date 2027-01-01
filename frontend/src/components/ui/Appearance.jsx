import { useId } from 'react'
import { setAppearance, useAppearance } from '../../lib/appearance.mjs'

const choices = [
  ['system', 'System', <path d="M2 3.5h16v11H2zM10 15v2m-3 0h6" />],
  ['light', 'Light', <><circle cx="10" cy="10" r="3.8" /><path d="M10 1v2m0 14v2M1 10h2m14 0h2M3.6 3.6 5 5m10 10 1.4 1.4M3.6 16.4 5 15M15 5l1.4-1.4" /></>],
  ['dark', 'Dark', <path d="M17.6 12.2A8 8 0 0 1 7.8 2.4a8 8 0 1 0 9.8 9.8Z" />],
]

export function Appearance() {
  const name = useId()
  const value = useAppearance()
  return (
    <fieldset className="appearance-picker">
      <legend>Appearance</legend>
      <div className="flex flex-wrap gap-1 rounded-xl p-1">
        {choices.map(([id, text, icon]) => (
          <label key={id} className="flex min-h-12 flex-1 cursor-pointer flex-col items-center justify-center gap-1 rounded-lg px-1 text-xs font-medium">
            <input type="radio" name={name} value={id} className="sr-only" checked={value === id} onChange={() => setAppearance(id)} />
            <svg aria-hidden="true" viewBox="0 0 20 20" className="size-4 fill-none stroke-current" strokeWidth="1.55" strokeLinecap="round" strokeLinejoin="round">{icon}</svg>
            {text}
          </label>
        ))}
      </div>
    </fieldset>
  )
}
