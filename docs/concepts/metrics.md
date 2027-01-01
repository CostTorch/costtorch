# Costs, quantities and periods

Pick a question before picking a metric. The following are practical interpretations of [FOCUS™ cost fields](https://focus.finops.org/), not alternative definitions of the standard.

| Question | Field | Interpretation |
| --- | --- | --- |
| What amount was billed? | `BilledCost` | Charge as billed, including its sign. Start here for invoice reconciliation. |
| What cost is attributed to this use? | `EffectiveCost` | Cost after the applicable treatment of commitments and amortization. |
| What would the listed rate imply? | `ListCost` | Cost at list terms, before negotiated reductions. |
| What do the agreed rates imply? | `ContractedCost` | Cost at negotiated terms before applying commitment discounts. |

## A purchase and its use

Suppose an annual commitment is billed upfront at USD 1,200. In a simplified example with equal monthly use, the purchase could show USD 1,200 billed while covered usage receives USD 100 of effective cost each month. Do **not** add the two measures. They answer different questions. Actual attribution depends on the export, including unused commitments. CostTorch reads the reported fields; it does not infer a provider's missing amortization schedule.

## Two clocks

A **billing period** identifies the billing cycle. A **charge period** describes the interval associated with a charge. A September invoice can contain adjustments relating to earlier usage. Match the same scope, dates, currency, credits and taxes before concluding that two totals disagree.

Use explicit dates when sharing a result. For a September API query, start on September 1 and use October 1 as the exclusive end. The UI shows the last included day.

## Units and coverage

A service might report 2,000 consumed requests and price them as two units of 1,000. Check both quantity and unit before comparing rates. Do not sum unrelated units such as hours and bytes.

A blank amount is not a free service. Compare observed and missing counts and keep the coverage warning alongside any exported total. For mixed currencies, run separate filtered queries; [currency safety](../reference/currency-safety.md) explains why grouping alone is insufficient.
