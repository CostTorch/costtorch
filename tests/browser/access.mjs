// Real DOM/browser checks against deterministic HTTP fixtures; API authorization
// is covered separately by the PostgreSQL access-policy integrations.
import assert from "node:assert/strict";
import { createServer } from "node:http";
import { spawn } from "node:child_process";
import { existsSync, readFileSync, mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, extname, resolve } from "node:path";
import { once } from "node:events";
import { cleanupBrowser } from "./lifecycle.mjs";
import { BrowserCommandError, waitForBrowserCondition } from "./readiness.mjs";
import { readyBrowserControl } from "./control-readiness.mjs";

const binary =
  process.env.BROWSER_BIN ||
  [
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    "/usr/bin/chromium",
    "/usr/bin/google-chrome",
  ].find(existsSync);
if (!binary)
  throw new Error("Set BROWSER_BIN to an installed Chrome/Chromium executable");
const key = "disposable-browser-test-key-".repeat(2);
let mode = "private";
let unauthorizedDataRequests = 0;
let ssoEnabled = false;
let sessionActive = false;
let failLogout = false;
let capabilityRequests = 0;
let sessionRequestsWithCsrf = 0;
let logoutCsrfRejections = 0;
let lastSsoProvider = "";
let oidcAuthorizeRequests = 0;
let oidcCallbackRequests = 0;
let denyOidc = false;
let signedInReportWindow;
const sessionCookie = "costtorch_session=browser-test-session";
const csrfToken = "browser-test-csrf-token";
const oidcState = "opaque-server-owned-oidc-state";
const oidcCode = "opaque-server-only-authorization-code";
const oidcPendingCookie = "costtorch_oidc_pending=browser-oidc-pending";
const providers = [
  { id: "authentik-oidc", label: "Company OIDC account", login_url: "/api/v1/auth/oidc/authentik-oidc/login" },
  { id: "authentik", label: "Company account", login_url: "/api/v1/auth/saml/authentik/login" },
  { id: "okta", label: "Okta", login_url: "/api/v1/auth/saml/okta/login" },
];
const uiRoot = process.env.COSTTORCH_UI_DIR || "ui";
// The synthetic IdP and callback model navigation only. The real backend tests
// validate code exchange, state, nonce, PKCE, issuer, and ID-token signatures.
const identityServer = createServer((request, response) => {
  const requestUrl = new URL(request.url, "http://localhost");
  assert.equal(requestUrl.pathname, "/authorize");
  assert.equal(requestUrl.searchParams.get("state"), oidcState);
  assert.equal(requestUrl.searchParams.get("redirect_uri"), url + "/api/v1/auth/oidc/authentik-oidc/callback");
  oidcAuthorizeRequests += 1;
  response.setHeader("Cache-Control", "no-store");
  const callback = new URL("/api/v1/auth/oidc/authentik-oidc/callback", url);
  callback.searchParams.set("state", oidcState);
  if (denyOidc) callback.searchParams.set("error", "access_denied");
  else callback.searchParams.set("code", oidcCode);
  response.writeHead(302, { Location: callback.href });
  response.end();
});
identityServer.listen(0, "127.0.0.1");
await once(identityServer, "listening");
const identityUrl = "http://127.0.0.1:" + identityServer.address().port;
let reloadFixtureRequests = 0;
const server = createServer(async (request, response) => {
  const requestUrl = new URL(request.url, "http://localhost");
  const path = requestUrl.pathname;
  response.setHeader("Cache-Control", "no-store");
  if (path === "/fixture/reload-controls") {
    const generation = ++reloadFixtureRequests;
    if (generation > 1) await new Promise(resolve => setTimeout(resolve, 300));
    response.setHeader("Content-Type", "text/html; charset=utf-8");
    response.end(`<body><h1>Shared workspace · publisher</h1><script>
      window.fixtureReloadGeneration = ${generation};
      window.fixtureReloadClicks = 0;
      setTimeout(() => {
        const button = document.createElement('button');
        button.textContent = 'Sign out';
        button.onclick = () => { window.fixtureReloadClicks++; window.fixtureReloadActionGeneration = ${generation}; };
        document.body.appendChild(button);
      }, 100);
    </script></body>`);
    return;
  }
  if (path.startsWith("/api/v1/")) {
    response.setHeader("Content-Type", "application/json");
    const cookiePresent = (request.headers.cookie || "").split("; ").includes(sessionCookie);
    const cookieSession = cookiePresent && sessionActive;
    const cookieSignedIn = ssoEnabled && cookieSession && !request.headers.authorization;
    const signedIn = request.headers.authorization === "Bearer " + key || cookieSignedIn;
    if (ssoEnabled && path === "/api/v1/auth/oidc/authentik-oidc/login") {
      const authorize = new URL("/authorize", identityUrl);
      authorize.searchParams.set("state", oidcState);
      authorize.searchParams.set("redirect_uri", url + "/api/v1/auth/oidc/authentik-oidc/callback");
      response.setHeader("Set-Cookie", oidcPendingCookie + "; HttpOnly; SameSite=Lax; Path=/");
      response.writeHead(302, { Location: authorize.href });
      response.end();
      return;
    }
    if (ssoEnabled && path === "/api/v1/auth/oidc/authentik-oidc/callback") {
      assert.equal(requestUrl.searchParams.get("state"), oidcState);
      assert.ok((request.headers.cookie || "").split("; ").includes(oidcPendingCookie));
      oidcCallbackRequests += 1;
      if (denyOidc) {
        assert.equal(requestUrl.searchParams.get("error"), "access_denied");
        response.writeHead(303, { Location: "/explore#sso-failed" });
        response.end();
        return;
      }
      assert.equal(requestUrl.searchParams.get("code"), oidcCode);
      lastSsoProvider = "authentik-oidc";
      sessionActive = true;
      response.setHeader("Set-Cookie", [
        sessionCookie + "; HttpOnly; SameSite=Lax; Path=/",
        "costtorch_oidc_pending=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0",
      ]);
      response.writeHead(303, { Location: "/explore#sso-complete" });
      response.end();
      return;
    }
    if (ssoEnabled && providers.some(provider => provider.login_url === path)) {
      lastSsoProvider = providers.find(provider => provider.login_url === path).id;
      sessionActive = true;
      response.setHeader("Set-Cookie", sessionCookie + "; HttpOnly; SameSite=Lax; Path=/");
      response.writeHead(303, { Location: "/explore#sso-complete" });
      response.end();
      return;
    }
    if (path === "/api/v1/auth/logout") {
      assert.equal(request.method, "POST");
      assert.equal(request.headers.origin, new URL(url).origin);
      if (ssoEnabled && cookieSession) {
        if (request.headers["x-costtorch-csrf"] !== csrfToken) {
          logoutCsrfRejections += 1;
          response.statusCode = 403;
          response.end(JSON.stringify({ success: false }));
          return;
        }
        if (failLogout) {
          response.statusCode = 503;
          response.end(JSON.stringify({ success: false }));
          return;
        }
      }
      if (cookiePresent) sessionActive = false;
      response.setHeader("Set-Cookie", "costtorch_session=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0");
      response.statusCode = 204;
      response.end();
      return;
    }
    const reader = mode === "demo" || mode === "public_read" || signedIn;
    let data;
    if (path.endsWith("/capabilities")) {
      capabilityRequests += 1;
      if (!ssoEnabled && cookiePresent) {
        response.setHeader("Set-Cookie", "costtorch_session=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0");
      }
      data = {
        mode,
        role:
          mode === "public_read" && signedIn
            ? "publisher"
            : reader
              ? "reader"
              : null,
        can_read: reader,
        can_write: false,
        can_edit: mode === "public_read" && signedIn,
        can_publish: mode === "public_read" && signedIn,
        actor: signedIn ? "1:Publisher" : "reader",
        signed_in: signedIn,
        csrf_token: cookieSignedIn ? csrfToken : null,
        sso_providers: ssoEnabled ? providers : [],
      };
    } else if (path.endsWith("/health"))
      data = { status: "ok", version: "browser-test" };
    else if (!reader) {
      unauthorizedDataRequests += 1;
      response.statusCode = 401;
      response.end(
        JSON.stringify({ success: false, error: { message: "Unauthorized" } }),
      );
      return;
    } else if (path.endsWith("/schema"))
      data = {
        columns: [{ name: "provider_name", data_type: "text" }],
        tag_keys: [],
        metrics: [
          {
            name: "effective_cost",
            aggregation: "sum",
            datasets: ["CostAndUsage"],
          },
        ],
      };
    else if (path.endsWith("/dimensions"))
      data = {
        dimensions: [
          {
            name: "provider",
            label: "Provider",
            type: "builtin",
            expression: "provider_name",
            revision: 1,
          },
        ],
      };
    else if (path.endsWith("/allocation-streams")) data = { streams: [] };
    else if (path.endsWith("/query")) {
      if (cookieSignedIn) {
        assert.equal(request.headers["x-costtorch-csrf"], csrfToken);
        sessionRequestsWithCsrf += 1;
        const chunks = [];
        for await (const chunk of request) chunks.push(chunk);
        const { spec } = JSON.parse(Buffer.concat(chunks));
        if (spec && !spec.distinct) signedInReportWindow = spec.time_range;
      }
      data = {
        rows: [
          {
            provider: "Browser Provider",
            effective_cost: "9007199254740993.125",
            billing_currency: "USD",
            count: 1,
          },
        ],
        row_count: 1,
        coverage: [
          {
            metric: "effective_cost",
            status: "partial",
            input_rows: "2",
            observed_rows: "1",
            provider_semantics_verified: false,
          },
        ],
        comparison_coverage: [],
      };
    } else data = {};
    response.end(JSON.stringify({ success: true, data }));
    return;
  }
  const file =
    path === "/favicon.svg" || path.startsWith("/js/") || path.startsWith("/css/")
      ? resolve(uiRoot, "." + path)
      : resolve(uiRoot, "index.html");
  response.setHeader(
    "Content-Type",
    extname(file) === ".svg" ? "image/svg+xml" : extname(file) === ".js"
      ? "text/javascript"
      : extname(file) === ".css"
        ? "text/css"
        : "text/html",
  );
  response.end(readFileSync(file));
});
server.listen(0, "127.0.0.1");
await once(server, "listening");
const url = "http://127.0.0.1:" + server.address().port;
const profile = mkdtempSync(join(tmpdir(), "costtorch-browser-"));
// Root CI containers cannot use Chrome's user-namespace sandbox. This process
// sees only synthetic loopback fixtures and its own disposable profile.
const sandboxFlags = process.getuid?.() === 0 ? ["--no-sandbox"] : [];
const ownProcessGroup = process.platform !== "win32";
const chrome = spawn(
  binary,
  [
    ...sandboxFlags,
    "--headless=new",
    "--remote-debugging-port=0",
    "--user-data-dir=" + profile,
    "--no-first-run",
    "--no-default-browser-check",
    "--disable-background-networking",
    "about:blank",
  ],
  { stdio: "ignore", detached: ownProcessGroup },
);
let socket;
const pending = new Map();
let sequence = 0;
const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
async function command(method, params = {}) {
  const id = ++sequence;
  const result = new Promise((resolve, reject) => {
    const timer = setTimeout(() => {
      pending.delete(id);
      reject(new Error("Browser command timed out: " + method));
    }, 10000);
    pending.set(id, {
      method,
      resolve: (value) => {
        clearTimeout(timer);
        resolve(value);
      },
      reject: (error) => {
        clearTimeout(timer);
        reject(error);
      },
    });
  });
  socket.send(JSON.stringify({ id, method, params }));
  return result;
}
async function evaluate(expression) {
  const result = await command("Runtime.evaluate", {
    expression,
    returnByValue: true,
    awaitPromise: true,
  });
  if (result.exceptionDetails)
    throw new Error(
      "Browser evaluation failed: " + JSON.stringify(result.exceptionDetails),
    );
  return result.result.value;
}
async function eventually(expression) {
  return waitForBrowserCondition(evaluate, expression, {
    diagnosticExpression: '(document.body?.innerText ?? "(Document body is not available)") + "\\n" + JSON.stringify({width:innerWidth,buttons:[...document.querySelectorAll("button")].map(b=>({text:b.textContent.trim(),visible:Boolean(b.getClientRects().length)}))})',
  });
}
let reloadGeneration = 0;
async function reloadReady(expression) {
  const marker = `costtorch-reload-${++reloadGeneration}`;
  await evaluate(`window.fixtureReloadMarker = ${JSON.stringify(marker)}`);
  await command("Page.reload");
  await eventually(`window.fixtureReloadMarker !== ${JSON.stringify(marker)} && document.readyState === 'complete' && (${expression})`);
}
async function clickReadyText(text) {
  await evaluate(`(async () => {
    const {element} = await (${readyBrowserControl.toString()})(() => [...document.querySelectorAll('button')].find(button => button.textContent.includes(${JSON.stringify(text)}) && button.getClientRects().length), ${JSON.stringify(text)});
    element.click();
  })()`);
}
let testFailure;
try {
  const portFile = join(profile, "DevToolsActivePort");
  for (let attempt = 0; attempt < 100 && !existsSync(portFile); attempt++)
    await wait(100);
  const [port] = readFileSync(portFile, "utf8").split(String.fromCharCode(10));
  const targets = await fetch("http://127.0.0.1:" + port + "/json/list").then(
    (response) => response.json(),
  );
  socket = new WebSocket(
    targets.find((target) => target.type === "page").webSocketDebuggerUrl,
  );
  await new Promise((resolve, reject) => {
    socket.addEventListener("open", resolve, { once: true });
    socket.addEventListener("error", reject, { once: true });
  });
  socket.addEventListener("message", (event) => {
    const message = JSON.parse(event.data);
    if (!message.id) return;
    const item = pending.get(message.id);
    if (!item) return;
    pending.delete(message.id);
    if (message.error) item.reject(new BrowserCommandError(item.method, message.error));
    else item.resolve(message.result);
  });
  await command("Page.navigate", { url: url + "/fixture/reload-controls" });
  await eventually('document.querySelector("button")?.textContent === "Sign out"');
  await reloadReady('document.body.innerText.includes("Shared workspace · publisher")');
  await clickReadyText('Sign out');
  assert.equal(await evaluate('window.fixtureReloadActionGeneration'), 2, 'Reload readiness must use the new document even when its heading is unchanged');
  assert.equal(await evaluate('window.fixtureReloadClicks'), 1, 'A delayed fresh control is activated exactly once');
  await command("Page.navigate", { url: url + "/explore" });
  await eventually('document.body.innerText.includes("Private CostTorch")');
  assert.equal(
    unauthorizedDataRequests,
    0,
    "private data routes must not mount before login",
  );
  await evaluate(
    'Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,"value").set.call(document.querySelector("#costtorch-api-key"),' +
      JSON.stringify(key) +
      '); document.querySelector("#costtorch-api-key").dispatchEvent(new Event("input",{bubbles:true}))',
  );
  await evaluate('document.querySelector("form").requestSubmit()');
  await eventually(
    'document.body.innerText.includes("9,007,199,254,740,993.13")',
  );
  await eventually('document.body.innerText.includes("Partial total")');
  await evaluate(`document.querySelector('[aria-label="Cost overview"] summary').click()`);
  await eventually(
    'document.body.innerText.includes("1 of 2 scoped input rows observed; totals are partial")',
  );
  assert.equal(
    await evaluate(
      'Object.values(localStorage).join(" ").includes(' +
        JSON.stringify(key) +
        ') || Object.values(sessionStorage).join(" ").includes(' +
        JSON.stringify(key) +
        ") || location.href.includes(" +
        JSON.stringify(key) +
        ")",
    ),
    false,
    "credential must never enter browser storage or URLs",
  );
  await evaluate('document.querySelector("a[href*=dimensions]").click()');
  await eventually('document.body.innerText.includes("Read-only access")');
  assert.notEqual(
    await evaluate(
      'Array.from(document.querySelectorAll("button")).find(button=>button.textContent.includes("Apply dimension"))?.disabled',
    ),
    false,
  );
  // A session may be established outside an API-key page, then SSO disabled.
  // Capability discovery forgets that cookie without revoking its durable token.
  sessionActive = true;
  await command("Network.setCookie", {
    url, name: "costtorch_session", value: "browser-test-session", httpOnly: true, sameSite: "Lax",
  });
  const beforeDisabledLogout = capabilityRequests;
  await evaluate(
    'Array.from(document.querySelectorAll("button")).find(button=>button.textContent.includes("Sign out")).click()',
  );
  await eventually('document.body.innerText.includes("Private CostTorch")');
  assert.equal(sessionActive, false, "disabled SSO logout must revoke before discovery can lose the cookie");
  assert.equal(capabilityRequests, beforeDisabledLogout + 1, "disabled logout discovers capabilities only after revocation");
  assert.equal(
    await evaluate(
      'document.body.innerText.includes("9,007,199,254,740,993.13")',
    ),
    false,
  );
  mode = "demo";
  await command("Page.navigate", { url: url + "/dimensions" });
  await eventually('document.body.innerText.includes("Read-only demo")');
  assert.notEqual(
    await evaluate(
      'Array.from(document.querySelectorAll("button")).find(button=>button.textContent.includes("Apply dimension"))?.disabled',
    ),
    false,
  );
  mode = "public_read";
  await command("Page.navigate", { url: url + "/explore" });
  await eventually(
    'document.body.innerText.includes("Sign in to collaborate")',
  );
  await eventually('document.body.innerText.includes("9,007,199,254,740,993.13")');
  assert.equal(await evaluate('document.querySelector(".login-card") !== null'), false, "unconfigured public analytics do not require login");
  assert.equal(await evaluate('document.querySelectorAll("a[href^=\'/api/v1/auth/\']").length'), 0, "unconfigured deployments do not advertise SSO choices");
  for (const width of [390, 320]) {
    await command("Emulation.setDeviceMetricsOverride", {
      width,
      height: 1000,
      deviceScaleFactor: 1,
      mobile: false,
    });
    await evaluate('document.documentElement.style.fontSize="32px"');
    assert.equal(
      await evaluate(
        '(() => { const button=[...document.querySelectorAll("button")].find(b=>b.textContent.includes("Sign in to collaborate") && b.getClientRects().length); const rect=button?.getBoundingClientRect(); return Boolean(rect && rect.left>=0 && rect.right<=innerWidth); })()',
      ),
      true,
      "Public collaboration sign-in must remain visible at " +
        width +
        "px and 200% text",
    );
    await evaluate('document.documentElement.style.fontSize=""');
  }
  await evaluate(`document.querySelector('[aria-label="Open navigation"]').click()`);
  await eventually(`Boolean(document.querySelector('[role="dialog"]'))`);
  await evaluate(`Array.from(document.querySelectorAll('[role="dialog"] button')).find(button=>button.textContent.includes("Sign in to collaborate")).click()`);
  await eventually(`!document.querySelector('[role="dialog"]')`);
  await eventually('document.querySelector("#costtorch-api-key") !== null');
  await evaluate(
    'Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,"value").set.call(document.querySelector("#costtorch-api-key"),' +
      JSON.stringify(key) +
      '); document.querySelector("#costtorch-api-key").dispatchEvent(new Event("input",{bubbles:true}))',
  );
  await evaluate('document.querySelector("form").requestSubmit()');
  await eventually(
    'document.body.innerText.includes("Shared · publisher")',
  );
  await evaluate(
    'Array.from(document.querySelectorAll("button")).find(button=>button.textContent.includes("Sign out") && button.getClientRects().length).click()',
  );
  await eventually(
    'document.body.innerText.includes("Sign in to collaborate")',
  );
  assert.equal(
    await evaluate('document.querySelector("#costtorch-api-key") !== null'),
    false,
    "public logout preserves anonymous analytics",
  );
  mode = "private";
  ssoEnabled = true;
  const reportWindow = { start: "2025-01-01", end: "2025-03-01", granularity: "monthly" };
  const reportSearch = new URLSearchParams({
    q: JSON.stringify({ dimensions: ["provider"], metrics: ["effective_cost"], time_range: reportWindow }),
    limit: "25",
  });
  await command("Page.navigate", { url: url + "/explore?" + reportSearch });
  await eventually('document.body.innerText.includes("Continue with Company account")');
  assert.deepEqual(
    await evaluate('Array.from(document.querySelectorAll(".login-card a")).map(link=>link.getAttribute("href"))'),
    providers.map(provider => provider.login_url),
    "OIDC choices appear first in the backend-provided order, followed by SAML",
  );
  assert.equal(await evaluate('document.querySelector("a[href=\'/api/v1/auth/oidc/authentik-oidc/login\']").target'), "_self");
  denyOidc = true;
  await evaluate('document.querySelector("a[href=\'/api/v1/auth/oidc/authentik-oidc/login\']").click()');
  await eventually('document.querySelector(".login-card [role=alert]")?.textContent.includes("Single sign-on could not be completed")');
  denyOidc = false;
  await evaluate('document.querySelector("a[href=\'/api/v1/auth/oidc/authentik-oidc/login\']").click()');
  await eventually('document.body.innerText.includes("9,007,199,254,740,993.13")');
  assert.equal(oidcAuthorizeRequests, 2, "each OIDC sign-in attempt navigates through the IdP");
  assert.equal(oidcCallbackRequests, 2, "only the server callback handles the authorization response");
  assert.equal(lastSsoProvider, "authentik-oidc");
  assert.equal(await evaluate('location.pathname'), "/explore", "the callback redirects to the application");
  assert.deepEqual(signedInReportWindow, reportWindow, "the authenticated Explorer queried the dates from the original shared report");
  assert.equal(await evaluate('new URLSearchParams(location.search).get("limit")'), "25", "retry preserves the requested report URL");
  assert.equal(await evaluate('sessionStorage.getItem("costtorch:sso-return")'), null, "the restored destination is consumed once");
  assert.equal(await evaluate('new URLSearchParams(location.search).has("code") || new URLSearchParams(location.search).has("state") || location.hash !== ""'), false, "the application URL excludes authorization response fields");
  const oidcCookies = (await command("Network.getCookies", { urls:[url] })).cookies;
  assert.equal(oidcCookies.some(cookie => cookie.name === "costtorch_oidc_pending"), false, "the callback consumes the pending cookie");
  assert.equal(oidcCookies.find(cookie => cookie.name === "costtorch_session")?.httpOnly, true, "the resulting OIDC session cookie is HttpOnly");
  assert.equal(await evaluate('document.cookie.includes("costtorch_session") || document.cookie.includes("costtorch_oidc_pending")'), false);
  for (const secret of [oidcState, oidcCode, csrfToken]) {
    assert.equal(
      await evaluate('Object.values(localStorage).join(" ").includes(' + JSON.stringify(secret) + ') || Object.values(sessionStorage).join(" ").includes(' + JSON.stringify(secret) + ') || document.body.innerText.includes(' + JSON.stringify(secret) + ')'),
      false,
      "OIDC response data and CSRF never enter client storage or rendered content",
    );
  }
  await reloadReady('document.body.innerText.includes("9,007,199,254,740,993.13")');
  assert.equal(oidcAuthorizeRequests, 2, "the backend cookie session survives refresh without another OIDC authorization");
  await clickReadyText('Sign out');
  await eventually('document.body.innerText.includes("Continue with Company OIDC account")');
  assert.equal(sessionActive, false, "OIDC logout revokes the shared server session");
  await evaluate('document.querySelector("a[href=\'/api/v1/auth/oidc/authentik-oidc/login\']").click()');
  await eventually('document.body.innerText.includes("9,007,199,254,740,993.13")');
  // SCIM deactivation uses the same revoked-session response as expiration.
  sessionActive = false;
  await evaluate('document.querySelector("a[href*=dimensions]").click()');
  await eventually('document.body.innerText.includes("Continue with Company OIDC account")');
  assert.equal(await evaluate('document.body.innerText.includes("Read-only access")'), false, "revoked OIDC identity removes protected content");
  await evaluate('document.querySelector("a[href=\'/explore\']").click()');
  await eventually('location.pathname === "/explore" && document.body.innerText.includes("Continue with Company account")');
  assert.equal(
    await evaluate('document.querySelector("a[href=\'/api/v1/auth/saml/authentik/login\']").target'),
    "_self",
    "SSO login must navigate through the server rather than the client router",
  );
  assert.equal(await evaluate('document.querySelector("#costtorch-api-key")'), null, "SSO replaces API-key login");
  // Simulate an SSO configuration change while an existing bearer tab stays open.
  ssoEnabled = false;
  await reloadReady('document.querySelector("#costtorch-api-key") !== null');
  await evaluate(
    'Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,"value").set.call(document.querySelector("#costtorch-api-key"),' +
      JSON.stringify(key) +
      '); document.querySelector("#costtorch-api-key").dispatchEvent(new Event("input",{bubbles:true}))',
  );
  await evaluate('document.querySelector("form").requestSubmit()');
  await eventually('document.body.innerText.includes("9,007,199,254,740,993.13")');
  ssoEnabled = true;
  sessionActive = true;
  await command("Network.setCookie", {
    url, name: "costtorch_session", value: "browser-test-session", httpOnly: true, sameSite: "Lax",
  });
  const beforeRecovery = capabilityRequests;
  const beforeCsrfRejections = logoutCsrfRejections;
  await evaluate('Array.from(document.querySelectorAll("button")).find(button=>button.textContent.includes("Sign out") && button.getClientRects().length).click()');
  await eventually('document.body.innerText.includes("Continue with Company account")');
  assert.equal(logoutCsrfRejections, beforeCsrfRejections + 1, "undiscovered cookie CSRF is recovered only after the first logout is forbidden");
  assert.equal(capabilityRequests, beforeRecovery + 2, "configured logout recovers cookie CSRF and refreshes after revocation");
  assert.equal(sessionActive, false, "mixed bearer/cookie logout revokes the external browser session");
  await evaluate('document.querySelector("a[href=\'/api/v1/auth/saml/authentik/login\']").click()');
  await eventually('document.body.innerText.includes("9,007,199,254,740,993.13")');
  assert.equal(lastSsoProvider, "authentik");
  assert.ok(sessionRequestsWithCsrf > 0, "cookie analytics requests must carry the in-memory CSRF token");
  assert.equal(await evaluate('document.cookie.includes("costtorch_session")'), false, "session cookie is HttpOnly");
  assert.equal(
    await evaluate('Object.values(localStorage).join(" ").includes(' + JSON.stringify(csrfToken) + ') || Object.values(sessionStorage).join(" ").includes(' + JSON.stringify(csrfToken) + ')'),
    false,
    "CSRF token must never enter browser storage",
  );
  await reloadReady('document.body.innerText.includes("9,007,199,254,740,993.13")');
  assert.equal(await evaluate('document.body.innerText.includes("Continue with Company account")'), false, "SSO session survives a page refresh");

  failLogout = true;
  const beforeFailedLogout = capabilityRequests;
  await evaluate('Array.from(document.querySelectorAll("button")).find(button=>button.textContent.includes("Sign out") && button.getClientRects().length).click()');
  await eventually('document.body.innerText.includes("Sign out could not be verified")');
  assert.equal(sessionActive, true, "failed logout leaves the server session alive for a retry");
  assert.equal(capabilityRequests, beforeFailedLogout, "failed logout must not refresh capabilities");
  assert.equal(await evaluate('document.body.innerText.includes("9,007,199,254,740,993.13")'), false, "protected content is hidden on logout failure");
  failLogout = false;
  await evaluate('Array.from(document.querySelectorAll("button")).find(button=>button.textContent.includes("Sign out") && button.getClientRects().length).click()');
  await eventually('document.body.innerText.includes("Continue with Company account")');
  assert.equal(sessionActive, false, "successful sign-out revokes the session before showing login");

  await evaluate('document.querySelector("a[href=\'/api/v1/auth/saml/okta/login\']").click()');
  await eventually('document.body.innerText.includes("9,007,199,254,740,993.13")');
  assert.equal(lastSsoProvider, "okta", "the UI supports an independently configured second SAML provider");
  const beforeExpiredRequest = unauthorizedDataRequests;
  sessionActive = false;
  await evaluate('document.querySelector("a[href*=dimensions]").click()');
  await eventually('document.body.innerText.includes("Continue with Company account")');
  assert.ok(unauthorizedDataRequests > beforeExpiredRequest, "expired cookie session causes a 401 that returns the UI to login");

  mode = "public_read";
  await command("Page.navigate", { url: url + "/explore" });
  await eventually('document.body.innerText.includes("Sign in to collaborate")');
  await evaluate('Array.from(document.querySelectorAll("button")).find(button=>button.textContent.includes("Sign in to collaborate") && button.getClientRects().length).click()');
  await eventually('document.body.innerText.includes("Continue with Company account")');
  denyOidc = true;
  await evaluate('document.querySelector("a[href=\'/api/v1/auth/oidc/authentik-oidc/login\']").click()');
  await eventually('document.querySelector(".login-card [role=alert]")?.textContent.includes("Single sign-on could not be completed")');
  assert.equal(await evaluate('location.search'), "", "the retry screen omits provider callback parameters");
  assert.equal(await evaluate('document.activeElement?.id'), "sign-in-heading");
  await clickReadyText('Continue as guest');
  await eventually('document.body.innerText.includes("9,007,199,254,740,993.13")');
  assert.equal(await evaluate('location.hash'), "", "continuing as a guest clears the retry marker");
  assert.equal(await evaluate('sessionStorage.getItem("costtorch:sso-return")'), null, "continuing as a guest clears the pending destination");
  denyOidc = false;
  await clickReadyText('Sign in to collaborate');
  await eventually('document.body.innerText.includes("Continue with Company account")');
  assert.equal(await evaluate('document.querySelector("#costtorch-api-key")'), null, "public collaboration uses SSO");
  await evaluate('document.querySelector("a[href=\'/api/v1/auth/saml/authentik/login\']").click()');
  await eventually('document.body.innerText.includes("Shared · publisher")');
  await reloadReady('document.body.innerText.includes("Shared · publisher")');
  await clickReadyText('Sign out');
  await eventually('document.body.innerText.includes("Sign in to collaborate")');
  assert.equal(sessionActive, false, "public-read sign out revokes SSO and preserves anonymous analytics");
  console.log(
    "Real Chrome: API-key access, exact costs, demo/public controls, OIDC redirect/callback and SAML providers, SSO error recovery and shared report restoration, cookie refresh/CSRF, logout failure/retry, mixed bearer/cookie logout and SSO disabling, revoked sessions, secret non-persistence, and public-read SSO sign-out passed",
  );
} catch (error) {
  testFailure = error;
  throw error;
} finally {
  try {
    await cleanupBrowser({
      chrome,
      ownProcessGroup,
      socket,
      server,
      profile,
      testFailure,
    });
  } finally {
    await new Promise((resolve, reject) => identityServer.close(error => error ? reject(error) : resolve()));
  }
}
