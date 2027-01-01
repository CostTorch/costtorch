// Cleanup is limited to a browser process/group and profile created by a test.
import { execFileSync } from 'node:child_process'
import { rm } from 'node:fs/promises'
import { setTimeout as delay } from 'node:timers/promises'

function browserExited(chrome) {
  return chrome.exitCode !== null || chrome.signalCode !== null
}

function groupHasLiveMembers(pid) {
  const table = execFileSync('/bin/ps', ['-axo', 'pgid=,state='], { encoding: 'utf8' })
  return table.trim().split('\n').some(row => {
    const [group, state] = row.trim().split(/\s+/)
    return Number(group) === pid && !state.startsWith('Z')
  })
}

async function signalBrowser(chrome, ownProcessGroup, signal) {
  if (!chrome.pid) return
  try {
    if (ownProcessGroup) process.kill(-chrome.pid, signal)
    else if (!browserExited(chrome)) chrome.kill(signal)
  } catch (error) {
    if (error.code === 'ESRCH') return
    if (error.code !== 'EPERM' || process.platform !== 'darwin' || !ownProcessGroup || !browserExited(chrome)) throw error
    // Darwin can return EPERM as the last helpers exit or become zombies.
    // Allow exiting helpers to drain; report any that remain alive.
    const deadline = performance.now() + 3000
    while (groupHasLiveMembers(chrome.pid)) {
      if (performance.now() >= deadline) throw error
      await delay(50)
    }
  }
}

async function waitForBrowserExit(chrome, timeoutMs) {
  if (browserExited(chrome)) return true
  return new Promise(resolve => {
    const finish = exited => {
      clearTimeout(timer)
      chrome.removeListener('exit', onExit)
      resolve(exited)
    }
    const onExit = () => finish(true)
    const timer = setTimeout(() => finish(false), timeoutMs)
    chrome.once('exit', onExit)
  })
}

async function stopBrowser(chrome, ownProcessGroup) {
  await signalBrowser(chrome, ownProcessGroup, 'SIGTERM')
  if (!await waitForBrowserExit(chrome, 3000)) {
    await signalBrowser(chrome, ownProcessGroup, 'SIGKILL')
    if (!await waitForBrowserExit(chrome, 3000)) throw new Error('Owned browser did not exit after SIGKILL')
  }
  // Chromium's parent may exit before a utility process finishes writing its
  // profile. Stop any remaining owned children before removing that directory.
  if (ownProcessGroup) await signalBrowser(chrome, ownProcessGroup, 'SIGKILL')
}

export async function cleanupBrowser({ chrome, ownProcessGroup, socket, server, profile, testFailure, captureScreenshot }) {
  const cleanupErrors = []
  async function cleanup(action) {
    try { await action() } catch (error) { cleanupErrors.push(error) }
  }
  await cleanup(async () => { if (captureScreenshot && socket?.readyState === WebSocket.OPEN) await captureScreenshot() })
  await cleanup(async () => { socket?.close() })
  await cleanup(() => stopBrowser(chrome, ownProcessGroup))
  await cleanup(() => new Promise((resolve, reject) => server.close(error => error ? reject(error) : resolve())))
  await cleanup(() => rm(profile, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 }))
  if (cleanupErrors.length) {
    if (testFailure) console.error('Browser cleanup also failed; preserving the original test failure:', cleanupErrors)
    else throw new AggregateError(cleanupErrors, 'Browser test cleanup failed')
  }
}
