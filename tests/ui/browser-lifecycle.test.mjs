import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { once } from 'node:events'
import { mkdtemp, rm, stat } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import test from 'node:test'
import { cleanupBrowser } from '../browser/lifecycle.mjs'

test('post-exit cleanup distinguishes a live process group from a retired group', {
  skip: process.platform === 'win32',
}, async t => {
  const helper = spawn(process.execPath, ['-e', 'setInterval(() => {}, 1000)'], { detached: true, stdio: 'ignore' })
  const exited = once(helper, 'exit')
  t.after(() => helper.kill())
  const profile = await mkdtemp(join(tmpdir(), 'costtorch-cleanup-test-'))
  t.after(() => rm(profile, { recursive: true, force: true }))
  const denied = Object.assign(new Error('cannot signal group'), { code: 'EPERM' })
  let deniedSignal
  t.mock.method(process, 'kill', (group, signal) => {
    assert.equal(group, -helper.pid)
    if (signal === deniedSignal) throw denied
    return true
  })
  const cleanup = (exitCode = 0) => cleanupBrowser({
    chrome: { pid: helper.pid, exitCode, signalCode: null }, ownProcessGroup: true,
    server: { close: done => done() }, profile,
  })
  const reportsDenial = error => error instanceof AggregateError && error.errors.includes(denied)
  // Exercise the full deadline for a persistent helper without sleeping.
  let now = 0
  const clock = t.mock.method(performance, 'now', () => (now += 3001))
  for (deniedSignal of ['SIGTERM', 'SIGKILL']) await assert.rejects(cleanup(), reportsDenial)
  clock.mock.restore()
  await assert.rejects(stat(profile), { code: 'ENOENT' })
  if (process.platform === 'darwin') {
    // A sandboxed helper may still be exiting when Chrome's parent is reaped.
    setTimeout(() => helper.kill(), 100)
    await cleanup()
  } else helper.kill()
  await exited
  for (deniedSignal of ['SIGTERM', 'SIGKILL']) {
    if (process.platform === 'darwin') await cleanup()
    else await assert.rejects(cleanup(), reportsDenial)
  }
  deniedSignal = 'SIGTERM'
  await assert.rejects(cleanup(null), reportsDenial, 'a browser that has yet to exit must report failure')
})
