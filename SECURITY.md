# Reporting a vulnerability

Please use [Security → Report a vulnerability](https://github.com/CostTorch/costtorch/security/advisories/new).
If private reporting isn't available, contact a maintainer privately through
their public profile. If necessary, open a public issue asking for a private
contact **without including details of the vulnerability**.

Include the affected revision, deployment mode, expected and actual behavior,
and steps to reproduce with synthetic data. Never attach billing exports,
database dumps, credentials, identity assertions or unredacted logs.
Coordinate disclosure privately while maintainers investigate.

For a suspected exposure, revoke affected credentials at their issuer and
review access logs. Removing a secret from the current checkout does not
remove it from Git history, caches, forks or previously built images.

Use a separate, empty database for demos. Both `demo` and `public_read`
allow anonymous reads. Keep production installations in `private` mode and
review [access and secrets](docs/reference/configuration.md) before exposing them.
