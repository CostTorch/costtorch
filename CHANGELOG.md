# Changelog

All notable changes to CostTorch are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project uses [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- Import FOCUS™ 1.0–1.5 exports from files or S3-compatible storage into PostgreSQL.
- Explore spend, allocate shared costs, and reconcile invoices in the web interface or through the API.
- Validate FOCUS 1.3 datasets without a database.

### Changed

- The local setup uses Docker® Compose and a bundled sample. `mise run db:seed` imports only that sample, not the contents of `data/`.

### Removed

- The development container and cluster-specific demo deployment, including the image's daily publisher wrapper. The CLI no longer includes `demo-data`. The `demo` access mode still supports read-only sample databases.
- The bundled `costtorch-generate` binary and vendored source. Install [CostTorch Generator](https://github.com/CostTorch/costtorch-generator) separately.
- The standalone workload catalog script, sample preparation shortcuts, and destructive `data:clean` and `db:reset` tasks.

FOCUS™ is a trademark of Joint Development Foundation Projects, LLC.
