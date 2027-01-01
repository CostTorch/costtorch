# Monitor and troubleshoot

## Is the service ready?

```bash
curl --fail-with-body http://127.0.0.1:8080/api/v1/live
curl --fail-with-body http://127.0.0.1:8080/api/v1/ready
curl --fail-with-body http://127.0.0.1:8080/api/v1/health
```

**Live** checks the process. **Ready** checks that the server is not draining and can query the database. **Health** uses the readiness check and includes build information. If only liveness succeeds, check database connectivity, pool pressure and shutdown state before restarting anything. Readiness alone does not establish that migrations or imports are current.

For OpenTelemetry® export, configure [the OTLP endpoint](../reference/configuration.md#observability-demo-enrichment) and check for the service name `costtorch`. Monitor import freshness, rejection counts, readiness failures and query timeouts. Avoid putting account identifiers or authorization headers in alerts.

## The chart is empty or looks wrong

- **No rows:** Select the period covered by your file. For the sample, use September 2024. Clear filters, check source history and confirm the CLI and API use the same database.
- **Unexpected total:** Compare the same metric, currency, dates and active deliveries. Check for partial coverage, a query limit warning or a previous result left visible after a failed refresh.
- **HTTP 422:** Inspect the error body. For mixed currencies, filter to a single denomination *before* grouping. A comparison checks both windows. See [currency safety](../reference/currency-safety.md).
- **Missing prior percentage:** A missing or zero baseline is not a measurable percentage increase. Check both raw totals.

## An import failed

- **Conflict:** Compare the source, delivery key, content, validation policy and billing scope to the previous receipt. Never use append just to bypass an overlap. [Replacement](../reference/ingestion-and-s3.md#cost-and-usage-delivery-identity) preserves evidence.
- **Partial receipt:** Check rejected row counts and archived issues. Correct the source and review the active scope before resubmitting. A successful replay will not revalidate previously rejected rows.
- **No new objects:** Check the profile, prefix, extension, minimum age and poll interval. Confirm list and read permissions. The connector does not treat an overwritten key as a new independent delivery.
- **Access denied:** Check the workspace mode, actor role and source ownership. Readers cannot retrieve raw delivery contents. Do not switch a private service to demo mode to debug access.

## Report a problem

Record the build revision, endpoint, sanitized error, time range and a minimal synthetic example. Never attach credentials, customer bills or raw archives. Use the [private reporting instructions](../../SECURITY.md) for security issues.
