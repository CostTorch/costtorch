# Contributing to CostTorch

Contributions are accepted under [Apache-2.0](LICENSE) Section 5. Record any third-party materials and their licenses in [THIRD_PARTY.md](THIRD_PARTY.md).

Propose breaking schema changes before implementation. Update the generator upstream, not under `vendor/`.

## Quality Gates

Run `mise run check` and `prek run --all-files`. Database, migration, ingest, query, and API changes also require `mise run test:e2e`; UI changes require `npm run ui:test` and committed `ui/` output.

Report security issues via [SECURITY.md](SECURITY.md) and billing bugs with a **synthetic** reproducer, never a customer export.

## Documentation

Edit the Markdown in [docs/](docs/). Use Node.js® 22, `npm ci --prefix docs` and
`mise run docs:dev` for live editing. Run `mise run docs:build` (includes a
static link check) and `mise run docs:preview` before publishing. The lockfile
overrides VitePress 1.x’s Vite 5 dependency to use the patched Vite 6 line.
Do not commit the site output. The Pages workflow deploys from main; DNS,
the custom domain and HTTPS are managed separately in the domains stack.

Run `mise run docs:generate` and commit the results after changing clap help,
versioned API routes or TOML keys. CI checks the generated files. Capture
screenshots only from the synthetic UX test with `UX_SCREENSHOTS` set, never
a customer deployment. Use the symbol on first prominent trademark use and
check [owner notices](docs/notices.md); leave code, identifiers, upstream
material and filenames intact.
