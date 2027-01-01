# Run the sample

Start with 1,000 public sample records, not your company's bill. This walkthrough runs the same API and embedded UI as a private installation, but anyone who can reach the demo can read the data.

## Start a local demo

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

**Demo mode allows anonymous reads.** Use only sample data in a separate database. Both host ports bind to loopback. For private deployments, configure [distinct reader and writer keys](../reference/configuration.md#access-sso-and-scim).

## What to check

- The health endpoint returns an OK status. If it doesn't, see [troubleshooting](../operations/troubleshooting.md).
- In **Ingestion**, find the file source and check the import and rejected row counts.
- In **Cost Explorer**, [walk through the September bill](explore.md). The default period may not include any sample rows.

The [FOCUS™ sample data](../../crates/costtorch-test-utils/fixtures/README.md) is supplied under [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). Do not combine different sizes of the same sample.
