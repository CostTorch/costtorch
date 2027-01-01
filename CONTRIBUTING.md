# Contribute to CostTorch

Read the [code of conduct](CODE_OF_CONDUCT.md). Discuss breaking schema or API changes in an issue before you implement them. To report a vulnerability, follow the [security policy](SECURITY.md) instead.

## Prepare a change

1. [Set up a development environment](docs/how-to/development.md). Use synthetic data in tests, issues, and screenshots. Never share customer exports or credentials.
2. Add a test that demonstrates the behavior. Keep older FOCUS™ exports readable. For schema changes, add a migration instead of editing an existing one.
3. Edit web sources in `frontend/` and commit the rebuilt `ui/` assets. Submit changes to synthetic data generation in [CostTorch Generator](https://github.com/CostTorch/costtorch-generator).
4. Update the [documentation](docs/index.md) where readers need it. Use a tutorial for a first experience, a how-to guide for a task, reference for exact behavior, and explanation for design decisions.

## Run checks

Run `prek run --all-files` for formatting, linting, unit tests, documentation, and Python checks. For database, migration, ingestion, query, or API changes, also run `mise run db:up` and `mise run test:e2e`. For web changes, run `npm run ui:test`.

In your pull request, explain the problem, how you verified the fix, and any compatibility impact. Contributions are licensed under [Apache-2.0, section 5](LICENSE). Record third-party materials and licenses in [THIRD_PARTY.md](THIRD_PARTY.md).

FOCUS™ is a trademark of Joint Development Foundation Projects, LLC.
