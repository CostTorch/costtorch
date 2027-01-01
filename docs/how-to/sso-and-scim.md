# Connect SSO and SCIM

Set up single sign-on (OIDC or SAML 2.0) and optional SCIM 2.0 user/group provisioning with Authentik, Okta, or another standards-compliant identity provider.

- **Use OIDC** for new integrations—it uses authorization code + PKCE (`S256`) and avoids SAML's cross-site POST cookie restrictions.
- **Use SAML 2.0** when your IdP requires it.
- **Add SCIM 2.0** when you want automated provisioning, group-based role sync, and instant session revocation on offboarding. SCIM manages identities and roles; it doesn't add a browser login button.

For exhaustive config fields, cookie rules, and protocol limits, see the Authentication and provisioning reference.

## Prerequisites

- An HTTPS deployment origin (replace `https://cost.example.com` below with yours; literal loopback HTTP is allowed only for local dev)
- PostgreSQL® with all migrations applied (`costtorch migrate`)
- `COSTTORCH_ACCESS_MODE` set to `private` (login required for everything) or `public_read` (anonymous analytics, login for collaboration)
- Distinct `COSTTORCH_READER_KEY` and `COSTTORCH_WRITER_KEY` bootstrap secrets (32–512 bytes each; still required for admin/recovery alongside SSO)
- An immutable user identifier from your IdP (OIDC `sub` or persistent SAML `NameID`)—CostTorch never links accounts by email or display name

> CostTorch runs one organization per database. Multiple IdP connections share the same workspace and cost data.

---

## Option A: Set Up OIDC (Recommended)

### 1. Register CostTorch in Your IdP

#### Authentik
Create an OAuth2/OpenID provider (provider ID `authentik-oidc` below):
- **Client type:** Confidential · **Grant:** Authorization Code
- **Redirect URI (strict):** `https://cost.example.com/api/v1/auth/oidc/authentik-oidc/callback`
- **Subject mode:** Based on User's hashed ID · **Issuer mode:** Each provider has a different issuer
- **Signing Key:** RSA certificate-key pair (leaving it blank uses HS256, which CostTorch rejects) · **Encryption Key:** None
- **Scopes:** `openid`, `profile`, optional `email` · **Include claims in ID token:** Enabled

Associate the provider with the application and bind the users or groups that should have access. The default `profile` mapping supplies group names in the `groups` claim when **Include claims in ID token** is enabled. Record the client ID, client secret, and exact issuer, typically `https://auth.example.com/application/o/costtorch/` with its trailing slash. [authentik provider setup](https://docs.goauthentik.io/add-secure-apps/providers/oauth2/create-oauth2-provider) · [authentik scope mappings](https://docs.goauthentik.io/add-secure-apps/providers/property-mappings/)

#### Okta
Create an **OIDC – Web Application** integration (provider ID `okta-oidc`):
- **Grant:** Authorization Code
- **Sign-in redirect URI:** `https://cost.example.com/api/v1/auth/oidc/okta-oidc/callback`
- **Client auth:** Client secret (`client_secret_basic`)
- **Issuer:** `https://example.okta.com` for the org authorization server, or your custom server issuer such as `https://example.okta.com/oauth2/default`
- **Assignments:** Assign the users or groups that should have access to CostTorch.
- **Groups (optional):** Configure an allowlist of CostTorch role groups in the app's **Sign On** settings for the org server, or add the `groups` claim to the custom server's **ID Token** and select **Always**. Request `"groups"` in CostTorch's `scopes` and map each exact group name to a role. CostTorch reads group claims from the signed ID token.

[Okta web app setup](https://developer.okta.com/docs/guides/sign-into-web-app-redirect/main/) · [Okta group claims](https://developer.okta.com/docs/guides/customize-tokens-groups-claim/main/)

#### Any Other OIDC Provider
Register `/api/v1/auth/oidc/{provider_id}/callback`, enable Authorization Code + `S256` PKCE + asymmetric signing (`RS*`, `PS*`, `ES*`, or `EdDSA`), and confirm discovery advertises `code` and `S256`. If endpoints live on another origin than the issuer, list that origin in `allowed_endpoint_origins`.

### 2. Configure and Restart CostTorch

Create `/etc/costtorch/oidc.json` (mount read-only; never put client secrets inside JSON):

```json
{
  "public_url": "https://cost.example.com",
  "session_ttl_seconds": 28800,
  "providers": [
    {
      "id": "authentik-oidc",
      "label": "Company account",
      "issuer": "https://auth.example.com/application/o/costtorch/",
      "client_id": "costtorch",
      "client_secret_env": "COSTTORCH_AUTHENTIK_CLIENT_SECRET",
      "scopes": ["profile"],
      "default_role": "reader",
      "role_claim": "groups",
      "role_mappings": {
        "costtorch-editors": "editor",
        "costtorch-publishers": "publisher",
        "costtorch-admins": "administrator"
      }
    }
  ]
}
```

For Okta, replace the authentik provider with the following entry. To offer both sign-in choices, put both entries in the `providers` array and use distinct labels. Each provider scopes its own user identities.

```json
{
  "id": "okta-oidc",
  "label": "Okta",
  "issuer": "https://example.okta.com",
  "client_id": "YOUR_OKTA_CLIENT_ID",
  "client_secret_env": "COSTTORCH_OKTA_CLIENT_SECRET",
  "token_endpoint_auth_method": "client_secret_basic",
  "scopes": ["profile"],
  "default_role": "reader"
}
```

Generate a shared 32-byte tracker key (`openssl rand -hex 32`) and set these environment variables identically on every replica:

- `COSTTORCH_OIDC_CONFIG=/etc/costtorch/oidc.json`
- `COSTTORCH_OIDC_TRACKER_KEY=<64-hex-char secret>`
- `COSTTORCH_AUTHENTIK_CLIENT_SECRET` or `COSTTORCH_OKTA_CLIENT_SECRET` for each configured provider, with the corresponding app's secret. A mounted `client_secret_file` can replace `client_secret_env`.

Restart CostTorch. Invalid config or unreachable discovery fails startup immediately.

---

## Option B: Set Up SAML 2.0

### 1. Register CostTorch in Your IdP and Download Metadata XML

Use provider ID `authentik` or `okta` (keep IDs unique across OIDC and SAML):
- **ACS / Single sign-on URL:** `https://cost.example.com/api/v1/auth/saml/{id}/acs` (`HTTP-POST`)
- **Entity ID / Audience URI:** `https://cost.example.com/api/v1/auth/saml/{id}/metadata`
- **NameID format:** Persistent, backed by an immutable identifier (never an editable email address)
- **Signatures:** Sign **both** Response and Assertion using `RSA-SHA256` / `SHA256`; keep AuthnRequest signing, assertion encryption, and Single Logout disabled
- **Role attribute (optional):** e.g. `http://schemas.xmlsoap.org/claims/Group` in Authentik, or a multivalue group attribute in Okta

Download the IdP metadata XML and save it beside your config (for example `/etc/costtorch/saml/authentik.xml`). CostTorch never fetches remote metadata URLs.

### 2. Configure and Restart CostTorch

Create `/etc/costtorch/saml/config.json`:

```json
{
  "public_url": "https://cost.example.com",
  "session_ttl_seconds": 28800,
  "providers": [
    {
      "id": "authentik",
      "label": "Company account",
      "metadata_path": "authentik.xml",
      "default_role": "reader",
      "role_attribute": "http://schemas.xmlsoap.org/claims/Group",
      "role_mappings": {
        "costtorch-editors": "editor",
        "costtorch-publishers": "publisher",
        "costtorch-admins": "administrator"
      }
    }
  ]
}
```

Generate a shared tracker key (`openssl rand -hex 32`), set `COSTTORCH_SAML_CONFIG=/etc/costtorch/saml/config.json` and `COSTTORCH_SAML_TRACKER_KEY=<64-hex-char secret>`, and restart CostTorch.

> **Local HTTP dev note:** SAML's HTTP pending cookie uses `SameSite=Lax`, so both CostTorch and the IdP must share the same loopback hostname and HTTP scheme (for example `http://localhost:8080` and `http://localhost:9000`). Remote HTTPS IdPs require HTTPS on CostTorch.

---

## Verify Login

1. Check capability discovery:

   ```bash
   curl --fail https://cost.example.com/api/v1/capabilities
   ```

   Confirm `sso_providers` lists your configured provider(s) (OIDC appears before SAML). For SAML, also check `GET /api/v1/auth/saml/{id}/metadata`.
2. Open CostTorch in a fresh browser window (in `public_read`, click **Sign in to collaborate**), sign in with a test account, confirm your workspace role survives a page refresh, and verify **Sign out** ends the local CostTorch session.
3. Cancel a sign-in that returns to CostTorch or try an expired callback to confirm the app shows a retry prompt. In `public_read`, **Continue as guest** returns to anonymous analytics.
4. Open a shared report in a signed-out tab and sign in with SSO. The browser keeps that report address in the current tab for five minutes and returns to it after CostTorch confirms the session. If browser storage is unavailable or the address expires, sign-in opens the default Cost Explorer.

---

## Optional: Connect SCIM 2.0 Provisioning

SCIM overrides login-time role claims and atomically revokes sessions when you deactivate or delete a user.

### 1. Generate a Dedicated SCIM Token and Digest

```bash
python3 - <<'PY'
import hashlib, secrets
token = secrets.token_hex(32)
print("Bearer token:", token)
print("token_hash:  ", hashlib.sha256(token.encode("ascii")).hexdigest())
PY
```

Store the raw token in your secret manager for the IdP; CostTorch only stores `token_hash`.

### 2. Create `/etc/costtorch/scim.json`

Bind the connection to the exact login protocol, `provider_id`, and `issuer`:

```json
{
  "public_url": "https://cost.example.com",
  "connections": [
    {
      "id": "authentik",
      "bindings": [
        {
          "protocol": "oidc",
          "provider_id": "authentik-oidc",
          "issuer": "https://auth.example.com/application/o/costtorch/"
        }
      ],
      "token_hash": "<SHA-256 hex digest>",
      "default_role": "reader",
      "group_role_mappings": {},
      "group_id_role_mappings": {}
    }
  ]
}
```

Set `COSTTORCH_SCIM_CONFIG=/etc/costtorch/scim.json` and restart CostTorch.

### 3. Configure the IdP Client

- **Base URL:** `https://cost.example.com/scim/v2/authentik`
- **Auth:** Static Bearer token (the raw token from step 1)
- **User `externalId`:** Must match the immutable login subject (OIDC `sub` or persistent SAML `NameID`). Never map email or editable usernames.
- **Authentik:** Attach the SCIM provider as a backchannel provider on the SSO application and restrict user bindings (without user bindings, Authentik syncs all users). Default `externalId` matches Authentik's hashed OIDC subject and persistent SAML NameID.
- **Okta:** Enable **Create Users**, **Update User Attributes**, and **Deactivate Users** (keep password sync off). Because Okta's Group Push often omits Group `externalId`, push groups first and map their returned CostTorch UUIDs in `group_id_role_mappings`, then restart CostTorch.

Test create, role update, deactivation, and reactivation with a disposable account before assigning production users.

> **Retiring a login provider:** Keep its binding in `scim.json` if the same actor still signs in through another bound provider—removing a persisted SCIM binding quarantines the entire managed actor and revokes its sessions.

## Troubleshooting

| Symptom | What to check |
| --- | --- |
| Server fails to start | Verify JSON fields, file permissions, secret env vars, HTTPS origin, exact discovery issuer, or SAML metadata signing cert |
| IdP rejects redirect / request | Check exact callback/ACS URL, SAML audience URI, and that signed AuthnRequests are disabled |
| Callback rejected or expired | Always start login from CostTorch (requests expire after 5 min and are single-use); sync clocks; use HTTPS for cross-site SAML POST |
| User gets `reader` instead of mapped role | Check exact claim/attribute name and exact group value; for OIDC confirm the claim is in the signed ID token; for SCIM check `group_role_mappings` / `group_id_role_mappings` |
| Provisioned user can't sign in | Confirm the user is `active: true` in SCIM and their SCIM `externalId` exactly matches the login subject |
| Revoked user can't sign in | Manual administrator revocations aren't cleared by a fresh login |
