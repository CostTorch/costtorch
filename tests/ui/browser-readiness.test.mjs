import test from 'node:test'
import assert from 'node:assert/strict'
import { BrowserCommandError, isNavigationEvaluationError, waitForBrowserCondition } from '../browser/readiness.mjs'

const messages = [
  'Inspected target navigated or closed',
  'Execution context was destroyed.',
  'Cannot find default execution context',
  'Cannot find context with specified id',
  'uniqueContextId not found',
]
const navigationError = message => new BrowserCommandError('Runtime.evaluate', {code:-32000,message})

test('navigation retries require a typed Runtime.evaluate server error with an exact known message', () => {
  for (const message of messages) assert.equal(isNavigationEvaluationError(navigationError(message)), true)
  for (const error of [
    new Error(messages[0]),
    new BrowserCommandError('Input.dispatchMouseEvent', {code:-32000,message:messages[0]}),
    new BrowserCommandError('Runtime.evaluate', {code:-32602,message:messages[0]}),
    navigationError('Target crashed'),
    navigationError('Browser command timed out: Runtime.evaluate'),
    navigationError('JavaScript error: ' + messages[0]),
  ]) assert.equal(isNavigationEvaluationError(error), false)
  assert.equal(navigationError(messages[0]).message, 'CDP Runtime.evaluate failed (-32000): Inspected target navigated or closed')
})

test('readiness retries navigation errors and false conditions within one original deadline', async () => {
  let now = 0
  const calls = []
  const responses = [navigationError(messages[0]),false,navigationError(messages[1]),true]
  await waitForBrowserCondition(async expression => {
    calls.push(expression)
    const response = responses.shift()
    if (response instanceof Error) throw response
    return response
  }, 'document.body.innerText.includes("ready")', {
    timeoutMs:20, intervalMs:3, now:()=>now, sleep:async ms=>{now+=ms},
  })
  assert.equal(now, 9)
  assert.equal(calls.length, 4)
  assert.ok(calls.every(expression=>expression.startsWith('Boolean(document.body) && (')))
})

test('JavaScript and assertion failures remain visible without retries', async () => {
  for (const failure of [new Error('Browser evaluation failed: Inspected target navigated or closed'), new assert.AssertionError({message:'Wrong result'}), navigationError('Target crashed')]) {
    let calls = 0
    await assert.rejects(waitForBrowserCondition(async()=>{calls++;throw failure}, 'true', {sleep:()=>assert.fail('must not retry')}), error=>error===failure)
    assert.equal(calls, 1)
  }
})

test('repeated context loss cannot reset the deadline and timeout retains safe CDP context', async () => {
  let now = 0
  const waits = []
  let calls = 0
  await assert.rejects(waitForBrowserCondition(async()=>{calls++;throw navigationError(messages[0])}, 'false', {
    reason:'The next page becomes ready', timeoutMs:10, intervalMs:3, now:()=>now,
    sleep:async ms=>{waits.push(ms);now+=ms},
  }), /Browser invariant timed out: The next page becomes ready[\s\S]*CDP Runtime\.evaluate failed \(-32000\): Inspected target navigated or closed/)
  assert.equal(now, 9)
  assert.deepEqual(waits, [3,3,3])
  assert.equal(calls, 5, 'four readiness attempts and one bounded diagnostic attempt')
})

test('an unresolved browser evaluation is bounded by the readiness deadline', async () => {
  const started = performance.now()
  await assert.rejects(waitForBrowserCondition(()=>new Promise(()=>{}), 'false', {timeoutMs:25,intervalMs:5}), /Browser invariant timed out/)
  assert.ok(performance.now()-started < 500, 'the poll does not wait for a longer CDP command timeout')
})

test('bounded timeout diagnostics preserve document details without swallowing JavaScript failures', async () => {
  let now = 0
  const expression = 'document.body?.innerText ?? "(Document body is not available)"'
  await assert.rejects(waitForBrowserCondition(async source=>source===expression ? 'Wrong page body' : false, 'false', {
    timeoutMs:10,intervalMs:3,now:()=>now,sleep:async ms=>{now+=ms},
  }), /Wrong page body/)
  now = 0
  const failure = new Error('Diagnostic JavaScript failed')
  await assert.rejects(waitForBrowserCondition(async source=>{if(source===expression)throw failure;return false}, 'false', {
    timeoutMs:10,intervalMs:3,now:()=>now,sleep:async ms=>{now+=ms},
  }), error=>error===failure)
})
