// These exact server errors describe navigation interrupting evaluation in
// Chromium's inspector. Do not classify JavaScript exceptions by their text.
// https://chromium.googlesource.com/chromium/src/+/b14c93608871784e41d6d40f1c5952cf24aa39db%5E%21/
const navigationMessages = new Set([
  'Inspected target navigated or closed',
  'Execution context was destroyed.',
  'Cannot find default execution context',
  'Cannot find context with specified id',
  'uniqueContextId not found',
])

export class BrowserCommandError extends Error {
  constructor(method, {code, message}) {
    super(`CDP ${method} failed (${code}): ${message}`)
    this.name = 'BrowserCommandError'
    this.method = method
    this.code = code
    this.protocolMessage = message
  }
}

export function isNavigationEvaluationError(error) {
  return error instanceof BrowserCommandError && error.method === 'Runtime.evaluate'
    && error.code === -32000 && navigationMessages.has(error.protocolMessage)
}

const deadlineElapsed = Symbol('readiness deadline elapsed')
const sleep = ms => new Promise(resolve => setTimeout(resolve, ms))

// Wait for Chrome to process resize observers and paint the new layout before
// measuring overflow or taking a screenshot.
export async function setBrowserViewport(command, evaluate, width, height) {
  await command('Emulation.setDeviceMetricsOverride', { width, height, deviceScaleFactor: 1, mobile: false })
  await evaluate('new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))')
}

async function boundedEvaluation(evaluate, expression, remainingMs) {
  let timer
  try {
    return await Promise.race([
      Promise.resolve().then(() => evaluate(expression)),
      new Promise((_, reject) => { timer = setTimeout(() => reject(deadlineElapsed), remainingMs) }),
    ])
  } finally {
    clearTimeout(timer)
  }
}

// Only read-only readiness conditions use this helper. Actions and direct
// evaluations retain their original fail-fast behavior.
export async function waitForBrowserCondition(evaluate, expression, {
  reason = expression, timeoutMs = 10000, intervalMs = 100,
  diagnosticExpression = 'document.body?.innerText ?? "(Document body is not available)"',
  now = () => performance.now(), sleep: pause = sleep,
} = {}) {
  const deadline = now() + timeoutMs
  let navigationError
  while (now() < deadline) {
    try {
      if (await boundedEvaluation(evaluate, `Boolean(document.body) && (${expression})`, deadline - now())) return
    } catch (error) {
      if (error === deadlineElapsed) break
      if (!isNavigationEvaluationError(error)) throw error
      navigationError = error
    }
    // Reserve the final polling interval for diagnostics under the same deadline.
    const remainingMs = deadline - now()
    if (remainingMs <= intervalMs) break
    await pause(intervalMs)
  }
  let diagnostics = '(Readiness deadline elapsed before page diagnostics)'
  const remainingMs = deadline - now()
  if (remainingMs > 0) {
    try {
      diagnostics = await boundedEvaluation(evaluate, diagnosticExpression, remainingMs)
    } catch (error) {
      if (error !== deadlineElapsed && !isNavigationEvaluationError(error)) throw error
      if (isNavigationEvaluationError(error)) navigationError = error
      diagnostics = '(Page diagnostics unavailable during navigation)'
    }
  }
  throw new Error(`Browser invariant timed out: ${reason}\n${diagnostics}${navigationError ? '\n' + navigationError.message : ''}`,
    navigationError ? {cause:navigationError} : undefined)
}
