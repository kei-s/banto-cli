# Security Policy

## Supported versions

There is no release yet. Only the `main` branch receives security fixes.
Please check that the problem still exists on `main` before you report it.

<!-- TODO: at the first release, replace this section with "Only the latest release
receives security fixes" and a table: Latest release: Yes / Older releases: No. -->

## Reporting a vulnerability

**Please do not report security vulnerabilities through public issues,
discussions or pull requests.**

Report them privately through GitHub:

1. Open the [Security tab](https://github.com/kei-s/banto-cli/security) of this repository.
2. Click **Report a vulnerability** and fill in the form.

Direct link: <https://github.com/kei-s/banto-cli/security/advisories/new>

Please include:

- the version (`bnt --version`) and your OS
- what an attacker can do, and under which conditions
- steps or a proof of concept to reproduce it

If you cannot use GitHub's private reporting, open an issue that asks for a
private contact. Do not put any details of the vulnerability in that issue.

## What to expect

banto is maintained by one person in their spare time, so these are targets, not guarantees:

- We aim to acknowledge your report within **7 days**. <!-- TODO: confirm the number -->
- We will keep you updated while we work on a fix, and tell you when a fix is released.
- We publish a GitHub security advisory after the fix is released, and credit you
  unless you ask us not to.

## Scope

banto runs commands and agents on your own machine. Reports are welcome for, for example:

- a way to make `bnt` run commands, or read or write files, beyond what its configuration allows
- secrets (tokens, credentials) written to logs, the ledger or reports
- a malicious repository or input that makes `bnt` act against the user

<!-- TODO: adjust the examples to the features of the first public release.
Problems in Claude Code itself or in other tools should be reported to those projects. -->
