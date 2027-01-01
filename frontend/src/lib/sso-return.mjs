export const SSO_COMPLETE = '#sso-complete'
export const SSO_FAILED = '#sso-failed'

const RETURN_KEY = 'costtorch:sso-return'
const RETURN_TTL_MS = 5 * 60 * 1000
const APP_PATH = /^\/(?:(?:explore|ingestion|library|reference|charts(?:\/[^/]+)?|dimensions(?:\/history|\/drafts(?:\/[^/]+)?)?|proposals(?:\/[^/]+)?)\/?)?$/i

function validDestination(path, origin) {
  if (typeof path !== 'string' || !path.startsWith('/') || path.length > 16384) return null
  const url = new URL(path, origin)
  if (url.origin !== origin || !APP_PATH.test(url.pathname) || [SSO_COMPLETE, SSO_FAILED].includes(url.hash)) return null
  return `${url.pathname}${url.search}${url.hash}`
}

function parsePending(value, origin, now) {
  try {
    const pending = JSON.parse(value)
    if (!pending || !Number.isSafeInteger(pending.createdAt) || pending.createdAt > now || now - pending.createdAt >= RETURN_TTL_MS) return null
    return validDestination(pending.path, origin)
  } catch {
    return null
  }
}

export function rememberSsoReturn(browser = window, now = Date.now()) {
  try {
    const { location, sessionStorage: storage } = browser
    const path = location.hash === SSO_FAILED
      ? parsePending(storage.getItem(RETURN_KEY), location.origin, now)
      : validDestination(`${location.pathname}${location.search}${location.hash}`, location.origin)
    if (path) storage.setItem(RETURN_KEY, JSON.stringify({ path, createdAt: now }))
    else storage.removeItem(RETURN_KEY)
  } catch {
    // Storage may be unavailable. The sign-in still opens the default workspace.
  }
}

export function takeSsoReturn(browser = window, now = Date.now()) {
  try {
    const { location, sessionStorage: storage } = browser
    const pending = storage.getItem(RETURN_KEY)
    storage.removeItem(RETURN_KEY)
    return parsePending(pending, location.origin, now)
  } catch {
    return null
  }
}

export function clearSsoReturn(browser = window) {
  try {
    browser.sessionStorage.removeItem(RETURN_KEY)
  } catch {
    // Sign-in is also available when the browser disables storage.
  }
}
