# Set up single sign-on and user provisioning

Choose OpenID Connect (OIDC) or SAML 2.0 for sign-in. If your identity provider supports both, use OIDC to avoid cross-site POST cookie restrictions. Add SCIM 2.0 only if you want your identity provider to manage accounts and roles. SCIM doesn't provide a sign-in method.

## Before you start

- [Start a private server](../getting-started/import.md) behind HTTPS. Replace `https://cost.example.com` with its public origin. Keep the reader and writer keys configured for recovery.
- Assign only authorized users to the application in your identity provider. All providers connected to one CostTorch database share the same organization and billing data.
- Use a unique provider ID for each connection. Accounts use an immutable subject, not email or display name.
- Store secrets outside the JSON files. Mount configuration files read-only. For each sign-in protocol, generate a separate tracker key with `openssl rand -hex 32`. Store the same key on every replica for that protocol.

## Set up OIDC

1. Register a confidential web application with the redirect URI `https://cost.example.com/api/v1/auth/oidc/company-oidc/callback`.
2. Enable the authorization code flow with PKCE (`S256`). Confirm that discovery advertises `code` and `S256`. Use asymmetric ID token signing. Configure the provider to include the `groups` claim in the signed ID token if you use the role mappings below.
3. Save the following configuration as `/etc/costtorch/oidc.json`. Replace the issuer and client ID. Match the discovery issuer exactly, including any trailing slash. If a trusted endpoint uses a different origin, add that origin to `allowed_endpoint_origins` on the provider.

```json
{
  "public_url": "https://cost.example.com",
  "providers": [
    {
      "id": "company-oidc",
      "label": "Company account",
      "issuer": "https://id.example.com/",
      "client_id": "costtorch",
      "client_secret_env": "COSTTORCH_OIDC_CLIENT_SECRET",
      "scopes": ["profile"],
      "default_role": "reader",
      "role_claim": "groups",
      "role_mappings": {
        "costtorch-editors": "editor",
        "costtorch-publishers": "publisher"
      }
    }
  ]
}
```

Set `COSTTORCH_OIDC_CONFIG=/etc/costtorch/oidc.json`. Supply the tracker key in `COSTTORCH_OIDC_TRACKER_KEY` and the client secret in `COSTTORCH_OIDC_CLIENT_SECRET`. Restart CostTorch and [verify sign-in](#verify-sign-in).

## Set up SAML 2.0

Register an application with these settings:

| Setting | Value |
| --- | --- |
| Assertion consumer service URL | `https://cost.example.com/api/v1/auth/saml/company-saml/acs` (HTTP POST) |
| Entity ID and audience | `https://cost.example.com/api/v1/auth/saml/company-saml/metadata` |
| NameID | Persistent, immutable user ID |
| Signatures | Sign both response and assertion with RSA-SHA256 and SHA256 |
| Signed authentication requests, assertion encryption, and single logout | Disabled |

Download your identity provider's metadata to `/etc/costtorch/saml/idp.xml`. CostTorch reads local metadata only. Save the following configuration as `/etc/costtorch/saml/config.json`. Replace `groups` with the name of the multivalue attribute that contains group names.

```json
{
  "public_url": "https://cost.example.com",
  "providers": [
    {
      "id": "company-saml",
      "label": "Company SAML account",
      "metadata_path": "idp.xml",
      "default_role": "reader",
      "role_attribute": "groups",
      "role_mappings": {
        "costtorch-editors": "editor",
        "costtorch-publishers": "publisher"
      }
    }
  ]
}
```

Set `COSTTORCH_SAML_CONFIG=/etc/costtorch/saml/config.json` and supply the tracker key in `COSTTORCH_SAML_TRACKER_KEY`. Restart CostTorch.

## Verify sign-in

1. Request `GET /api/v1/capabilities`. Check that `data.sso_providers` lists the configured providers.
2. Open CostTorch in a private browser window. Sign in with a test account. Confirm that the account has the expected workspace role after a page refresh.
3. Choose **Sign out** and verify that the local CostTorch session ends.

## Set up SCIM provisioning (optional)

SCIM role mappings override claims from sign-in. Deactivating or deleting a managed user revokes that user's sessions.

### Generate a bearer token

Run the following command in a private terminal. Store the token in your secret manager. Put only its hash in the CostTorch configuration.

```bash
python3 - <<'PY'
import hashlib, secrets
token = secrets.token_hex(32)
print("Bearer token:", token)
print("token_hash:  ", hashlib.sha256(token.encode("ascii")).hexdigest())
PY
```

### Configure the connection

Save the following example as `/etc/costtorch/scim.json`. Replace the token hash and match the protocol, provider ID, and issuer to the sign-in connection. For SAML, use `saml`, the SAML provider ID, and the identity provider's entity ID.

```json
{
  "public_url": "https://cost.example.com",
  "connections": [
    {
      "id": "company",
      "bindings": [
        {
          "protocol": "oidc",
          "provider_id": "company-oidc",
          "issuer": "https://id.example.com/"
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

### Configure the provisioning client

1. Set the base URL to `https://cost.example.com/scim/v2/company`. Use the original bearer token, not its hash.
2. Map user `externalId` to the immutable login subject (OIDC `sub` or persistent SAML `NameID`). Don't map an email address or editable username.
3. Restrict provisioning to a test group. Verify account creation, role changes, deactivation, and reactivation before assigning production users. If the provider omits group `externalId`, provision groups first and use their CostTorch UUIDs in `group_id_role_mappings`.

Keep the binding for a retired provider if a managed account still signs in through another bound provider. Removing a persisted binding quarantines the entire managed account and revokes its sessions.

## Troubleshooting

| Symptom | What to check |
| --- | --- |
| Server fails to start | Verify JSON fields, file permissions, secret environment variables, HTTPS origin, exact discovery issuer, or SAML metadata signing certificate |
| Identity provider rejects redirect / request | Check exact callback/ACS URL, SAML audience URI, and that signed AuthnRequests are disabled |
| Callback rejected or expired | Always start login from CostTorch (requests expire after 5 minutes and are single-use); sync clocks; use HTTPS for cross-site SAML POST |
| User gets `reader` instead of mapped role | Check exact claim/attribute name and exact group value; for OIDC confirm the claim is in the signed ID token; for SCIM check `group_role_mappings` / `group_id_role_mappings` |
| Provisioned user can't sign in | Confirm the user is `active: true` in SCIM and their SCIM `externalId` exactly matches the login subject |
| Revoked user can't sign in | Manual administrator revocations aren't cleared by a fresh login |
