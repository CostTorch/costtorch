# FOCUS™ 1.3 requirement sources

This directory retains the official FOCUS 1.3 release model, published errata,
and license without altering their bytes. `manifest.json` pins their origins,
source revisions, and SHA-256 hashes. The official model release is
`model-1.3.0.1.json`: the model in the original v1.3 source tag still contains
older requirement data and is not interchangeable with this release asset.

The upstream specification and model are copyright Joint Development Foundation
Projects, LLC, FOCUS Series and its contributors, licensed under
[CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). See [LICENSE.md](LICENSE.md).
These files are attributed to the
[FinOps Open Cost and Usage Specification project](https://github.com/FinOps-Open-Cost-and-Usage-Spec/FOCUS_Spec).

`corrections.json` is CostTorch's executable overlay. Each replacement includes the
original value, revised expression, reason and authoritative source. The loader
checks the original value before applying the change, so a source update cannot
silently invalidate a correction. Official errata 1–10 are already incorporated
in model 1.3.0.1; later errata are applied explicitly. Additional corrections
complete empty scalar expressions or repair an expression that contradicts its
own normative text. `CostTorchConditional` expresses a row-level implication;
`CostTorchMissingEvidence` identifies a missing semantic condition without assuming
it is true. Both are local extensions, not official FOCUS check functions.

The ResourceName `004-C` overlay removes an incomplete upstream condition that
tests only whether ResourceId is null. Its normative prose also requires a null
ResourceName when the resource has no assigned display name. The typed entity
evaluator checks the complete OR condition; absent name-assignment evidence
remains unknown rather than treating the omitted branch as not applicable.

`evidence-requirements.json` inventories all 303 upstream rules whose executable
requirement is empty. It distinguishes mechanical checks, permissions, and the
specific external evidence required to decide a semantic requirement. This
classification is not an attestation and cannot make a requirement pass. A
mechanical rule without an implementation remains `unsupported`; missing source
evidence remains `unknown`. Both prevent a mandatory rule from establishing
conformance. The rule's strongest normative clause controls severity, including
MUST clauses embedded in a model entry whose Keyword is MAY.

The executable inventory retains all 933 official model IDs. This count does
not establish complete specification coverage: metadata is absent from the
upstream model, and supplemental normative clauses and inherited conditions
must also be checked. Metadata and other supplemental checks retain separate,
explicit provenance. Opposite-dataset rules are reported as not applicable;
header inference never declares a specification version or certifies a dataset.

`metadata-requirements.json` adapts the normative metadata prose at the pinned
specification commit, with a source URL for every local rule and explicit
interpretation notes. `national-currency-codes.txt` is a derived membership
reference from the current and historic lists published by SIX, the ISO 4217
maintenance agency. Its header records both official URLs, publication dates,
retrieval date, and original XML hashes. Funds, metals and nonnational accounting
units are excluded. Historic codes remain available for historic datasets;
membership alone never establishes invoice denomination or date validity.
The manifest separately hashes these locally derived inventories.

The 933 upstream entries comprise 906 active, 10 deprecated and 17 removed
historical rules. Deprecated requirements still apply; removed rules remain
visible as not applicable. Shared attribute applicability follows each dataset's
dependency and format-function graph, so Contract Commitment validation does not
require Cost and Usage-only invoice or allocation requirements.

`supplemental-requirements.json` records identified normative prose clauses
without distinct upstream IDs and blanket dataset/attribute obligations. Unit
Format subclauses are checked by the shared unit predicate, but their invoking
columns and JSON properties use SHOULD, so they remain advisory in the artifact
report. The collection validator emits the Cost and Usage presence requirement and the
conditional Contract Commitment presence requirement from loaded complete
instances in an explicit generator availability scope. Missing datasets fail
only when the caller declares the inventory complete; partial inventories keep
absence unknown and never establish collection conformance. Co-delivery and
matching periods are not required. The supplemental ledger records these scope
and evidence limits rather than treating 933 IDs as proof of complete conformance.

FOCUS™ is a trademark of Joint Development Foundation Projects, LLC. See [trademark notices](../../../docs/notices.md).
