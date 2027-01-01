# Explore your first bill

Use the [local sample](quick-start.md) to answer two questions: **How much was billed?** and **Which services contributed to that amount?**

![Cost Explorer showing the period, metric and grouping controls, a provider chart and a partial-total warning](../public/explorer.webp)

The image uses a separate synthetic test fixture with several months of history and writer access. The sample below covers one month and is read-only.

## Check the total first

1. Open **Cost Explorer**. Under **Period**, choose **Custom dates** and select September 1–30, 2024. On small screens open the view controls first.
2. Select **Billed Cost**, group by **Provider**, and clear any filters. All 1,000 sample rows use USD. Summing the source column gives about **USD 20.52**.
3. Switch the metric to **Effective Cost**. The source total is about **USD 14.98**. The difference is not necessarily a saving. These metrics recognize purchases at different times. See [cost metrics](../concepts/metrics.md).
4. Check coverage before quoting a number. **Partial total** means the sum covers observed values only. Open **Details** to investigate. A missing value is not a zero.

## Find the services behind a provider

Set **Drill down to** to Service. Choose a provider in **Cost breakdown** and check the resulting filter and grouping. Use **Filters** to narrow the results further. For example, isolate a service before grouping by region. Remove the filter to return to the whole bill.

Searching breakdown rows only helps find a row in the results. It does not change the query total. Switch from **Summary** to **By date** to inspect individual buckets. If the row limit warning appears, narrow the scope before exporting.

## Compare periods

The previous period is calculated from the selected dates. To compare two populated windows in the sample, select September 16–30 and compare against September 1–15. Check the actual dates shown under both totals. For full-month comparisons use an installation with multiple months.

Read **Net change** as the current amount minus the previous amount. A change from 80 to 100 is +20, or +25%. A zero or absent baseline cannot support that percentage. **Largest changes** ranks comparable groups; inspect new or disappearing groups separately.

Use **Export CSV** for a local copy. Treat exports and shared filter URLs as sensitive. For repeatable analysis, save the [API request](../reference/api.md) with its time range and the deployed revision.
