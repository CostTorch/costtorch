// Credentials and CSRF tokens live only in memory: never URLs, logs, or browser storage.
let credential = ''
let csrfToken = ''
let epoch = 0

export function logout() {
  credential = ''
  csrfToken = ''
  epoch += 1
}

export async function logoutSession(transport = globalThis.fetch) {
  // Stop already-running data requests before revocation, retaining the CSRF
  // token so a failed request can be retried against the still-live session.
  const requestEpoch = ++epoch
  const sendLogout = () => {
    const headers = new Headers()
    if (credential) headers.set('authorization', 'Bearer ' + credential)
    if (csrfToken) headers.set('x-costtorch-csrf', csrfToken)
    return transport('/api/v1/auth/logout', {
      method:'POST', headers, credentials:'same-origin', redirect:'error',
    })
  }
  // Revoke first: discovery can clear abandoned cookies after SSO is disabled.
  let response = await sendLogout()
  if (requestEpoch !== epoch) throw new DOMException('Access state changed', 'AbortError')
  if (response.status === 403 && !csrfToken) {
    // A browser session established outside this page may need its CSRF value.
    // Recover it without bearer authorization, then retry exactly once.
    const cookieResponse = await transport('/api/v1/capabilities', {
      credentials:'same-origin', redirect:'error',
    })
    if (!cookieResponse.ok) throw new Error('Unable to sign out')
    const cookieAccess = capabilities(await cookieResponse.json())
    if (requestEpoch !== epoch) throw new DOMException('Access state changed', 'AbortError')
    if (!cookieAccess.csrf_token) throw new Error('Unable to sign out')
    csrfToken = cookieAccess.csrf_token
    response = await sendLogout()
    if (requestEpoch !== epoch) throw new DOMException('Access state changed', 'AbortError')
  }
  if (!response.ok) throw new Error('Unable to sign out')
  logout()
  return loadCapabilities(transport)
}

export async function apiFetch(path, options = {}, transport = globalThis.fetch) {
  const url = typeof path === 'string' ? new URL(path, 'http://costtorch.invalid') : null
  if (!url || !path.startsWith('/api/v1/') || url.origin !== 'http://costtorch.invalid'
      || !url.pathname.startsWith('/api/v1/')) {
    throw new TypeError('Credentials require a same-origin API path')
  }
  const headers = new Headers(options?.headers)
  const requestEpoch = epoch
  headers.delete('x-costtorch-csrf')
  if (credential) headers.set('authorization', 'Bearer ' + credential)
  else if (csrfToken) headers.set('x-costtorch-csrf', csrfToken)
  const response = await transport(path, {...options, headers, credentials:credential ? 'omit' : 'same-origin', redirect:'error'})
  if (requestEpoch !== epoch) throw new DOMException('Access state changed', 'AbortError')
  if (response.status === 401) {
    logout()
    if (typeof window !== 'undefined') window.dispatchEvent(new Event('costtorch-auth-expired'))
  }
  return response
}

function capabilities(body) {
  const data = body?.data
  const mode = data?.mode
  const role = data?.role
  if (!body?.success || !['demo','private','public_read','trusted_embedding'].includes(mode)
      || ![null,'reader','writer','editor','publisher','administrator'].includes(role)
      || data.can_read !== (role !== null) || data.can_write !== ['writer','administrator'].includes(role)
      || (mode === 'demo' && role !== 'reader')
      || (data.signed_in !== undefined && typeof data.signed_in !== 'boolean')
      || (data.csrf_token !== undefined && data.csrf_token !== null &&
        (data.signed_in !== true || typeof data.csrf_token !== 'string' || !/^[A-Za-z0-9_-]{1,256}$/.test(data.csrf_token)))
      || (data.sso_providers !== undefined && !validProviders(data.sso_providers))) {
    throw new TypeError('Invalid server capabilities')
  }
  return data
}

function validProviders(providers) {
  if (!Array.isArray(providers)) return false
  const ids = new Set()
  return providers.every(provider => {
    if (!provider || typeof provider.id !== 'string' || !/^[a-z0-9-]{1,64}$/.test(provider.id)
        || ids.has(provider.id) || typeof provider.label !== 'string' || !provider.label.trim()
        || [...provider.label].length > 80 || /[\u0000-\u001f\u007f-\u009f]/.test(provider.label)
        || !['oidc','saml'].some(protocol => provider.login_url === '/api/v1/auth/' + protocol + '/' + provider.id + '/login')) return false
    ids.add(provider.id)
    return true
  })
}

export async function loadCapabilities(transport = globalThis.fetch) {
  const requestEpoch = epoch
  const response = await apiFetch('/api/v1/capabilities', {}, transport)
  if (!response.ok) throw new Error('Unable to load server capabilities')
  const data = capabilities(await response.json())
  if (requestEpoch !== epoch) throw new DOMException('Access state changed', 'AbortError')
  if (!credential) csrfToken = data.csrf_token || ''
  return data
}

export async function loginWithCredential(key, transport = globalThis.fetch) {
  const bytes = typeof key === 'string' ? new TextEncoder().encode(key).length : 0
  if (bytes < 32 || bytes > 512 || /[\r\n]/.test(key)) throw new TypeError('Invalid credential length or format')
  const requestEpoch = epoch
  const response = await transport('/api/v1/capabilities', {
    headers:{authorization:'Bearer ' + key}, credentials:'omit', redirect:'error',
  })
  if (requestEpoch !== epoch) throw new DOMException('Access state changed', 'AbortError')
  if (!response.ok) throw new Error('Credential was not accepted')
  const data = capabilities(await response.json())
  if (requestEpoch !== epoch) throw new DOMException("Access state changed", "AbortError")
  if (!['private','public_read'].includes(data.mode) || !data.can_read) throw new Error('Credential was not accepted')
  credential = key
  epoch += 1
  return data
}
