# CostTorch

[Documentation](https://docs.costtorch.dev/) · [Glossary](https://docs.costtorch.dev/glossary.html) · [Website](https://costtorch.dev/)

CostTorch is an open-source, self-hosted cloud cost explorer built on PostgreSQL® and the [FinOps Open Cost and Usage Specification (FOCUS™)](https://focus.finops.org/).

Import FOCUS cost and usage data from files or S3-compatible storage, explore spend by dimension, and trace results back to deliveries. CostTorch includes a CLI, API and web UI.

## Quick Start

Use Docker® with Compose v2 on Linux® containers (amd64 or arm64). Use an empty Compose database and ports 5433 and 8080 free. The first build downloads public dependencies and compiles Rust locally; no registry account, Kubernetes® cluster or Node.js® install is required.

```bash
git clone https://github.com/CostTorch/costtorch.git
cd costtorch
cp -n costtorch.example.toml costtorch.toml
docker compose build costtorch
docker compose up -d --wait postgres
docker compose run --rm costtorch migrate
docker compose run --rm -v "$PWD/crates/costtorch-test-utils/fixtures:/samples:ro" \
  costtorch ingest /samples/focus_sample_1000.csv
docker compose run --rm -d --name costtorch-tutorial -p 127.0.0.1:8080:8080 \
  -e COSTTORCH_ACCESS_MODE=demo costtorch --config /etc/costtorch/costtorch.toml serve
curl --fail --retry 5 --retry-connrefused http://localhost:8080/api/v1/health
```

Open <http://localhost:8080/explore> and select September 2024. Import the sample only once. To stop, run `docker stop costtorch-tutorial` and `docker compose stop postgres`. The database volume is retained.

**Demo mode allows anonymous reads.** Use only sample data in a separate database. Both host ports bind to loopback. For private deployments, configure [distinct reader and writer keys](docs/reference/configuration.md#access-sso-and-scim).

[Development](docs/how-to/development.md) · [Configuration](docs/reference/configuration.md) · [Validation limits](docs/reference/focus-validation.md) · [Auditing](AUDITING.md) · [Kubernetes example](deploy/k8s/README.md) · [Contributing](CONTRIBUTING.md) · [Security](SECURITY.md)

## License

CostTorch is licensed under the [Apache License, Version 2.0](LICENSE) (`Apache-2.0`). See [third-party notices](THIRD_PARTY.md) and [release checks](docs/how-to/release.md).

FOCUS™ is a trademark of Joint Development Foundation Projects, LLC. CostTorch is independent and does not claim certification or endorsement. See [trademark notices](docs/notices.md).
