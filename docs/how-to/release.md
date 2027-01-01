# Release checks

## Before publishing

- Confirm contributor relicensing rights for [Apache-2.0](../../LICENSE) and
  review the [third-party inventory](../../THIRD_PARTY.md), including the
  vendored generator, currency reference, provider fixtures, fonts and
  generated code. Keep attribution.
- Inspect the exact files and Git refs to be made public. Review author and
  co-author addresses, commit messages, deleted files, upstream links, tags,
  issue exports, LFS objects, CI logs and cached artifacts. Scan an isolated
  release tree with `gitleaks dir --redact .` and the candidate repository
  with `gitleaks git --redact --log-opts="--all" .`. Triage matches privately;
  rotate any actual exposed credentials before publication.
- If the history is private, prefer a new repository from the reviewed
  source snapshot with credits and notices intact. Keep the original repository
  private. Do not mirror all refs or copy local configuration, archives or data.
- Publish a monitored private reporting channel, enable vulnerability reporting
  and branch protection, and require CI. Do not connect public pull requests
  to trusted runners, deployment secrets or production networks.

## Verify the artifact

1. From a fresh checkout, follow the [contribution checks](../../CONTRIBUTING.md)
   including PostgreSQL®, dependency policy and the built UI. Run the browser
   tests with Chrome or Chromium. Verify [Compose](../../README.md#quick-start)
   on a clean database. CI does not publish or deploy. Pushing a `v*` tag triggers the image and binary release workflow.
2. Optionally set `VITE_COSTTORCH_SOURCE_URL` to an immutable public HTTPS source
   URL **before** the UI build to display a `Source code` link in the footer.
   No credentials, query or fragment. Verify the footer link without signing
   in. The default build links to the public repository. Never embed credentials or
   service configuration in the UI.
3. Build from the reviewed revision:

   ```sh
   npm ci
   VITE_COSTTORCH_SOURCE_URL="${SOURCE_URL:-}" npm run ui:test
   revision=$(git rev-parse HEAD)
   tag=$(printf '%.8s' "$revision")
   docker build --build-arg COSTTORCH_GIT_SHA="$revision" -t "costtorch:$tag" .
   ```

4. For binary/image distribution include `LICENSE`, `THIRD_PARTY.md`, and
   required dependency notices alongside the artifact. Review licenses for the
   actual compiled Rust graph and base image, not just JavaScript. Record the
   source revision, build parameters, dependency inventory and image digest.
   Verify migrations, health revision and footer license links before
   announcing.
