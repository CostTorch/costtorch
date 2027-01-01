# Deploy and upgrade

The [sample](../getting-started/quick-start.md) is anonymous. A private installation requires an isolated database, independent credentials and a recovery plan. Do not expose the sample database or reuse its passwords.

## Choose a deployment

| Environment | Start here |
| --- | --- |
| Local evaluation | [Docker® Compose walkthrough](../getting-started/quick-start.md) with public data only |
| Private host | Run the compiled binary against a managed PostgreSQL® database using the steps below |
| Kubernetes® cluster | Adapt the [example manifests](../../deploy/k8s/README.md) with a pinned image, secrets and a separate migration job |

## Private host

1. Provision PostgreSQL 18 with backups and tested recovery. Create an empty database. Give the migration operator the necessary schema rights. Keep credentials outside version control.
2. Build the [reviewed revision](../how-to/release.md). Supply `DATABASE_URL` using your process manager or secret store. From the directory containing the binary run `./costtorch migrate` once. Stop on failure.
3. Inject separate, randomly generated `COSTTORCH_READER_KEY` and `COSTTORCH_WRITER_KEY` values (32–512 bytes each). Start the API bound to loopback:

```bash
COSTTORCH_ACCESS_MODE=private ./costtorch serve --bind 127.0.0.1:8080
```

4. Verify [readiness](troubleshooting.md) and check that an unauthenticated request to `/api/v1/summary` is refused. Sign in with read access before granting write access.
5. For remote use, provide a TLS reverse proxy and restrict the database and application ports. Keep allowed CORS origins narrow. Configure [SSO and provisioning](../how-to/sso-and-scim.md) or delegate scoped credentials instead of distributing bootstrap keys.
6. [Import a file](../getting-started/import.md) and reconcile the first billing interval before automating further imports.

The checked-in Compose file binds host ports to loopback and uses test credentials. For local private testing with an isolated, migrated Compose database, supply the two key variables in your shell and pass them through by name:

```bash
docker compose run --rm --service-ports \
  -e COSTTORCH_ACCESS_MODE=private \
  -e COSTTORCH_READER_KEY -e COSTTORCH_WRITER_KEY costtorch
```

Do not use `public_read` for confidential data: it permits anonymous analytics. Reserve `demo` for synthetic or public samples. Check [configuration precedence](../reference/configuration.md) before relying on file defaults.

## Kubernetes rollout

Verify your context and namespace. Review each manifest separately; the directory contains mutually exclusive examples. Provision retained storage and backups, database and access secrets, and run the migration job with the same immutable image as the Deployment. Only after success, roll out the API and verify the ClusterIP service via port forwarding. Configure network policy and TLS before exposing it. Follow the [private installation checklist](../../deploy/k8s/README.md#private-installation) for exact resource names.

## Upgrades and migrations

Rehearse on an isolated restore. Record the current revision, applied migrations, active delivery counts and totals by currency. Suspend ingestion and writers, drain jobs, take a consistent backup and run pending migrations once with the new image. Do not edit historical migrations.

Check readiness, authentication, revision, receipt history and the same totals before resuming imports. If the migration fails, keep writers stopped. Fix forward or restore to a separate environment. Never assume a binary rollback is schema-compatible. In particular, read the [migration 019 cutover](../../deploy/k8s/README.md#existing-installations-migration-019) before crossing that boundary.
