import { Field, Label } from './ui/Controls.jsx'
import * as Headless from '@headlessui/react'
import clsx from 'clsx'
import { useMemo, useState } from 'react'

import { filterDimensions } from '../lib/dimensions.mjs'

// Grouped, searchable, single-select dimension picker built directly on the
// Headless UI v2 Combobox primitives. Replaces the long native <select> menus.
//
// Headless UI supplies keyboard navigation and restores focus after Escape.
// The options use listbox semantics. Group headers use role="presentation".
export function DimensionCombobox({ label, ariaLabel, dimensions, value, onChange, loading = false, error = '', className, placeholder }) {
  const [query, setQuery] = useState('')
  const selected = useMemo(() => (dimensions || []).find((d) => d.name === value) || null, [dimensions, value])
  const groups = useMemo(() => filterDimensions(dimensions || [], query), [dimensions, query])
  const hasDims = (dimensions || []).length > 0
  const inputAriaLabel = ariaLabel || label || 'Dimension'

  // What to render inside the panel: a status message (not an option) when
  // there is nothing to pick from or the filter matched nothing.
  let message = null
  if (loading) message = 'Loading dimensions…'
  else if (error) message = `Couldn’t load dimensions: ${error}`
  else if (!hasDims) message = 'No dimensions available'
  else if (groups.length === 0) message = query ? `No dimensions match “${query}”` : 'No dimensions available'

  return (
    <Field className={className}>
      {label ? <Label className="text-sm font-medium text-zinc-700">{label}</Label> : null}
      <Headless.Combobox
        // value and onChange use the raw dimension name.
        value={selected}
        onChange={(d) => onChange(d ? d.name : '')}
        onClose={() => setQuery('')}
      >
        <span
          data-slot="control"
          className="relative block min-w-0"
        >
          <Headless.ComboboxInput
            aria-label={inputAriaLabel}
            displayValue={(d) => (d ? d.label : '')}
            onChange={(e) => setQuery(e.target.value)}
            placeholder={placeholder || 'Search dimensions…'}
            className="control pr-10"
          />
          <Headless.ComboboxButton className="group absolute inset-y-0 right-0 flex items-center px-2">
            <svg
              className="size-5 stroke-zinc-500 group-data-hover:stroke-zinc-700 sm:size-4"
              viewBox="0 0 16 16"
              aria-hidden="true"
              fill="none"
            >
              <path d="M5.75 10.75L8 13L10.25 10.75" strokeWidth={1.5} strokeLinecap="round" strokeLinejoin="round" />
              <path d="M10.25 5.25L8 3L5.75 5.25" strokeWidth={1.5} strokeLinecap="round" strokeLinejoin="round" />
            </svg>
          </Headless.ComboboxButton>
        </span>
        <Headless.ComboboxOptions
          anchor="bottom start"
          className={clsx(
            // Anchor to the trigger width so the panel never exceeds the
            // control's column (no page-level horizontal scroll at 390px).
            'w-(--input-width) min-w-56',
            // Base + scroll: cap height and scroll internally for long lists.
            'isolate max-h-72 scroll-py-1 overflow-y-auto overscroll-contain rounded-xl p-1 select-none empty:invisible',
            'outline outline-transparent focus:outline-hidden',
            'bg-surface shadow-lg ring-1 ring-zinc-950/10',
            'transition-opacity duration-100 ease-in data-closed:data-leave:opacity-0 data-transition:pointer-events-none'
          )}
        >
          {message ? (
            <div className="px-3 py-4 text-center text-sm text-zinc-500">{message}</div>
          ) : (
            groups.map(([groupLabel, items]) => (
              <section key={groupLabel} role="group" aria-label={groupLabel}>
                {/* Non-selectable, non-focusable group header. */}
                <div role="presentation" className="px-3 py-1.5 text-xs font-semibold uppercase tracking-wide text-zinc-400">
                  {groupLabel}
                </div>
                {items.map((d) => (
                  <Headless.ComboboxOption
                    key={d.name}
                    value={d}
                    className="group/option grid w-full cursor-default grid-cols-[1fr_auto] items-baseline gap-x-2 rounded-lg py-2.5 pr-2 pl-3.5 text-left text-base/6 text-zinc-950 data-focus:bg-brand-100 data-focus:text-brand-900 sm:py-1.5 sm:text-sm/6"
                  >
                    <span className="min-w-0 truncate">{d.label}</span>
                    <svg
                      className="relative hidden size-5 self-center stroke-current group-data-selected/option:inline sm:size-4"
                      viewBox="0 0 16 16"
                      fill="none"
                      aria-hidden="true"
                    >
                      <path d="M4 8.5l3 3L12 4" strokeWidth={1.5} strokeLinecap="round" strokeLinejoin="round" />
                    </svg>
                  </Headless.ComboboxOption>
                ))}
              </section>
            ))
          )}
        </Headless.ComboboxOptions>
      </Headless.Combobox>
    </Field>
  )
}
