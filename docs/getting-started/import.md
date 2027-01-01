# Import a file and require authentication

Use the CLI to load a FOCUS™ export into PostgreSQL® and serve it on the local machine. The CLI connects directly to the database. The reader and writer keys protect HTTP requests, not database access.

## Before you start

- Use a separate PostgreSQL 18 database with access to the `pgcrypto` extension. Don't reuse a demo database. Back up an existing database before you migrate it.
- Set `DATABASE_URL` in the shell that will run CostTorch. Use a secret manager to supply the connection string and two distinct [reader and writer keys](../reference/configuration.md#access-sso-and-scim). Don't put secrets in command arguments or source control.
- Use a [supported FOCUS export](../reference/focus-validation.md). The examples use a Cost and Usage file named `export.csv`. The CLI also accepts `.jsonl` and `.ndjson`, optionally compressed with gzip. Each file must fit within 64 MiB before and after decompression.

If you're building from a checkout, run these commands from the repository root with the [pinned Rust toolchain](../../rust-toolchain.toml):

```sh
cargo build --locked --release -p costtorch-cli
export PATH="$PWD/target/release:$PATH"
```

## Apply migrations and import the file

```sh
costtorch migrate
costtorch ingest --json --source finance-exports --delivery-key account-a-2025-03-v1 export.csv
```

Choose a stable source and delivery key for each file. Check `outcome`, `records_ingested`, and `records_rejected` in the JSON report. Save the report securely. **A nonzero exit code doesn't mean that nothing changed.** A partial import commits accepted rows. Review the findings before you retry.

For Cost and Usage, retrying an identical delivery returns the existing receipt. Don't use `--append` to bypass an overlap error. If a corrected export replaces a previous delivery, check the [replacement requirements](../reference/ingestion-and-s3.md) first.

## Start the private server

Verify that your environment supplies `COSTTORCH_READER_KEY` and `COSTTORCH_WRITER_KEY`. Start the server in the foreground:

```sh
COSTTORCH_ACCESS_MODE=private costtorch serve --bind 127.0.0.1:8080
```

In another terminal, confirm that a request without credentials returns HTTP `401`:

```sh
curl -s -o /dev/null -w '%{http_code}\n' http://127.0.0.1:8080/api/v1/summary
```

Open [Cost Explorer](http://127.0.0.1:8080/explore). For **API key**, enter the reader key and choose **Sign in**. Select a billing period from the export and compare the totals with the source by currency. To stop the server, press **Ctrl+C**.

For remote access, terminate HTTPS before forwarding requests to the server. You can also [configure single sign-on](../how-to/sso-and-scim.md).

## Connect a recurring source

1. Have the operator provision a read-only [S3 connection profile](../reference/ingestion-and-s3.md#s3-connection-profiles) and restart the service with that configuration.
2. As a writer, add a source in **Ingestion**. Pick the profile, bucket and prefix. Set the expected dataset and declared version only if known.
3. Test access and publish one complete, immutable file at a new key. Check the first import after the settle delay and poll interval.
4. Configure the expected arrival interval for freshness reporting. It does not change how often the connector polls.

Do not point the worker at a prefix receiving cumulative overwrites, manifests or overlapping chunks. See [connector limits](../reference/ingestion-and-s3.md#s3-connector-for-immutable-files).
