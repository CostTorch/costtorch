# Publish a release

The [release workflow](../../.github/workflows/release.yaml) builds Linux® binaries and images for amd64 and arm64. A manual run on a branch builds test artifacts. **Pushing a tag that starts with `v` publishes images, updates `latest`, and creates a GitHub release.**

## Verify the candidate

1. Start from a clean checkout of the candidate commit. Confirm that CI passed for that commit. Review the [changelog](../../CHANGELOG.md), [third-party notices](../../THIRD_PARTY.md), and licenses for the compiled dependencies and base image.
2. Scan the candidate tree with `gitleaks dir --redact .` and the history with `gitleaks git --redact --log-opts="--all" .`. Investigate findings privately. Rotate exposed credentials before you publish.
3. Run the [contribution checks](../../CONTRIBUTING.md#run-checks), including PostgreSQL® and UI tests. Run `npm run ui:browser` with Chrome or Chromium. Verify that rebuilding the UI leaves `ui/` unchanged.
4. Follow the [sample tutorial](../getting-started/quick-start.md) on the candidate checkout with a new Compose project. Before building, set `export COSTTORCH_GIT_SHA="$(git rev-parse HEAD)"`. Verify that `/api/v1/health` reports that revision and the sample total matches.
5. Run the release workflow manually on the candidate branch. Inspect both archives. Check that they include `costtorch`, `LICENSE`, `THIRD_PARTY.md`, and any other required notices. Resolve missing notices before tagging.

## Publish and verify

1. Tag the reviewed commit with the release version, for example `v0.1.0`. Push only that tag.
2. Check that the workflow published both architectures under the version tag in `ghcr.io/costtorch/costtorch`. Record the manifest digest and source revision.
3. Download both archives and `SHA256SUMS.txt` from the GitHub release into one directory. Run `sha256sum --check SHA256SUMS.txt` there. Confirm that both files pass before announcing the release.
