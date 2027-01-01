# How CostTorch accounts for a total

An import receipt tells you what CostTorch accepted. It can't tell you whether the provider sent every charge or whether you selected the right charges for a report. Those questions require different evidence.

## A delivery identifies the input

Two identical rows can represent two separate charges. CostTorch identifies each Cost and Usage row by its source, delivery key, and position in the file. It doesn't discard a row just because another row has the same values.

By contrast, sending the same delivery again with the same settings returns the original receipt. The delivery key distinguishes a retry from an additional charge. An explicit replacement changes which delivery contributes to queries but preserves both archives. See [delivery identity and overlap rules](../reference/ingestion-and-s3.md).

## An accepted file can still have problems

CostTorch checks the structure of the export and records findings about individual rows. An import can commit valid rows and reject others. A successful retry doesn't fix missing rows. Check the original receipt and the rejection count before you rely on the result.

The [standalone FOCUS™ 1.3 validator](../reference/focus-validation.md) answers a different question: which specification requirements can the supplied evidence establish? For example, a file alone can't show that a provider supplied every required dataset. Missing evidence and unimplemented checks are distinct from passes. Neither ingestion nor validation certifies a provider.

## Totals depend on scope and currency

Before committing a Cost and Usage delivery, CostTorch compares the source and normalized values for accepted rows. It checks totals and counts of present and missing values for billed, effective, list, and contracted costs, separately by currency. A mismatch rolls back the transaction. This check can't detect a charge the provider omitted.

A report can select a narrower scope than the delivery. Suppose an export contains USD 10 and EUR 8. The summary shows two currency totals. A query for one monetary total fails because adding the numbers would imply an exchange rate. Grouping by currency doesn't change the input scope. [Filter to one currency](../reference/currency-safety.md) for each query.

CostTorch uses PostgreSQL® `NUMERIC` and Rust `BigDecimal` for amounts and usage. Monetary results use decimal strings so clients can preserve precision. When an allocation produces a rounding remainder, CostTorch assigns it to a recipient rather than losing part of the shared cost.

## Reproducing a result requires more than the file

The same export can yield different reports after a replacement, a filter change, or a revision to a shared dimension. To [audit a calculation](../how-to/audit-calculations.md), record the active deliveries, software revision, migrations, query, and any dimension or allocation revisions. If you need to verify invoiced charges, compare billed costs with the corresponding invoice details. An exact match on effective cost alone doesn't establish that the invoice is correct.
