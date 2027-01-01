# Licensing and provenance

CostTorch's original code and documentation are licensed under
[Apache-2.0](LICENSE). See [trademark notices](docs/notices.md) for brand ownership and the documentation site’s credits.
The following materials retain their own notices:

- [CostTorch Generator](https://github.com/CostTorch/costtorch-generator)
  is an Apache-2.0 test dependency. CostTorch doesn't bundle the generator
  in the application, container image, or release archives.
- [FOCUS™ specification, model and errata](specifications/focus/1.3/README.md):
  copyright Joint Development Foundation Projects, LLC, FinOps Open Cost and
  Usage Specification (FOCUS) Series and its contributors,
  [CC BY 4.0](specifications/focus/1.3/LICENSE.md). The README describes local
  overlays, adaptations and the separately derived SIX currency reference.
  Neither this distribution nor its validation results imply certification.
- The [FOCUS mixed-provider sample](crates/costtorch-test-utils/fixtures/README.md)
  is unmodified from the [FOCUS Sample Data project](https://github.com/FinOps-Open-Cost-and-Usage-Spec/FOCUS-Sample-Data/blob/adbdd17a132984d6e8583c149c236d2199c3f5bc/FOCUS-1.0/focus_sample.csv)
  ([CC BY 4.0](https://creativecommons.org/licenses/by/4.0/)). The other
  provider fixtures are synthetic or locally authored.
- Inter is distributed under the [SIL Open Font License 1.1](frontend/public/css/fonts/Inter-OFL.txt).
  The browser bundle includes [dependency notices](ui/third-party-licenses.txt).
  Both are served with the UI at `/css/fonts/Inter-OFL.txt` and
  `/third-party-licenses.txt`.
- The [Contributor Covenant](CODE_OF_CONDUCT.md) is adapted from version 2.1
  under [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/).

`Cargo.lock` and `package-lock.json` identify dependency versions. The license
allow-list in `deny.toml` is a review policy, not a substitute for distributing
the notices required by the dependencies in a binary release.

FOCUS™ is a trademark of Joint Development Foundation Projects, LLC.
