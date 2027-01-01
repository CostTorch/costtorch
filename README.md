# CostTorch

CostTorch is a self-hosted cloud cost explorer. Import billing data into PostgreSQL®, compare spend across providers, and trace a total back to the rows that contributed to it. Use the web interface, HTTP API, or CLI.

CostTorch reads [FinOps Open Cost and Usage Specification (FOCUS™)](https://focus.finops.org/) 1.0–1.5 exports from local files and S3-compatible storage. The CLI accepts CSV and JSON Lines, including gzip files. Convert provider-native exports to FOCUS before you import them. [Dataset support and validation limits](docs/reference/focus-validation.md) vary by version.

## Get started

- **[Explore sample costs with Docker® Compose](docs/getting-started/quick-start.md).** Import 1,000 sample rows and verify the total. You don't need a cloud account or a local Rust or Node.js® installation.
- **[Import your own export](docs/getting-started/import.md).** Use a separate database and require authentication before you serve billing data. Both `demo` and `public_read` allow anonymous reads.

## Documentation

[Documentation site](https://docs.costtorch.dev/) · [Guides and reference](docs/index.md) · [Glossary](docs/glossary.md) · [Configuration](docs/reference/configuration.md) · [S3 ingestion](docs/reference/ingestion-and-s3.md) · [Shared costs](docs/how-to/allocate-shared-costs.md) · [Audit a calculation](docs/how-to/audit-calculations.md)

## Contribute

See [Contributing](CONTRIBUTING.md) for development and testing instructions. Use [CostTorch Generator](https://github.com/CostTorch/costtorch-generator) to create synthetic data for [bug reports](https://github.com/CostTorch/costtorch/issues/new/choose). [Report security vulnerabilities privately](SECURITY.md).

## License

[Apache License 2.0](LICENSE). See [third-party notices](THIRD_PARTY.md).

FOCUS™ is a trademark of Joint Development Foundation Projects, LLC. CostTorch is independent and does not claim certification or endorsement. See [trademark notices](docs/notices.md).
