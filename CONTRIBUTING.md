# Contributing to CostTorch

Contributions are accepted under [Apache-2.0](LICENSE) Section 5. Record any third-party materials and their licenses in [THIRD_PARTY.md](THIRD_PARTY.md).

Propose breaking schema changes before implementation. Update the generator upstream, not under `vendor/`.

## Quality Gates

Run `mise run check` and `prek run --all-files`. Database, migration, ingest, query, and API changes also require `mise run test:e2e`; UI changes require `npm run ui:test` and committed `ui/` output.

Report security issues via [SECURITY.md](SECURITY.md) and billing bugs with a **synthetic** reproducer, never a customer export.
