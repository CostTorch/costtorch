# Daily FOCUS™ Demo Through Garage

The optional synthetic demo generates immutable daily FOCUS 1.4 CSVs into private Garage object storage and imports them through CostTorch's normal S3 ingestion worker (visible under **Garage FOCUS demo** on the **Ingestion** screen).

The former `costtorch-seed-growth` direct-DB CronJob is retired; historical rows and completed job records remain intact.

## Synthetic Stream Contract

- **Workload:** Uses saved `b2c-v1` monthly plans at `10000` basis points (100%, USD 2,000,000 annual run-rate target) with distinct daily-billed accounts, resources, invoices, and commitments.
- **AWS ownership:** New days use `garage-daily-v3`. Commerce runs storefront and marketplace production, Platform runs shared infrastructure, and Engineering runs an always-on development sandbox and staging. Resource IDs continue across the upgrade; each recurring resource keeps its new owner across months. Usage and credits move as whole rows; invoices and commitments reconcile per billing account. The default plan includes EC2 in all five subaccounts. Custom plans retain their own service mix; the publisher does not invent charges to fill missing services. Other providers keep their existing account identities.
- **Replay:** The first receipt (including a prepared upload) pins all four files for a day. Existing v2 days replay byte-for-byte, even in a mixed seven-day window. The `garage-daily-v2/` folder is the original storage namespace, not the generator version. Historical accounts remain visible in longer date ranges; do not backfill them with a second copy.
- **Cutover boundary:** Catch-up covers the last 7 completed UTC days clamped to `COSTTORCH_DEMO_START_AT`. On an upgrade, use the verified end of the last legacy charge interval. Never move this boundary backwards after publication.
- **Strict FOCUS 1.4:** Exact decimal amounts/quantities, FOCUS 1.4 declared, `strict_mode: true`.
- **Daily object keys** (four independent files per UTC day):
  ```text
  focus/demo-v2/garage-daily-v2/YYYY-MM-DD/01-billing-periods.csv
  focus/demo-v2/garage-daily-v2/YYYY-MM-DD/02-contract-commitments.csv
  focus/demo-v2/garage-daily-v2/YYYY-MM-DD/03-invoice-details.csv
  focus/demo-v2/garage-daily-v2/YYYY-MM-DD/04-cost-and-usage.csv
  ```
- **Legacy v1 stream:** The earlier 1% `garage-daily-v1` stream under `focus/daily-v1/` stays paused with its objects and receipts preserved (see [`deploy/k8s/garage-demo-legacy-source.json`](../../deploy/k8s/garage-demo-legacy-source.json)).

## Schedule and Publisher Command

One `costtorch-demo-publish-daily` CronJob runs at **00:47, 01:47, 02:47, 06:47, 12:47 and 18:47 UTC** (`concurrencyPolicy: Forbid`, 2 retries, 30-minute deadline). It publishes yesterday’s billing periods in the first wave, commitments in the second, and invoices and costs together in the third. Subsequent runs verify existing objects and catch up missed waves. These are dataset delivery windows, not more copies of spend. Providers share one immutable cost file. Connector settlement and scanning are asynchronous; check all four imports before treating the day as complete.

Historical gap repair is not part of this schedule. Investigate refusals or rejected files; never move the cutover or delete receipts to retry.

The schedule uses [the publisher wrapper](../../deploy/k8s/publish-demo-daily.sh):

```bash
costtorch demo-data publish-daily \
  --profile-id garage-demo-writer \
  --bucket costtorch-demo-focus \
  --prefix focus/demo-v2/ \
  --days 7 \
  --scale-bps 10000 \
  --stream full \
  --start-at "$COSTTORCH_DEMO_START_AT" \
  --annual-run-rate 2000000 \
  --staggered
```

## Storage Profiles & Operations

- The API uses `garage-demo` for read-only bucket access. The CronJob uses `garage-demo-writer` to publish objects and verify their exact bytes on replay. NetworkPolicy restricts Garage S3 access to those two workloads.
- **Failure handling:** Partial days or missing runs catch up automatically on the next 7-day window without overwriting accepted keys. For cluster bootstrap, deployment, and recovery commands, see [`deploy/k8s/README.md`](../../deploy/k8s/README.md).
