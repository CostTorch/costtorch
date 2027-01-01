# CostTorch Generator

> Bring your cloud costs into FOCUS.

Generate deterministic synthetic FOCUS billing datasets for tests and demos (not provider certification).

```sh
cargo install --locked --path .
costtorch-generate daily --date 2026-10-13 --output day-2026-10-13
```

- `daily` writes four linked CSVs to a new directory (import order: Billing Period, Contract Commitment, Invoice Detail, Cost and Usage). Keep standalone daily fixtures out of live archives.
- Pass `--seed` for repeatable scenario datasets (FOCUS 1.0–1.4). Use `reference --focus-version 1.3` for the FOCUS 1.3 reference bundle.
- For continuous histories, persist plans from `costtorch_generate::demo::{build_initial_plans, build_next_plan}` and replay with the original plan and layout. The existing daily and monthly formats retain their original synthetic account, service and resource strings: changing those bytes would invalidate published receipts.

Licensed under [Apache-2.0](LICENSE).
