Keep all supported FOCUS versions readable. CSV and JSONL are encodings, not provider schemas. Never erase billing data or archives. Use BigDecimal/NUMERIC for money and usage; migrations are append-only.

Bind SQLx runtime values and allow-list identifiers before AssertSqlSafe; keep multi-statement writes transactional. Change the generator in CostTorch/costtorch-generator. Edit frontend/ and commit rebuilt ui/.
