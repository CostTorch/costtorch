# Import your own data

Use a **separate private database**. Do not turn a sample deployment into a production one by adding a password after the import. Stop anonymous access before connecting any private source.

## Check the export

Request a FOCUS™ dataset from your provider. CSV and JSON Lines describe how records are encoded, not which columns they contain. Renaming a native invoice export to `.csv` does not convert it. Check the [version and dataset matrix](../reference/focus-validation.md).

For Cost and Usage, check the provider, billing account, billing currency and billing interval. Retain the original file and its export metadata. Verify that this interval has not already been delivered for that provider and account.

## Import one file

From a built checkout, set `DATABASE_URL` securely for the migrated private database. The CLI writes directly to the database; its operator needs database permissions, not an API key.

```bash
target/debug/costtorch ingest --json --source finance-exports \
  --delivery-key account-a-2025-03-v1 /private/exports/march.csv
```

Choose a stable key for the specific file. Inspect the receipt, including rejected rows, even if some data is visible. A nonzero exit can mean a partial import. Retry the identical file with the same options to retrieve its receipt; do not generate a fresh key just to retry.

Open **Ingestion**, select the source and verify the outcome and dates. Compare totals per currency against the original. Read [delivery identity](../reference/ingestion-and-s3.md#cost-and-usage-delivery-identity) before correcting any existing delivery.

## Connect a recurring source

1. Have the operator provision a read-only [S3 connection profile](../reference/ingestion-and-s3.md#s3-connection-profiles) and restart the service with that configuration.
2. As a writer, add a source in **Ingestion**. Pick the profile, bucket and prefix. Set the expected dataset and declared version only if known.
3. Test access and publish one complete, immutable file at a new key. Check the first import after the settle delay and poll interval.
4. Configure the expected arrival interval for freshness reporting. It does not change how often the connector polls.

Do not point the worker at a prefix receiving cumulative overwrites, manifests or overlapping chunks. See [connector limits](../reference/ingestion-and-s3.md#s3-immutable-file-connector).
