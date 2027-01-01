# Configuration

CostTorch reads settings from CLI flags, environment variables, an optional TOML file (`costtorch.toml`), and optional JSON files for OIDC, SAML, and SCIM.

**Precedence:** CLI flags → environment variables → `costtorch.toml` → built-in defaults.

## `costtorch.toml`

The CLI reads `costtorch.toml` from the current directory unless you specify `--config <PATH>`. If you supply a file, include `[database]` and its `url` field. The environment variable `DATABASE_URL` overrides that value. Without a file, use `DATABASE_URL` or `--database-url` for commands that connect to PostgreSQL®.

See the [example file](../../costtorch.example.toml) and the [configuration types](../../crates/costtorch-core/src/config.rs).

Keep secrets (database passwords in production, API keys, SSO tracker keys, assistant key) in environment variables or your secret manager rather than committing them in TOML.

## Server and database

| Variable | Default | Description |
| --- | --- | --- |
| `DATABASE_URL` | None | PostgreSQL URL (overrides `[database].url`; overridden by `--database-url`) |
| `COSTTORCH_BIND` | `0.0.0.0:8080` | Listen address (overrides `[server].bind`; overridden by `--bind`) |
| `COSTTORCH_QUERY_TIMEOUT_SECONDS` | `30` | PostgreSQL statement timeout in seconds (1–120) |
| `COSTTORCH_READ_CONCURRENCY` | `4` | Concurrent reads (1–8) |
| `COSTTORCH_VALIDATION_CONCURRENCY` | `2` | Concurrent proposal validations (1–8) |
| `COSTTORCH_CORS_ORIGINS` | Empty | Comma-separated allowed CORS origins |
| `RUST_LOG` | `info` | `tracing-subscriber` log filter (for example `costtorch_query=debug,costtorch_api=info`) |

## Access, SSO, and SCIM

| Variable | Default | Description |
| --- | --- | --- |
| `COSTTORCH_ACCESS_MODE` | `private` | `private`, `public_read`, or read-only `demo` |
| `COSTTORCH_READER_KEY` | None | Required in `private` and `public_read`; 32–512 bytes |
| `COSTTORCH_WRITER_KEY` | None | Required in `private` and `public_read`; 32–512 bytes, distinct from reader key |
| `COSTTORCH_WRITER_SOURCES` | Unrestricted | Comma-separated source names the writer owns (1–64 names, up to 128 bytes each) |
| `COSTTORCH_OIDC_CONFIG` | Unset | Path to OIDC JSON config |
| `COSTTORCH_OIDC_TRACKER_KEY` | None | Required with OIDC; 64 hex chars (32 random bytes), shared across replicas |
| `COSTTORCH_SAML_CONFIG` | Unset | Path to SAML JSON config |
| `COSTTORCH_SAML_TRACKER_KEY` | None | Required with SAML; 64 hex chars (32 random bytes), shared across replicas |
| `COSTTORCH_SCIM_CONFIG` | Unset | Path to SCIM 2.0 JSON config |

Both `public_read` and `demo` allow anonymous reads. `demo` disables writes through the API and rejects SSO and SCIM configuration. For private data, [require authentication](../getting-started/import.md). To use an identity provider, see [single sign-on and provisioning](../how-to/sso-and-scim.md).

## S3 ingestion profiles

| Variable | Default | Description |
| --- | --- | --- |
| `COSTTORCH_S3_CONNECTION_PROFILES` | `[]` | JSON array of operator-managed S3 storage profiles (loaded at startup; invalid config fails startup) |

Writers pick a configured profile ID when adding an S3 source—they can't supply arbitrary endpoints or credentials. See [Ingestion and S3 connector](ingestion-and-s3.md#s3-connection-profiles).

## Optional in-app assistant

| Variable | Default | Description |
| --- | --- | --- |
| `COSTTORCH_ASSISTANT_URL` | None | Full HTTPS Chat Completions endpoint URL |
| `COSTTORCH_ASSISTANT_MODEL` | None | Model identifier supporting JSON output |
| `COSTTORCH_ASSISTANT_KEY` | None | Provider API credential |
| `COSTTORCH_ASSISTANT_CONCURRENCY` | `2` | Concurrent assistant turns (1–8) |
| `COSTTORCH_ASSISTANT_TIMEOUT_SECONDS` | `120` | Per-turn deadline (5–300 seconds) |

Set the URL, model, and key together. If you omit all three, the assistant stays off. Partial configuration prevents startup. You can edit drafts manually or use the [MCP adapter](../../scripts/costtorch_mcp.py) without the assistant.

## Observability

| Variable | Default | Description |
| --- | --- | --- |
| `OTEL_EXPORTER_OTLP_ENDPOINT` | Unset | Collector base URL; CostTorch appends `/v1/traces` and `/v1/metrics` under service name `costtorch` |

## Docker® Compose defaults

`docker-compose.yml` sets `DATABASE_URL=postgres://costtorch:costtorch@postgres:5432/costtorch_dev`, `COSTTORCH_BIND=0.0.0.0:8080`, and `RUST_LOG=info`, binding PostgreSQL to `127.0.0.1:5433` and CostTorch to `127.0.0.1:8080`. These credentials are for local testing only. Compose doesn't forward host access keys automatically. See the [isolated sample tutorial](../getting-started/quick-start.md).
