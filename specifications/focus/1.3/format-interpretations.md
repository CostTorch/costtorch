# FOCUS™ 1.3 format evaluation

The validator checks raw values before the ingestion compatibility parser. Its
sources are the [pinned FOCUS v1.3 attributes](https://github.com/FinOps-Open-Cost-and-Usage-Spec/FOCUS_Spec/tree/v1.3/specification/attributes)
and the separately recorded upstream requirements-model errata.

- **Date/time:** requires an extended calendar date, uppercase `T`, two-digit
  hours/minutes/seconds and uppercase UTC `Z`. ISO fractional seconds are valid;
  the prose gives no fractional precision limit. Both ISO decimal separators
  are accepted. Calendar validity is checked without rounding the fraction.
  [RFC 3339 section 5.6 and Appendix A](https://www.rfc-editor.org/rfc/rfc3339)
  describe the ISO profile and fraction grammar. Storage precision is a separate
  limitation and does not establish a conformance violation.
- **Numeric:** accepts a single integer, decimal or uppercase `E` notation;
  positive signs, signed positive exponents, units, commas and expressions fail.
  There is no precision or exponent cap in the lexical check. Arithmetic and
  database representability are separate checks.
- **Currency:** national code membership uses the pinned SIX current and
  historical lists in `national-currency-codes.txt`. Historical codes allow
  historical exports; membership does not prove the invoice denomination or
  period-specific validity. Virtual pricing currencies are allowed, but their
  classification and original values require provider evidence.
- **Unit:** all FOCUS 1.3 unit columns invoke UnitFormat as a recommendation, so
  unit findings retain SHOULD severity. Explicit `GB-Hours` and `MB-Days` style
  examples are accepted despite the later conflicting composite-separator
  sentence. Other composites use slash/space. New count nouns must start with an
  uppercase letter; their vocabulary, Unicode letters and digits are not limited
  to a fixed list. Data abbreviations and recognized time units follow the
  published capitalization and upper data-size bound.
- **JSON:** parses raw subvalues to retain duplicate keys and exact numbers.
  Object keys are unique at every depth. Array equality ignores object key
  ordering and numeric spelling (`1` equals `1.00`), without floating point or
  exponent expansion. Arrays must be homogeneous, unique and non-null. The
  three-level nesting recommendation remains advisory; exceeding the decoder's
  128-level resource bound or the 10,000-character operand budget for numeric
  equality is unresolved evidence, not a normative failure.
- **Strings and null:** string case and spaces remain unchanged. Original
  provider values, entity change history and placeholder intent cannot be proved
  by one export. The strict CSV boundary treats empty cells as null and keeps the
  literal string `NULL` as text. Compatibility ingestion retains its existing
  null conventions. CSV cannot distinguish quoted empty text from absent values
  after field decoding, so null-intent requirements remain explicit unknowns.
  For StringHandling-A-007-O, "spaces" means U+0020: empty JSON strings and
  strings containing only these spaces are checked against active mandatory
  non-null conditions. Tabs, nonbreaking spaces and em-spaces are preserved;
  the clause does not define a broader whitespace class. No values are trimmed.

JSONL decoding applies the duplicate-key check before producing canonical CSV,
including serialized JSON strings in FOCUS JSON columns. Nested key order stays
unchanged so valid existing inputs keep their canonical delivery bytes.
Strict JSONL validation instead retains native wire types and original numeric
spelling in a `DatasetTable`. This prevents a boolean identifier from becoming a
string, distinguishes empty strings from nulls, and preserves evidence such as
the explicit positive exponent sign in `1E+2`. Numeric strings need an explicit
transport interpretation before they can establish a Decimal type; they remain
unresolved without it. The compatibility ingestion converter retains its earlier
numeric canonicalization for replay identity.

FOCUS™ is a trademark of Joint Development Foundation Projects, LLC. See [trademark notices](../../../docs/notices.md).
