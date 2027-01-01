# Explore sample costs

You'll import 1,000 FOCUS™ records into PostgreSQL®, find the provider with the highest effective cost, and check the total with the API.

You need Git, Docker® with Compose v2 or later, and curl. Use Linux® containers on amd64 or arm64. Make sure local ports 5433 and 8080 are free.

**Use sample data only.** Demo mode allows anyone who can reach the server to read cost data. This tutorial publishes both ports on loopback and uses a separate Compose project named `costtorch-tutorial`. Start with a new project volume. If you've used that project name before, choose a new name for every `-p` option below.

## 1. Start PostgreSQL

Run these commands in a new checkout. The first build downloads dependencies and compiles Rust. You don't need a cloud account.

```sh
git clone https://github.com/CostTorch/costtorch.git
cd costtorch
cp -n costtorch.example.toml costtorch.toml
docker compose -p costtorch-tutorial build costtorch
docker compose -p costtorch-tutorial up -d --wait postgres
docker compose -p costtorch-tutorial run --rm costtorch migrate
```

The migration creates the tables that store billing records and import receipts.

## 2. Import the sample

Mount the [sample directory](../../crates/costtorch-test-utils/fixtures/README.md) read-only. Import just the mixed-provider CSV, not the other test files.

```sh
docker compose -p costtorch-tutorial run --rm \
  -v "$PWD/crates/costtorch-test-utils/fixtures:/samples:ro" \
  costtorch ingest --json /samples/focus_sample_1000.csv
```

Look for `"outcome":"complete"`, `"records_ingested":1000`, and `"records_rejected":0`. If you run the same command again, CostTorch reports 1,000 deduplicated records and inserts no new rows.

## 3. Compare providers

Start the read-only server and check that it responds:

```sh
docker compose -p costtorch-tutorial run --rm -d --service-ports \
  --name costtorch-sample -e COSTTORCH_ACCESS_MODE=demo costtorch
curl --fail --retry 5 --retry-connrefused http://127.0.0.1:8080/api/v1/health
```

1. Open [Cost Explorer](http://127.0.0.1:8080/explore). The default period may not include the sample.
2. For **Period**, choose **Custom dates**. Set **Start date** to September 1, 2024, and **End date (exclusive)** to November 1, 2024.
3. Keep the default effective cost metric and group by **Cloud Provider**.

AWS has the highest effective cost at USD 13. Microsoft accounts for the rest. Oracle has records in the sample but contributes no effective cost.

## 4. Check the total

```sh
curl --fail http://127.0.0.1:8080/api/v1/summary
```

The summary covers the whole database, regardless of the dates you chose in the browser. Under `data`, check that `total_records` is `1000`, `billing_currency` is `USD`, and `total_effective_cost` is `"14.97651418586"`. The API returns the amount as a string to preserve all the decimal places.

To compare billed and effective costs, [explore the sample bill](explore.md) before you stop the server. If the health check fails, see [troubleshooting](../operations/troubleshooting.md).

## 5. Stop the tutorial

```sh
docker stop costtorch-sample
docker compose -p costtorch-tutorial down
```

Compose keeps the database volume. To continue with your own data, [import a file into a separate private database](import.md).
