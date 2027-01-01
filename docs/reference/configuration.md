# Configuration

CostTorch reads settings from CLI flags, environment variables, an optional TOML file (`costtorch.toml`), and optional JSON files for OIDC, SAML, and SCIM.

**Precedence:** CLI flags → environment variables → `costtorch.toml` → built-in defaults.

## `costtorch.toml`

Default path is `costtorch.toml` (override with `--config <PATH>`). See the [generated TOML key list](settings.md), [`costtorch.example.toml`](../../costtorch.example.toml) and [`crates/costtorch-core/src/config.rs`](../../crates/costtorch-core/src/config.rs).

```toml
[database]
url = "postgres://costtorch:costtorch@localhost:5432/costtorch_dev"

[server]
bind = "0.0.0.0:8080"
access_mode = "private"
query_timeout_seconds = 30
read_concurrency = 4
validation_concurrency = 2
assistant_concurrency = 2
assistant_timeout_seconds = 120
cors_origins = []

[assistant]
url = "https://api.example.com/v1/chat/completions"
model = "gpt-5"
```

Keep secrets (database passwords in production, API keys, SSO tracker keys, assistant key) in environment variables or your secret manager rather than committing them in TOML.

## Core Server & Database

| Variable | Default | Description |
| --- | --- | --- |
| `DATABASE_URL` | None | PostgreSQL® URL (overrides `[database].url`; overridden by `--database-url`) |
| `COSTTORCH_BIND` | `0.0.0.0:8080` | Listen address (overrides `[server].bind`; overridden by `--bind`) |
| `COSTTORCH_QUERY_TIMEOUT_SECONDS` | `30` | Per-query PostgreSQL statement timeout |
| `COSTTORCH_READ_CONCURRENCY` | `4` | Max concurrent read/query requests |
| `COSTTORCH_VALIDATION_CONCURRENCY` | `2` | Max concurrent proposal validation jobs |
| `COSTTORCH_CORS_ORIGINS` | Empty | Comma-separated allowed CORS origins |
| `RUST_LOG` | `info` | `tracing-subscriber` log filter (for example `costtorch_query=debug,costtorch_api=info`) |

## Access, SSO, and SCIM

| Variable | Default | Description |
| --- | --- | --- |
| `COSTTORCH_ACCESS_MODE` | `private` | `private`, `public_read`, or read-only `demo` |
| `COSTTORCH_READER_KEY` | None | Required in `private` and `public_read`; 32–512 bytes |
| `COSTTORCH_WRITER_KEY` | None | Required in `private` and `public_read`; 32–512 bytes, distinct from reader key |
| `COSTTORCH_OIDC_CONFIG` | Unset | Path to OIDC JSON config |
| `COSTTORCH_OIDC_TRACKER_KEY` | None | Required with OIDC; 64 hex chars (32 random bytes), shared across replicas |
| `COSTTORCH_SAML_CONFIG` | Unset | Path to SAML JSON config |
| `COSTTORCH_SAML_TRACKER_KEY` | None | Required with SAML; 64 hex chars (32 random bytes), shared across replicas |
| `COSTTORCH_SCIM_CONFIG` | Unset | Path to SCIM 2.0 JSON config |

`demo` mode is strictly read-only and rejects SSO/SCIM configuration. See [Authentication and provisioning](../how-to/sso-and-scim.md) for JSON schemas and trust rules.

## S3 Ingestion Profiles

| Variable | Default | Description |
| --- | --- | --- |
| `COSTTORCH_S3_CONNECTION_PROFILES` | `[]` | JSON array of operator-managed S3 storage profiles (loaded at startup; invalid config fails startup) |

Writers pick a configured profile ID when adding an S3 source—they can't supply arbitrary endpoints or credentials. See [Ingestion and S3 connector](ingestion-and-s3.md#s3-connection-profiles).

## Optional In-App Assistant

| Variable | Default | Description |
| --- | --- | --- |
| `COSTTORCH_ASSISTANT_URL` | None | Full HTTPS Chat Completions endpoint URL |
| `COSTTORCH_ASSISTANT_MODEL` | None | Model identifier supporting JSON output |
| `COSTTORCH_ASSISTANT_KEY` | None | Provider API credential |
| `COSTTORCH_ASSISTANT_CONCURRENCY` | `2` | Max concurrent assistant turns |
| `COSTTORCH_ASSISTANT_TIMEOUT_SECONDS` | `120` | Per-turn deadline (clamped 5–300 seconds) |

When unset, the in-app assistant stays disabled while manual draft editing and the MCP adapter continue working normally.

## Observability & Demo Enrichment

| Variable | Default | Description |
| --- | --- | --- |
| `OTEL_EXPORTER_OTLP_ENDPOINT` | Unset | Collector base URL; CostTorch appends `/v1/traces` and `/v1/metrics` under service name `costtorch` |
| `OPENAI_API_KEY` | Unset | Enables LLM workload enrichment in `costtorch demo-data` |
| `OPENAI_BASE_URL` | `https://api.openai.com/v1` | Base URL for `demo-data` enrichment |
| `OPENAI_MODEL` | `gpt-4o-mini` | Model for `demo-data` enrichment |

## Docker® Compose Defaults

`docker-compose.yml` sets `DATABASE_URL=postgres://costtorch:costtorch@postgres:5432/costtorch_dev`, `COSTTORCH_BIND=0.0.0.0:8080`, and `RUST_LOG=info`, binding PostgreSQL to `127.0.0.1:5433` and CostTorch to `127.0.0.1:8080`. These credentials are for local testing only. Supply private mode keys explicitly, or use the isolated demo in the [quick start](../getting-started/quick-start.md).
