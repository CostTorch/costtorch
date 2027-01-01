import { Appearance } from "./components/ui/Appearance.jsx";
import { Badge } from './components/ui/Data.jsx'
import { Button, Input } from './components/ui/Controls.jsx'
import { useEffect, useRef, useState } from "react";
import { Link, Outlet, useLocation, useNavigate } from "react-router-dom";

import { AccessContext } from "./lib/access-context.jsx";
import { formatBuildRevision } from "./lib/format.mjs";
import {
  loadCapabilities,
  loginWithCredential,
  logoutSession,
} from "./lib/access.mjs";
import { clearSsoReturn, rememberSsoReturn, SSO_COMPLETE, SSO_FAILED, takeSsoReturn } from "./lib/sso-return.mjs";
import { PageLayout } from "./components/ui/PageLayout.jsx";

const sourceUrl = import.meta.env.VITE_COSTTORCH_SOURCE_URL;

function Icon({ children }) {
  return (
    <svg data-slot="icon" viewBox="0 0 20 20" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      {children}
    </svg>
  );
}

const nav = [
  {
    group: "Analyze",
    href: "/explore",
    label: "Cost Explorer",
    icon: (
      <Icon>
        <path d="M3 3v13h14M6 12l3-4 3 2 4-6" />
      </Icon>
    ),
  },
  {
    group: "Analyze",
    href: "/charts",
    label: "Published charts",
    icon: (
      <Icon>
        <rect x="2" y="3" width="16" height="14" rx="2" />
        <path d="M6 13v-2m4 2V7m4 6V9" />
      </Icon>
    ),
  },
  {
    group: "Manage",
    href: "/ingestion",
    label: "Ingestion",
    icon: (
      <Icon>
        <path d="M10 2.5v9m-3-3 3 3 3-3M4 10l-2 5v2h16v-2l-2-5M3 14h4l1 2h4l1-2h4" />
      </Icon>
    ),
  },
  {
    group: "Manage",
    href: "/dimensions",
    label: "Dimensions",
    icon: (
      <Icon>
        <path d="m10 2 8 4.5-8 4.5-8-4.5L10 2Zm-8 8.5 8 4.5 8-4.5M2 14l8 4.5 8-4.5" />
      </Icon>
    ),
  },
];

function workspaceLabel(access) {
  if (!access) return "";
  if (access.mode === "demo") return "Read-only demo";
  if (access.mode === "public_read") return `Shared · ${access.role || "reader"}`;
  return access.role ? `Private · ${access.role}` : "Private workspace";
}

function AppSidebar({ access, onLogout, onLogin, signingOut }) {
  const { pathname } = useLocation();

  return (
    <div className="app-sidebar flex h-full flex-col gap-8 overflow-y-auto px-4 pt-6 pb-4">
      <div className="flex items-center gap-3 px-2">
        <img src="/favicon.svg" alt="" width="36" height="36" />
        <div>
          <span className="block text-[1.375rem]/6 font-semibold tracking-[-.035em]">CostTorch</span>
          <span className="brand-caption">Explore FOCUS™ billing data.</span>
        </div>
      </div>
      <nav aria-label="Main navigation" className="flex flex-1 flex-col gap-6">
        {["Analyze", "Manage"].map((group) => (
          <div key={group} className="space-y-1">
            <h2 className="px-3 pb-1 text-xs font-medium">{group}</h2>
            {nav.filter((item) => item.group === group).map((item) => {
              const current = pathname === item.href || pathname.startsWith(item.href + "/") ||
                (item.href === "/dimensions" && pathname.startsWith("/proposals"));
              return (
                <Link key={item.href} to={item.href} aria-current={current ? "page" : undefined}>
                  {item.icon}
                  {item.label}
                </Link>
              );
            })}
          </div>
        ))}
      </nav>
      <Appearance />
      <div className="border-t border-white/15 pt-4">
        <div className="space-y-2 px-2">
          <p className="flex items-center gap-2 text-xs font-medium text-inherit">
            <svg aria-hidden="true" viewBox="0 0 20 20" className="size-4 shrink-0 fill-none stroke-current" strokeWidth="1.5"><circle cx="10" cy="10" r="8" /><circle cx="10" cy="8" r="2.5" /><path d="M5 16a5 5 0 0 1 10 0" /></svg>
            {workspaceLabel(access)}
          </p>
          {access?.can_read &&
          (access.mode === "private" || access.signed_in) ? (
            <Button outline onClick={onLogout} disabled={signingOut} className="sidebar-signout">
              {signingOut ? "Signing out…" : "Sign out"}
            </Button>
          ) : onLogin && access?.mode === "public_read" && access.can_read ? (
            <Button outline onClick={onLogin}>
              Sign in to collaborate
            </Button>
          ) : null}
        </div>
      </div>
    </div>
  );
}

function AppNavbar({ access, onLogin, onLogout, signingOut }) {
  return (
    <div className="flex min-w-0 flex-1 flex-wrap items-center gap-2">
      <span className="text-sm font-semibold tracking-tight">CostTorch</span>
      <span className="flex-1" />
      {access && <Badge color="zinc">{workspaceLabel(access)}</Badge>}
      {access?.can_read && (access.mode === "private" || access.signed_in) ? (
        <Button outline onClick={onLogout} disabled={signingOut}>
          {signingOut ? "Signing out…" : "Sign out"}
        </Button>
      ) : onLogin && access?.mode === "public_read" && access.can_read ? (
        <Button className="min-w-0 max-w-full" outline onClick={onLogin}>
          <span className="min-w-0 break-words">Sign in to collaborate</span>
        </Button>
      ) : null}
    </div>
  );
}

function Login({ onSignedIn, onCancel, mode, providers = [], ssoFailed }) {
  const [key, setKey] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const heading = useRef(null);
  const hasSso = providers.length > 0;
  useEffect(() => {
    heading.current?.focus();
  }, []);
  async function submit(event) {
    event.preventDefault();
    setBusy(true);
    setError("");
    try {
      const access = await loginWithCredential(key);
      setKey("");
      onSignedIn(access);
    } catch {
      setKey("");
      setError(
        "Credential was not accepted. Use your personal or agent API key.",
      );
    } finally {
      setBusy(false);
    }
  }
  return (
    <section aria-labelledby="sign-in-heading"
      className="login-card mx-auto max-w-md space-y-4 rounded-2xl border border-zinc-200 bg-surface p-6 sm:my-12 sm:p-8"
    >
      <h1 id="sign-in-heading" ref={heading} tabIndex={-1} className="text-2xl font-semibold tracking-tight">
        {mode === "public_read" ? "Sign in to CostTorch" : "Private CostTorch"}
      </h1>
      <p className="text-sm text-zinc-600">
        {hasSso
          ? "Use your organization account to continue."
          : "Sign in with your API key. Refreshing the page signs you out."}
      </p>
      {ssoFailed ? (
        <p role="alert" className="rounded-lg border border-red-200 bg-red-50 p-3 text-sm text-red-800">
          Single sign-on could not be completed. Try again or contact your workspace administrator to check your access.
        </p>
      ) : null}
      {hasSso ? (
        <div className="flex flex-col gap-3">
          {providers.map((provider) => (
            <Button
              key={provider.id} href={provider.login_url} target="_self" color="brand"
              onClick={(event) => {
                if (event.button === 0 && !event.metaKey && !event.ctrlKey && !event.shiftKey && !event.altKey) {
                  rememberSsoReturn();
                }
              }}
            >
              <span className="min-w-0 break-words">Continue with {provider.label}</span>
            </Button>
          ))}
        </div>
      ) : (
        <form onSubmit={submit} className="space-y-4">
          <label htmlFor="costtorch-api-key" className="block text-sm font-medium">
            API key
          </label>
          <Input
            id="costtorch-api-key"
            type="password"
            autoComplete="off"
            value={key}
            onChange={(event) => setKey(event.target.value)}
            required
            disabled={busy}
          />
          {error ? (
            <p role="alert" className="text-sm text-red-700">
              {error}
            </p>
          ) : null}
          <Button type="submit" color="brand" disabled={busy}>
            {busy ? "Checking…" : "Sign in"}
          </Button>
        </form>
      )}
      {onCancel ? (
        <Button plain onClick={onCancel} disabled={busy}>Continue as guest</Button>
      ) : null}
    </section>
  );
}

export function AppShell() {
  const { pathname, search, hash, key: locationKey } = useLocation();
  const navigate = useNavigate();
  const ssoFailed = hash === SSO_FAILED;
  const ssoComplete = hash === SSO_COMPLETE;
  useEffect(() => {
    // Route changes begin at the new page, including navigation from a card
    // farther down a library. Query-string updates retain analysis position.
    window.scrollTo({ top: 0, behavior: "instant" });
    document.getElementById("main-content")?.focus({ preventScroll: true });
    document.title = `CostTorch — ${pathname.startsWith("/ingestion") ? "Ingestion" : pathname.startsWith("/dimensions") || pathname.startsWith("/proposals") ? "Dimensions" : pathname.startsWith("/charts") ? "Published charts" : "Cost Explorer"}`;
  }, [pathname]);
  const [access, setAccess] = useState(null);
  const [accessError, setAccessError] = useState("");
  const [accessEpoch, setAccessEpoch] = useState(0);
  const [signingOut, setSigningOut] = useState(false);
  const [logoutError, setLogoutError] = useState("");
  const [loginLocation, setLoginLocation] = useState(null);
  useEffect(() => {
    let live = true;
    const refresh = () =>
      loadCapabilities()
        .then((capabilities) => {
          if (live) {
            setAccess(capabilities);
            setAccessError("");
            setAccessEpoch((value) => value + 1);
          }
        })
        .catch(() => {
          if (live) {
            setAccess(null);
            setAccessError("Unable to verify server access. Reload to retry.");
          }
        });
    const expired = () => {
      setAccess(null);
      setAccessEpoch((value) => value + 1);
      refresh();
    };
    refresh();
    window.addEventListener("costtorch-auth-expired", expired);
    return () => {
      live = false;
      window.removeEventListener("costtorch-auth-expired", expired);
    };
  }, []);
  useEffect(() => {
    if (!ssoComplete || !access) return;
    const cookieSession = access.signed_in && access.csrf_token;
    const destination = cookieSession ? takeSsoReturn() || "/explore" : `/explore${SSO_FAILED}`;
    navigate(destination, { replace: true });
  }, [access, navigate, ssoComplete]);
  async function signOut() {
    if (signingOut) return;
    setSigningOut(true);
    setLogoutError("");
    setAccessEpoch((value) => value + 1);
    try {
      setAccess(await logoutSession());
    } catch {
      setLogoutError("Sign out could not be verified. Your workspace is hidden. Retry signing out.");
    } finally {
      setSigningOut(false);
    }
  }
  function signedIn(capabilities) {
    setAccess({ ...capabilities, signed_in: true });
    setLogoutError("");
    setAccessEpoch((value) => value + 1);
    closeLogin();
  }
  function closeLogin() {
    clearSsoReturn();
    setLoginLocation(null);
    if (ssoFailed) navigate({ pathname, search, hash: "" }, { replace: true });
  }
  const [health, setHealth] = useState({ state: "checking", version: "", gitSha: "" });

  useEffect(() => {
    let live = true;
    const check = () =>
      fetch("/api/v1/health")
        .then(async (response) => {
          const body = await response.json().catch(() => null);
          if (!live) return;
          const data = body?.data;
          if (!response.ok && !data) throw new Error("health request failed");
          setHealth({
            state: response.ok && data?.status === "ok" ? "healthy" : "degraded",
            version: data?.version || "",
            gitSha: data?.git_sha || "",
          });
        })
        .catch(() => {
          if (live) setHealth((current) => ({ ...current, state: "unavailable" }));
        });

    check();
    const timer = window.setInterval(check, 30000);
    return () => {
      live = false;
      window.clearInterval(timer);
    };
  }, []);

  const build = formatBuildRevision(health.version, health.gitSha);
  const guest = access?.mode === "public_read" && access.can_read && !access.signed_in;
  const showLogin = access && (!access.can_read || (guest && (loginLocation === locationKey || ssoFailed)));
  const openLogin = showLogin ? undefined : () => setLoginLocation(locationKey);

  return (
    <AccessContext.Provider
      value={signingOut || logoutError || showLogin ? { can_read: false, can_write: false } : access || { can_read: false, can_write: false }}
    >
      <PageLayout
        key={`${accessEpoch}:${pathname}:${showLogin ? "login" : "workspace"}`}
        navbar={
          <AppNavbar
            access={access}
            onLogout={signOut}
            signingOut={signingOut}
            onLogin={openLogin}
          />
        }
        sidebar={
          <AppSidebar
            access={access}
            onLogout={signOut}
            signingOut={signingOut}
            onLogin={openLogin}
          />
        }
        footer={
          <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-1 border-t border-zinc-200/80 pt-3 text-xs text-zinc-500">
            <span className="flex flex-wrap gap-x-3">
              <a className="underline" href="https://docs.costtorch.dev/" rel="noreferrer" target="_blank">Documentation</a>
              <a className="underline" href="https://docs.costtorch.dev/glossary.html" rel="noreferrer" target="_blank">Glossary</a>
              <a className="underline" href="https://www.apache.org/licenses/LICENSE-2.0" rel="noreferrer">Apache-2.0</a>
              {sourceUrl && <a className="underline" href={sourceUrl} rel="noreferrer">Source code</a>}
              <a className="underline" href="/third-party-licenses.txt">UI licenses</a>
            </span>
            {build && (
              <span data-testid="footer-revision" className="inline-flex min-w-0 max-w-full items-center gap-1.5" title={build.title}>
                <span>Deployed</span>
                <code className="truncate rounded bg-zinc-100 px-1.5 py-0.5 font-mono text-[11px] text-zinc-700">
                  {build.label}
                </code>
              </span>
            )}
            <span className="w-full">FOCUS™ is a trademark of Joint Development Foundation Projects, LLC. <a className="underline" href="https://docs.costtorch.dev/notices.html" rel="noreferrer" target="_blank">Notices</a></span>
          </div>
        }
      >
        {signingOut ? (
          <p role="status">Signing out…</p>
        ) : logoutError ? (
          <p role="alert" className="text-sm text-red-700">{logoutError}</p>
        ) : !access ? (
          <p role="status">{accessError || "Checking server access…"}</p>
        ) : ssoComplete ? (
          <p role="status">Finishing sign-in…</p>
        ) : showLogin ? (
          <Login onSignedIn={signedIn} onCancel={guest ? closeLogin : undefined} mode={access.mode} providers={access.sso_providers} ssoFailed={ssoFailed} />
        ) : (
          <div key={accessEpoch}>
            {["unavailable", "degraded"].includes(health.state) && (
              <p role="status" className="mb-3 rounded-lg bg-amber-50 px-4 py-2 text-sm text-amber-900">
                Data service {health.state}. Some results may be unavailable.
              </p>
            )}
            <Outlet />
          </div>
        )}
      </PageLayout>
    </AccessContext.Provider>
  );
}
