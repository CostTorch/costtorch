# Glossary

Use search to find a column such as `EffectiveCost`, or copy a heading link to share a term. **Standard** entries explain terminology from the [FOCUS™ specification](https://focus.finops.org/). **Practice** entries describe FinOps and analysis vocabulary. **CostTorch** entries describe this implementation. For exact requirements use the specification for the declared version, not a header hint.

- **Reading a bill:** [Billed Cost](#billed-cost) · [Effective Cost](#effective-cost) · [List Cost](#list-cost) · [Contracted Cost](#contracted-cost)
- **Assigning spend:** [Allocation](#allocation) · [Cost driver](#cost-driver) · [Recipient](#recipient) · [Shared pool](#shared-pool)
- **Checking an import:** [Delivery](#delivery) · [Provenance](#provenance) · [Reconciliation](#reconciliation) · [Replay](#replay)

## Aggregation

**Practice.** Combining records into a measure, such as a sum per service. Check units, coverage and [currency](reference/currency-safety.md) before adding amounts.

## Allocation

**Practice.** Distributing shared spend to recipients according to a rule. The total must be conserved. See [the worked example](how-to/dimensions.md).

## Allocation basis

**CostTorch.** The values used to calculate each recipient's share. A proportional allocation divides each eligible weight by the sum of eligible weights. See [allocation rules](how-to/allocate-shared-costs.md).

## Amortization

**Practice.** Recognizing a purchase over the periods that benefit from it instead of attributing all cost to the purchase date. See [a commitment example](concepts/metrics.md#a-purchase-and-its-use).

## Billed Cost

**Standard · `BilledCost`.** The charge amount as billed. Use this measure for invoice checks, not as a substitute for [Effective Cost](#effective-cost). A credit can be negative.

## Billing account

**Standard · `BillingAccountId`.** The account associated with billing responsibility. Qualify its identifier by provider; identical text across providers does not establish a common account.

## Billing currency

**Standard · `BillingCurrency`.** The currency of billed amounts. A pricing currency or payment currency can differ. CostTorch does not perform foreign exchange conversion.

## Billing period

**Standard · `BillingPeriodStart`, `BillingPeriodEnd`.** The billing cycle containing the charge. The start is included and the end excluded. Compare [charge period](#charge-period).

## Change set

**CostTorch.** A draft of related edits that can be previewed, validated and published together. A draft is not the active definition.

## Charge period

**Standard · `ChargePeriodStart`, `ChargePeriodEnd`.** The interval a charge relates to. It can differ from the billing cycle, for example when usage is corrected later.

## Commitment discount

**Standard.** A discount tied to an obligation to spend or consume a specified amount. Check eligibility, duration and utilization rather than assuming every charge receives that rate.

## Conformance

**Standard.** Satisfaction of the applicable specification requirements. Successful ingestion or passing selected [validation checks](reference/focus-validation.md) is not certification.

## Consumed quantity

**Standard · `ConsumedQuantity`.** The amount used in the associated consumed unit. Compare [pricing quantity](#pricing-quantity) before deriving a rate.

## Contracted Cost

**Standard · `ContractedCost`.** Cost at negotiated rates before applying commitment discounts. Compare with [List Cost](#list-cost) over the same charges and currency.

## Cost driver

**Practice.** A measure that helps explain or assign spend. Request counts might be a better driver for a shared gateway than each team's total bill.

## Coverage

**CostTorch.** How much of the selected input has an observed metric value. A partial sum can be arithmetically correct without representing every charge.

## Delivery

**CostTorch.** A Cost and Usage import identified by source and delivery key. The receipt records the outcome. Within a delivery, the logical row ordinal distinguishes identical records.

## Dimension

**Practice.** A field or rule used to split results into groups, such as service, region or team. A [custom grouping](how-to/dimensions.md) can assign business labels.

## Effective Cost

**Standard · `EffectiveCost`.** Cost attributed to a charge after the applicable treatment of purchases and commitments. Useful for comparing consumption across periods. See [amortization](#amortization).

## FinOps

**Practice.** Collaboration between engineering, finance and business teams to make decisions about technology spending and value. See the [FinOps Foundation™ website](https://www.finops.org/).

## FOCUS™ specification

**Standard.** The FinOps Open Cost and Usage Specification defines shared billing datasets and column meanings. See the [data model](concepts/data-model.md) and [version matrix](reference/focus-validation.md).

## Invoice

**Practice.** A statement of amounts billed. Compare invoice detail with corresponding billed charges; do not add invoice totals to consumption totals.

## List Cost

**Standard · `ListCost`.** Cost at list prices rather than negotiated terms. A difference from effective cost alone does not establish realized savings.

## Measure

**Practice.** The numeric value being analyzed. In a query, request measures in `metrics` and group them by dimensions.

## Normalization

**CostTorch.** Mapping exported fields to a common representation. The ingestion path checks that accepted amounts and counts survive this mapping; it does not invent missing costs.

## Pricing quantity

**Standard · `PricingQuantity`.** The number of pricing units used to calculate a charge. Two units priced per thousand can correspond to 2,000 consumed requests.

## Provenance

**CostTorch.** Evidence linking a normalized cost line to its delivery, source row and ingest decisions. See [auditing](how-to/audit-calculations.md).

## Provider

**Standard.** The organization providing a service. Header names vary with specification version. Do not assume the provider, invoice issuer and publisher are the same organization.

## Receipt

**CostTorch.** The recorded outcome of an import. Inspect accepted and rejected counts as well as replay status before deciding to retry.

## Recipient

**CostTorch.** A target, such as a team, that receives a share of an allocated pool.

## Reconciliation

**Practice.** Comparing independent amounts for the same scope. Source-to-normalized conservation and invoice-to-charge reconciliation answer different questions.

## Replacement

**CostTorch.** A new qualifying delivery supersedes a prior one while retaining both archives. Exact scope and source rules apply; see [delivery identity](reference/ingestion-and-s3.md#cost-and-usage-delivery-identity).

## Replay

**CostTorch.** Resubmitting the same delivery with unchanged content and intent returns the original receipt without adding its rows again.

## Reservation

**Practice.** A provider-specific arrangement for capacity or discounted use over time. Do not infer the charge treatment from the product name alone.

## Service

**Standard · `ServiceName`.** The offering associated with a charge. A service can contain many resources, SKUs and rates.

## Shared pool

**CostTorch.** Spend selected for distribution, such as shared networking. Avoid counting it again as direct spend in the allocation basis.

## Source row

**CostTorch.** One logical input record. A quoted CSV field can contain line breaks, so record ordinal and file line number are not interchangeable.

## Subaccount

**Standard · `SubAccountId`.** A subordinate account or scope within a billing relationship. It is not necessarily a team.

## Unit price

**Practice.** A rate for one pricing unit. Check the currency, pricing unit, tier and applicable discounts before multiplying by quantity.

## Variance

**Practice.** The difference between current and comparison amounts. Going from 80 to 100 is a variance of +20 or +25% against the baseline of 80.
