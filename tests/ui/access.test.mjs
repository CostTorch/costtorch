import test from 'node:test'
import assert from 'node:assert/strict'
import { apiFetch, loginWithCredential, logout, logoutSession, loadCapabilities } from '../../frontend/src/lib/access.mjs'
import { clearSsoReturn, rememberSsoReturn, takeSsoReturn } from '../../frontend/src/lib/sso-return.mjs'

const key = 'test-reader-key-'.repeat(3)
const privateReader = {mode:'private',role:'reader',can_read:true,can_write:false}
const response = (data, status=200) => new Response(JSON.stringify({success:status===200,data}), {status,headers:{'content-type':'application/json'}})

function ssoTab(path) {
  const values = new Map()
  return {
    location: new URL(path, 'https://costtorch.example.test'),
    sessionStorage: {
      getItem: (key) => values.get(key) ?? null,
      setItem: (key, value) => values.set(key, value),
      removeItem: (key) => values.delete(key),
    },
  }
}

test('SSO retry renews the original workspace destination for one use in the same tab', () => {
  const report = '/explore?q=report%20filter&limit=25#results'
  const tab = ssoTab(report)
  rememberSsoReturn(tab, 1000)
  tab.location.hash = '#sso-failed'
  tab.location.search = ''
  rememberSsoReturn(tab, 270000)
  assert.equal(takeSsoReturn(ssoTab('/explore'), 350000), null)
  assert.equal(takeSsoReturn(tab, 350000), report)
  assert.equal(takeSsoReturn(tab, 350000), null)
})

test('SSO return removes expired, cancelled, and invalid destinations', () => {
  const tab = ssoTab('/explore?limit=25')
  rememberSsoReturn(tab, 1000)
  assert.equal(takeSsoReturn(tab, 301000), null)
  assert.equal(tab.sessionStorage.getItem('costtorch:sso-return'), null)
  rememberSsoReturn(tab, 1000)
  clearSsoReturn(tab)
  assert.equal(takeSsoReturn(tab, 1000), null)
  for (const path of ['//other.example.test/explore', '/\\other.example.test/explore', '/api/v1/query', '/explore#sso-complete']) {
    tab.sessionStorage.setItem('costtorch:sso-return', JSON.stringify({ path, createdAt: 1000 }))
    assert.equal(takeSsoReturn(tab, 1000), null, path)
    assert.equal(tab.sessionStorage.getItem('costtorch:sso-return'), null)
  }
})

test('login validates capabilities before retaining a memory-only credential', async () => {
  logout()
  const calls = []
  const transport = async (path, options) => { calls.push({path, headers:new Headers(options?.headers)}); return response(privateReader) }
  assert.deepEqual(await loginWithCredential(key, transport), privateReader)
  await apiFetch('/api/v1/query', {method:'POST',headers:{'content-type':'application/json'}}, transport)
  assert.equal(calls[1].headers.get('authorization'), 'Bearer ' + key)
  assert.equal(calls[1].headers.get('content-type'), 'application/json')
  assert.equal(calls[1].path, '/api/v1/query')
  logout()
  await apiFetch('/api/v1/schema', {}, transport)
  assert.equal(calls[2].headers.has('authorization'), false)
})

test('credentials never leave same-origin API paths and failed login does not retain them', async () => {
  logout()
  await assert.rejects(loginWithCredential(key, async()=>response({mode:'private',role:null,can_read:false,can_write:false})), /credential/i)
  for (const path of ['https://example.com/api/v1/query', '/api/v1/../../other', '/api/v1/%2e%2e/other']) {
    await assert.rejects(apiFetch(path, {}, async()=>{throw new Error('must not send')}), /same-origin/i)
  }
  await apiFetch('/api/v1/schema', {}, async(_path,options)=> {
    assert.equal(new Headers(options.headers).has('authorization'), false)
    return response(privateReader)
  })
})

test('capabilities fail closed and anonymous demo cannot become a writer', async () => {
  logout()
  await assert.rejects(loadCapabilities(async()=>response({mode:'demo',role:'reader',can_read:true,can_write:true})), /capabilit/i)
  await assert.rejects(loadCapabilities(async()=>response({mode:'unexpected',can_read:true,can_write:true})), /capabilit/i)
  await assert.rejects(loginWithCredential('weak', async()=>{throw new Error('must not send')}), /credential/i)
})

test('public read deployments accept named credentials and preserve anonymous analytics', async () => {
  logout()
  const publicReader = {...privateReader, mode:'public_read'}
  assert.deepEqual(await loadCapabilities(async()=>response(publicReader)), publicReader)
  const publisher = {mode:'public_read',role:'publisher',can_read:true,can_write:false,can_edit:true,can_publish:true,actor:'1:Agent'}
  assert.deepEqual(await loginWithCredential(key, async()=>response(publisher)), publisher)
  logout()
})

test('responses from an old credential epoch cannot repopulate logged-out views', async () => {
  await loginWithCredential(key, async()=>response(privateReader))
  let release
  const pending = apiFetch('/api/v1/query', {}, ()=>new Promise(resolve=>{release=resolve}))
  logout()
  release(response({rows:[{effective_cost:'1'}]}))
  await assert.rejects(pending, error=>error.name==='AbortError')
})

const samlProvider = {id:'authentik',label:'Company account',login_url:'/api/v1/auth/saml/authentik/login'}
const oidcProvider = {id:'authentik-oidc',label:'Company OIDC account',login_url:'/api/v1/auth/oidc/authentik-oidc/login'}
const sessionReader = {...privateReader,signed_in:true,csrf_token:'session-csrf-test-token',sso_providers:[samlProvider]}

test('OIDC and SAML provider choices preserve backend order and share cookie sessions', async () => {
  logout()
  const oidcSession = {...sessionReader,sso_providers:[oidcProvider,samlProvider]}
  assert.deepEqual(await loadCapabilities(async()=>response(oidcSession)), oidcSession)
  await apiFetch('/api/v1/query', {method:'POST'}, async(_path, options)=> {
    assert.equal(options.credentials, 'same-origin')
    assert.equal(new Headers(options.headers).get('x-costtorch-csrf'), oidcSession.csrf_token)
    assert.equal(new Headers(options.headers).has('authorization'), false)
    return response({rows:[]})
  })
  logout()
})

test('cookie sessions survive capability refresh and send CSRF only without a bearer', async () => {
  logout()
  const calls = []
  const transport = async (path, options) => {
    calls.push({path,options,headers:new Headers(options.headers)})
    return response(sessionReader)
  }
  assert.deepEqual(await loadCapabilities(transport), sessionReader)
  await apiFetch('/api/v1/query', {method:'POST'}, transport)
  assert.equal(calls[0].options.credentials, 'same-origin')
  assert.equal(calls[1].options.credentials, 'same-origin')
  assert.equal(calls[1].headers.get('x-costtorch-csrf'), sessionReader.csrf_token)
  assert.equal(calls[1].headers.has('authorization'), false)

  await loginWithCredential(key, transport)
  await apiFetch('/api/v1/query', {method:'POST'}, transport)
  assert.equal(calls[3].options.credentials, 'omit')
  assert.equal(calls[3].headers.get('authorization'), 'Bearer ' + key)
  assert.equal(calls[3].headers.has('x-costtorch-csrf'), false)
  logout()
})

test('SSO provider links and session capability fields fail closed', async () => {
  logout()
  for (const provider of [
    {...samlProvider,login_url:'https://identity.example/login'},
    {...samlProvider,login_url:'//identity.example/api/v1/auth/saml/authentik/login'},
    {...samlProvider,login_url:'/api/v1/auth/saml/authentik/login?return_to=https://identity.example'},
    {...samlProvider,id:'../other'},
    {...samlProvider,label:''},
    {...samlProvider,login_url:'/api/v1/auth/saml/okta/login'},
    {...oidcProvider,login_url:'/api/v1/auth/oidc/okta/login'},
    {...oidcProvider,login_url:'/api/v1/auth/oidc/authentik-oidc/callback'},
    {...oidcProvider,login_url:'/api/v1/auth/oidc/authentik-oidc/login?state=untrusted'},
    {...oidcProvider,login_url:'/api/v1/auth/scim/authentik-oidc/login'},
  ]) {
    await assert.rejects(loadCapabilities(async()=>response({...sessionReader,sso_providers:[provider]})), /capabilit/i)
  }
  for (const fields of [
    {signed_in:'true'}, {csrf_token:42}, {csrf_token:''},
    {sso_providers:{}}, {sso_providers:[samlProvider,samlProvider]},
    {sso_providers:[samlProvider,{...oidcProvider,id:samlProvider.id,login_url:'/api/v1/auth/oidc/authentik/login'}]},
  ]) {
    await assert.rejects(loadCapabilities(async()=>response({...sessionReader,...fields})), /capabilit/i)
  }
  const unicodeLabel = {...samlProvider,label:'🌐'.repeat(80)}
  assert.equal((await loadCapabilities(async()=>response({...sessionReader,sso_providers:[unicodeLabel]}))).sso_providers[0].label, unicodeLabel.label)
})

test('successful logout revokes the cookie session before refreshing capabilities', async () => {
  logout()
  await loadCapabilities(async()=>response(sessionReader))
  const calls = []
  const anonymous = {...privateReader,role:null,can_read:false,signed_in:false,csrf_token:null,sso_providers:[samlProvider]}
  const result = await logoutSession(async(path, options)=> {
    calls.push({path,options,headers:new Headers(options.headers)})
    return path.endsWith('/logout') ? new Response(null,{status:204}) : response(anonymous)
  })
  assert.deepEqual(result, anonymous)
  assert.deepEqual(calls.map(call=>call.path), ['/api/v1/auth/logout','/api/v1/capabilities'])
  assert.equal(calls[0].options.method, 'POST')
  assert.equal(calls[0].options.credentials, 'same-origin')
  assert.equal(calls[0].headers.get('x-costtorch-csrf'), sessionReader.csrf_token)
  assert.equal(calls[1].headers.has('x-costtorch-csrf'), false)
})

test('failed logout invalidates pending requests but retains CSRF for retry and skips refresh', async () => {
  logout()
  await loadCapabilities(async()=>response(sessionReader))
  let release
  const pending = apiFetch('/api/v1/query', {}, ()=>new Promise(resolve=>{release=resolve}))
  const calls = []
  await assert.rejects(logoutSession(async(path)=> {
    calls.push(path)
    return new Response(null,{status:503})
  }), /sign out/i)
  assert.deepEqual(calls, ['/api/v1/auth/logout'])
  release(response({rows:[]}))
  await assert.rejects(pending, error=>error.name==='AbortError')
  await logoutSession(async(path, options)=> {
    if (path.endsWith('/logout')) {
      assert.equal(new Headers(options.headers).get('x-costtorch-csrf'), sessionReader.csrf_token)
      return new Response(null,{status:204})
    }
    return response({...privateReader,role:null,can_read:false})
  })
})

test('expired cookie sessions clear CSRF and emit the same auth expiry event as bearer sessions', async () => {
  logout()
  await loadCapabilities(async()=>response(sessionReader))
  const originalWindow = globalThis.window
  const events = []
  globalThis.window = {dispatchEvent:event=>events.push(event.type)}
  try {
    await apiFetch('/api/v1/query', {}, async()=>new Response(null,{status:401}))
    assert.deepEqual(events, ['costtorch-auth-expired'])
    await apiFetch('/api/v1/capabilities', {}, async(_path, options)=> {
      assert.equal(new Headers(options.headers).has('x-costtorch-csrf'), false)
      return response({...privateReader,role:null,can_read:false})
    })
  } finally {
    if (originalWindow === undefined) delete globalThis.window
    else globalThis.window = originalWindow
  }
})

test('capability bodies completing after logout cannot restore session CSRF', async () => {
  logout()
  let release
  const pending = loadCapabilities(async()=>({ok:true,status:200,json:()=>new Promise(resolve=>{release=resolve})}))
  await new Promise(resolve=>setImmediate(resolve))
  logout()
  release({success:true,data:sessionReader})
  await assert.rejects(pending, error=>error.name==='AbortError')
  await apiFetch('/api/v1/query', {}, async(_path, options)=> {
    assert.equal(new Headers(options.headers).has('x-costtorch-csrf'), false)
    return response({rows:[]})
  })
})

test('bearer login retains a previously discovered cookie CSRF token for session revocation', async () => {
  logout()
  await loadCapabilities(async()=>response(sessionReader))
  await loginWithCredential(key, async()=>response({...privateReader,signed_in:true,csrf_token:null}))
  await loadCapabilities(async(_path, options)=> {
    assert.equal(options.credentials, 'omit')
    assert.equal(new Headers(options.headers).has('x-costtorch-csrf'), false)
    return response({...privateReader,signed_in:true,csrf_token:null})
  })
  await logoutSession(async(path, options)=> {
    if (path.endsWith('/logout')) {
      assert.equal(new Headers(options.headers).get('x-costtorch-csrf'), sessionReader.csrf_token)
      assert.equal(new Headers(options.headers).get('authorization'), 'Bearer ' + key)
      assert.equal(options.credentials, 'same-origin')
      return new Response(null,{status:204})
    }
    return response({...privateReader,role:null,can_read:false})
  })
})

test('bearer logout discovers cookie CSRF only after a forbidden logout and retries once', async () => {
  logout()
  await loginWithCredential(key, async()=>response(privateReader))
  const calls = []
  await logoutSession(async(path, options)=> {
    calls.push(path)
    if (calls.length === 1) {
      assert.equal(path, '/api/v1/auth/logout')
      assert.equal(new Headers(options.headers).get('authorization'), 'Bearer ' + key)
      assert.equal(new Headers(options.headers).has('x-costtorch-csrf'), false)
      return new Response(null,{status:403})
    }
    if (calls.length === 2) {
      assert.equal(path, '/api/v1/capabilities')
      assert.equal(options.credentials, 'same-origin')
      assert.equal(new Headers(options.headers).has('authorization'), false)
      return response(sessionReader)
    }
    if (path.endsWith('/logout')) {
      assert.equal(new Headers(options.headers).get('x-costtorch-csrf'), sessionReader.csrf_token)
      return new Response(null,{status:204})
    }
    return response({...privateReader,role:null,can_read:false})
  })
  assert.deepEqual(calls, ['/api/v1/auth/logout','/api/v1/capabilities','/api/v1/auth/logout','/api/v1/capabilities'])
})

test('bearer logout revokes a cookie after SSO is disabled before discovery can clear it', async () => {
  logout()
  await loginWithCredential(key, async()=>response(privateReader))
  let cookiePresent = true
  let revoked = false
  const calls = []
  await logoutSession(async(path, options)=> {
    calls.push(path)
    if (path.endsWith('/logout')) {
      assert.equal(cookiePresent, true, 'logout must receive the token before discovery forgets it')
      assert.equal(options.credentials, 'same-origin')
      revoked = true
      cookiePresent = false
      return new Response(null,{status:204})
    }
    cookiePresent = false
    return response({...privateReader,role:null,can_read:false,signed_in:false,csrf_token:null,sso_providers:[]})
  })
  assert.equal(revoked, true)
  assert.deepEqual(calls, ['/api/v1/auth/logout','/api/v1/capabilities'])
})

test('logout does not discover CSRF or retry other failures or a rejected known token', async () => {
  for (const status of [401,404,503]) {
    logout()
    await loginWithCredential(key, async()=>response(privateReader))
    const calls = []
    await assert.rejects(logoutSession(async(path)=> {
      calls.push(path)
      return new Response(null,{status})
    }), /sign out/i)
    assert.deepEqual(calls, ['/api/v1/auth/logout'])
  }
  logout()
  await loadCapabilities(async()=>response(sessionReader))
  const calls = []
  await assert.rejects(logoutSession(async(path)=> {
    calls.push(path)
    return new Response(null,{status:403})
  }), /sign out/i)
  assert.deepEqual(calls, ['/api/v1/auth/logout'])
  logout()
})

test('CSRF recovery requires an authenticated cookie session and cannot loop on forbidden logout', async () => {
  for (const discovered of [sessionReader,{...privateReader,role:null,can_read:false,signed_in:false,csrf_token:null}]) {
    logout()
    await loginWithCredential(key, async()=>response(privateReader))
    const calls = []
    await assert.rejects(logoutSession(async(path)=> {
      calls.push(path)
      return path.endsWith('/logout') ? new Response(null,{status:403}) : response(discovered)
    }), /sign out/i)
    assert.deepEqual(calls, discovered.csrf_token
      ? ['/api/v1/auth/logout','/api/v1/capabilities','/api/v1/auth/logout']
      : ['/api/v1/auth/logout','/api/v1/capabilities'])
  }
  logout()
})
