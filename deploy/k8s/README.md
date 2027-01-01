# Kubernetes® example

Optional, not a production distribution. Start with [local Compose](../../README.md#quick-start).
CI does not deploy. Keep rendered manifests, kubeconfigs, credentials and
backups outside the repository. **Never apply this directory recursively**:
it contains mutually exclusive examples and one-off jobs.

## Private installation

1. Verify the Kubernetes context and API server. Use a dedicated namespace
   (`namespace.yaml`, named `costtorch`) and namespace-scoped operator access.
   Configure image pull credentials separately if needed. Build and publish
   your own [reviewed image](../../docs/how-to/release.md) to a registry you
   control. Replace `registry.example.com/costtorch/costtorch:latest` with the same
   immutable reference in the migration job and Deployment. Do not use latest.
2. Provide PostgreSQL® 18. For the optional single-instance CloudNativePG™
   example, install the operator, replace `retained-storage` in
   `postgres-cluster.yaml` with a StorageClass using reclaim policy Retain,
   and provision a basic-auth Secret `costtorch-pg-app` with username `costtorch`
   and a unique password. Wait for the cluster to be ready. Configure backups
   and test recovery; a retained volume is not a backup.
3. Supply the Secret `costtorch-database-url` with key `DATABASE_URL` containing
   the complete URI with percent-encoded credentials. For the example cluster
   the service is `costtorch-pg-rw:5432` and database is `costtorch`. Supply Secret
   `costtorch-access` with independent random `COSTTORCH_READER_KEY` and
   `COSTTORCH_WRITER_KEY` (32–512 bytes each). Use a secret manager, not Git.
4. Apply the rendered `jobs/migrate-job.yaml` once. Set and export
   `COSTTORCH_KUBE_CONTEXT` to the verified context and run
   `deploy/k8s/jobs/wait-for-job.sh costtorch costtorch-migrate 180` from the
   repository root. Inspect failures privately; never replace an active job.
5. After successful migration, apply the rendered `costtorch.yaml`. The service
   is ClusterIP, with private access by default. Check rollout, readiness,
   credentials and the revision at `/api/v1/health` via port forwarding.
   For external access, first configure TLS and network policy. Adapt the
   hostname, GatewayClass and ClusterIssuer in `ingress.yaml` if using Gateway
   API and cert-manager. The Authentik examples are optional; replace all
   sample identities and follow the [SSO guide](../../docs/how-to/sso-and-scim.md).

## Existing installations: migration 019

Migration 019 changes the ingestion protocol. Before crossing this boundary:

1. Rehearse on an isolated restore. Suspend seed and publisher CronJobs,
   stop all other ingestion, drain jobs, scale the old API to zero and
   verify no writers remain. Take a consistent, recoverable backup.
2. Run pending migrations with the intended immutable image. Verify
   `SELECT success FROM _sqlx_migrations WHERE version = 19` returns true.
   Compare legacy row counts and exact financial amounts with the backup.
3. Roll out that same image and check readiness, access, revision and delivery
   history. On failure keep writers suspended and the incompatible API stopped.
   Fix forward or restore to a separate environment. Never start a pre-delivery
   binary against the migrated database. Verify schema compatibility even for
   earlier delivery-v1 releases. Do not reactivate the legacy direct writer.

## Optional synthetic Garage demo

Use a **separate synthetic-only installation**. Both `demo` and `public_read`
allow anonymous reads. Do not apply a public access annotation to a private
billing installation.

- Adapt `garage-demo.yaml` for your retained StorageClass and cluster DNS.
  The example assumes NetworkPolicy enforcement and private in-cluster HTTP.
  Provision `costtorch-garage-rpc` (`RPC_SECRET`) and independent Secrets
  `costtorch-garage-reader` and `costtorch-garage-writer` (each with
  `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY`). Preserve them across runs.
- Apply the Garage resources. Once the StatefulSet is ready, run
  `python3 deploy/k8s/garage-demo-bootstrap.py --context CONTEXT --server HTTPS_API_URL`
  with verified values. This privileged step reads Secrets and imports the
  keys. Verify the private bucket and reader/publisher permissions.
- Apply `garage-demo-api-patch.json` as a strategic merge patch to the API.
  With authorized writer access configure one enabled ingestion source
  matching `garage-demo-source.json`. Check the [stream and cutover rules](../../docs/reference/demo-s3-data.md).
  Preserve any paused legacy sources, historical rows, archives and receipts.
- Only after verifying migration and access, set the Deployment annotations
  `costtorch/ingestion-protocol=delivery-v1` and `costtorch/access-mode=demo` (or
  `public_read`, which also requires the access keys). The optional script
  changes the live access mode to match this annotation.

### Operator-triggered updates

Run `deploy/k8s/deploy-demo.sh` only against that provisioned demo. Serialize
runs. Use Bash, Python 3.11+, kubectl and curl. Export these inputs:

| Variable | Required value |
| --- | --- |
| `COSTTORCH_KUBE_CONTEXT` | Verified context with default namespace `costtorch` |
| `COSTTORCH_PUBLIC_URL` | Public HTTPS origin, no trailing slash |
| `COSTTORCH_GIT_SHA` | Full lowercase commit ID built into the image |
| `COSTTORCH_MAIN_SHA` | Independently verified current main commit immediately before rollout |
| `COSTTORCH_IMAGE_REPOSITORY` | Registry and repository, no tag |
| `COSTTORCH_IMAGE` | Same repository tagged with the first eight commit characters; enforce immutable tags |
| `COSTTORCH_DEMO_START_AT` | UTC cutover in `YYYY-MM-DDTHH:MM:SSZ`; never move backwards |

The script drains scheduled writers, retires the legacy seed CronJob,
migrates, verifies rollout and public health, then configures the daily S3
publisher. Check the source inventory, the CronJob image and schedule, and
all four daily imports independently. Do not resume a failed rollout blindly.
Only roll back if compatible with **every** applied migration and receipt
in the catch-up window: a v2-only publisher cannot handle a prepared or
completed v3 receipt. Preserve prefixes and receipts and fix forward.

Run the offline contract tests with `python3 -m unittest discover -s tests/deploy -v`.

See [trademark notices](../../docs/notices.md).
