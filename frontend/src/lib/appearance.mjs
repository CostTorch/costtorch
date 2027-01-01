import { useSyncExternalStore } from 'react'

const system = matchMedia('(prefers-color-scheme: dark)')
const root = document.documentElement
const key = 'costtorch:appearance'
const listeners = new Set()

function notify() {
  for (const listener of listeners) listener()
}

function apply(value) {
  if (value === 'light' || value === 'dark') root.dataset.appearance = value
  else delete root.dataset.appearance
  notify()
}

function subscribe(listener) {
  listeners.add(listener)
  return () => listeners.delete(listener)
}

system.addEventListener('change', notify)
window.addEventListener('storage', event => {
  if (event.key === key || event.key === null) {
    try { apply(localStorage.getItem(key)) } catch { /* Local choice remains in effect. */ }
  }
})

export function setAppearance(value) {
  apply(value)
  try {
    if (root.dataset.appearance) localStorage.setItem(key, value)
    else localStorage.removeItem(key)
  } catch {
    // Still usable in this tab when persistence is unavailable.
  }
}

export function useAppearance() {
  return useSyncExternalStore(subscribe, () => root.dataset.appearance || 'system')
}

// Canvas colors do not automatically react to a CSS color-scheme change.
export function useDarkMode() {
  return useSyncExternalStore(subscribe, () => (root.dataset.appearance
    ? root.dataset.appearance === 'dark'
    : system.matches))
}
