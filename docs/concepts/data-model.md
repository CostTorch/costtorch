# The FOCUS™ data model

The [FinOps Open Cost and Usage Specification](https://focus.finops.org/) gives technology providers a shared vocabulary for billing exports. CostTorch consumes those exports; it does not sign in to a provider's billing console to reconstruct an invoice.

## What belongs in a total?

| Dataset | Question it helps answer | How to use it |
| --- | --- | --- |
| Cost and Usage | What was charged, and for which resource? | Start here for spend. Each row describes a charge, not necessarily a unique resource. |
| Billing Period | Which period is being reported? | Check issuer and period state. |
| Invoice Detail | Does billed spend agree with the invoice? | Reconcile; do not add invoice totals to charge totals. |
| Contract Commitment | What obligation was purchased? | Investigate contract terms and dates. |
| SKU Price | What rate is on the price list? | Preview reference data only. A unit price is not a charge. |

Support varies by version. The [compatibility matrix](../reference/focus-validation.md) distinguishes ingestion from standalone validation.

## From file to chart

CostTorch records a Cost and Usage **delivery** under a source and key. Within it, row ordinals distinguish even two identical lines. Accepted rows become queryable cost lines; the evidence retains the original inputs and validation findings. A replacement can change which lines are active without deleting either archive.

For example, an account can send two identical charges for two resources. Removing duplicates by amount would lose spend. Replaying the same delivery is a different operation: it should not add those charges again.

The query engine selects a time range, filters the lines and groups them by [dimension](../glossary.md#dimension). It aggregates the requested metrics only after checking the relevant currencies. Grouping by service changes the breakdown, not the underlying charges.

## What a successful import means

A version inferred from headers is a hint, not proof of the provider's declared version. Parsing a row, checking selected rules, preserving totals through normalization and matching an invoice are separate tests. See [architecture and trust](../contributing/architecture.md) and [audit a calculation](../how-to/audit-calculations.md).
