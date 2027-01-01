// Runs before the stylesheet, including on sign-in and shared report links.
// Keep this same-origin script external: CostTorch's CSP forbids inline scripts.
// Copy only non-auth preferences once. Never resurrect cleared views or copy login state.
try {
  if (localStorage.getItem('costtorch:preferences-migrated') === null) {
    for (const key of ['appearance', 'saved-views', 'recent-views', 'drilldown-preferences']) {
      const previous = localStorage.getItem('owncost:' + key)
      if (previous !== null && localStorage.getItem('costtorch:' + key) === null) {
        localStorage.setItem('costtorch:' + key, previous)
      }
    }
    localStorage.setItem('costtorch:preferences-migrated', '1')
  }
} catch {
  // A full or disabled store must not prevent the appearance bootstrap.
}

try {
  const choice = localStorage.getItem('costtorch:appearance')
  if (choice === 'light' || choice === 'dark') document.documentElement.dataset.appearance = choice
} catch {
  // Storage can be disabled; CSS follows the system without it.
}
