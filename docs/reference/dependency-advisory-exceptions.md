# Dependency advisory exceptions

All exceptions below are scoped to specific advisory IDs. Both `cargo audit --deny warnings` and `cargo deny check` continue fetching live advisory databases and fail on every other advisory or unused exception.

## `RUSTSEC-2023-0071` (RSA Marvin Timing Attack — Public-Key Only)

- **Owner:** CostTorch maintainer
- **Reviewed:** 2026-10-12 (SAML) and 2026-11-21 (re-verified for `saml 0.1.0-alpha.5` and `openidconnect 4.1.0`)
- **Advisory:** [RUSTSEC-2023-0071](https://rustsec.org/advisories/RUSTSEC-2023-0071) — RSA private-key recovery via timing side channel
- **Configured in:** [`deny.toml`](../../deny.toml) and [`.cargo/audit.toml`](../../.cargo/audit.toml)

### Why the affected operation isn't used in production

CostTorch never loads, generates, signs with, or decrypts with an RSA private key in production:

- **`saml = 0.1.0-alpha.5`** (`default-features = false`, features: `rsa-sha`, `ecdsa-sha`, `metadata-emit`, `xsd-validate`; `xmlenc` and `slo` disabled): [`Sso::build`](../../crates/costtorch-api/src/sso/mod.rs) fixes `signing_key: None`, `decryption_key: None`, `sign_authn_requests: false`, and `verifier: None` (`DefaultVerifier`). Pinned IdP certs are used strictly for public-key verification, metadata requiring signed AuthnRequests is rejected, and strict JSON config rejects unknown fields.
- **`openidconnect = 4.1.0`** (`default-features = false`): [`oidc/mod.rs`](../../crates/costtorch-api/src/oidc/mod.rs) (`verify_claims`) constructs `RsaPublicKey` from public JWKS modulus/exponent for ID-token signature verification only. Private/symmetric JWKS keys and `private_key_jwt` are unsupported.
- **Tracker encryption** in both SAML and OIDC uses AES-256-GCM, independent of RSA.
- **Test-only RSA signing** in `costtorch-api` generates ephemeral local keys for in-process tests only.

### When to review the exception

Review the [GitHub advisory](https://github.com/advisories/GHSA-c38w-74pg-36hr) when updating the locked dependency tree. Remove the exception once every affected version is gone.

Reassess or remove this exception **before**:

- Enabling signed SAML AuthnRequests, signed SP metadata, SAML SLO, encrypted assertions/NameIDs, or `private_key_jwt`
- Accepting any SP/client RSA private key or adding a new RSA dependent
- Upgrading `saml` or `openidconnect`
- A patched `rsa` crate ships or RSA is removed from the dependency tree

## `RUSTSEC-2026-0542` & `RUSTSEC-2026-0543` (`humantime` & `chrono` — Unmaintained Informational Warnings)

- **Reviewed:** 2026-11-21
- **Advisories:** [RUSTSEC-2026-0542](https://rustsec.org/advisories/RUSTSEC-2026-0542) (`humantime` unmaintained) and [RUSTSEC-2026-0543](https://rustsec.org/advisories/RUSTSEC-2026-0543) (`chrono` unmaintained) — informational warnings with no patched releases (`patched = []`)
- **Configured in:** [`deny.toml`](../../deny.toml) and [`.cargo/audit.toml`](../../.cargo/audit.toml)
- **Why retained for now:** Neither advisory reports a security vulnerability. `chrono 0.4` is required unconditionally by `sqlx 0.9.1`, `object_store 0.14.2`, `oauth2 5.0.0`, and `openidconnect 4.1.0`; `humantime 2.4.0` is required unconditionally by `object_store 0.14.2`.
- **Removal trigger:** Remove once upstream `sqlx`, `object_store`, and `openidconnect` drop `chrono` and `humantime` (and CostTorch migrates direct `chrono` usage to `jiff` or `time`).
