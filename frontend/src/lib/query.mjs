// Pure request-lifecycle helpers — no DOM / React access, fully unit-testable.
// These extract the cancellable-refresh logic out of CostExplorer.jsx so the
// explorer effect stays thin and the behaviour can be verified without a browser.

// Dataset names in the schema use the Rust enum spelling. Also accept the
// older snake-case spelling so cached/embedded schema responses remain usable.
export function costMetricOptions(metrics = []) {
  return metrics.filter((metric) => metric.aggregation && metric.name !== 'count'
    && metric.datasets?.some((dataset) => ['CostAndUsage', 'cost_and_usage'].includes(dataset)))
    .map((metric) => metric.name);
}

/// Detect a fetch cancellation (AbortController.abort()). Browsers reject an
/// aborted fetch with a DOMException whose `name` is "AbortError"; that is an
/// *intended* cancellation, not a failure, and must be silenced.
/// isAbortError(new DOMException('...', 'AbortError')) → true
/// isAbortError(new Error('Query failed: 500'))        → false
export function isAbortError(e) {
  return Boolean(e) && typeof e === "object" && e.name === "AbortError";
}

/// Keep stale-view copy honest: it is valid only when there is actually a
/// previous result set on screen. Initial failures preserve the useful cause.
export function refreshErrorMessage(error, hasData) {
  if (hasData) return "Couldn't refresh — showing previous results";
  return error?.message || "Couldn't load cost results";
}

/// Trailing debounce: rapid calls within `delay` ms coalesce into a single
/// invocation that fires `delay` ms after the *last* call. Returns a function
/// with a `.cancel()` method so a React effect can clear the pending timer on
/// cleanup / unmount.
///
/// debounce(fn, 100); 3 calls within 100ms → fn fires once after the last call.
export function debounce(fn, delay) {
  let timer = null;
  function debounced(...args) {
    if (timer !== null) clearTimeout(timer);
    timer = setTimeout(() => {
      timer = null;
      fn(...args);
    }, delay);
  }
  debounced.cancel = () => {
    if (timer !== null) {
      clearTimeout(timer);
      timer = null;
    }
  };
  return debounced;
}
