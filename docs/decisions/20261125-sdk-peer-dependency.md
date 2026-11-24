# The Agent SDK as a peer dependency, with no lockfile

Date: 2026-11-25. PR: none (stage 10 of the staged build, committed to main)

## Context

`sdk-host` depends on `@anthropic-ai/claude-agent-sdk`. Its npm package says "© Anthropic PBC. All rights reserved"
and its use is governed by Anthropic's Commercial Terms of Service and the Claude Code legal agreements, while this
repository is MIT. Until now `package.json` listed the SDK under `dependencies`, and `sdk-host/package-lock.json` (in
the repository) pinned it and its transitive dependencies. A reader could take the SDK for a part of this MIT
repository. This replaces the dependency and lockfile points of `20261124-sdk-host.md`; its other points stand.

## Decision

- `README.md` gets a "Third-party terms" section: the SDK is not open source, its terms (with links), this repository
  does not include it, and users bring their own credentials. `LICENSE` stays MIT.
- `@anthropic-ai/claude-agent-sdk` moves from `dependencies` to `peerDependencies`, still pinned to `0.3.327`, without
  `peerDependenciesMeta` optional. It reads as "the user's side installs it", and npm 7 and later installs peer
  dependencies by default, so nothing else changes for `sdk-test` and `bnt-install`. The dev dependencies
  (`typescript` 7.0.2, `@types/node` 26.6.6) stay pinned.
- `sdk-host/package-lock.json` leaves the repository. `sdk-host/.npmrc` sets `package-lock=false`, `.gitignore` lists
  the file, and `mise run lint-sh` fails when it is tracked.
- `scripts/sdk-deps` runs `npm install --no-package-lock --ignore-scripts --no-audit --no-fund` (was `npm ci`), on
  macOS and elsewhere. The cache key uses the sha256 of `package.json` instead of the lockfile.
- `scripts/bnt-install` copies only `package.json` and runs `npm install --omit=dev --omit=optional --ignore-scripts
  --no-package-lock --no-audit --no-fund` (was `npm ci`). `--omit=optional` still leaves out the SDK's bundled claude
  binaries; the peer dependency is not optional, so it is installed.
- `sdk-host/src/host.ts` reads the pinned version from `peerDependencies` when `node_modules` has no SDK.

The cost: without a lockfile the transitive dependencies (those of the SDK, such as `@anthropic-ai/sdk`, `hono`,
`express` and `zod`) are no longer pinned. Each `npm install` takes the newest versions their ranges allow, so two
installs on different days can differ (at this change, 8 of them already resolved to newer patch or minor versions than
the old lockfile; the stage report lists them). We accept this: the direct dependencies stay exact, the SDK's own
version is what decides how the host behaves, and the tests (`mise run sdk-test`) and the start check of
`bnt-install` (the host loads the SDK and prints its usage) run against what was really installed. `sdk-deps` keeps a
cache per `package.json`, so the development machine moves only when `package.json` changes or the cache is deleted.

## Options not chosen

- Keep `dependencies` and the lockfile, with only the README section: the lockfile in the repository pins and names
  every package of the SDK, which looks more like shipping it.
- `optionalDependencies`: `bnt-install` runs with `--omit=optional` (to leave out the bundled claude binaries), so the
  SDK itself would not be installed.
- `peerDependenciesMeta` optional: npm would then not install the SDK by default, and the host does not run without
  it.
- Keep a lockfile outside the repository (generated per install): it pins nothing across machines, so it adds a step
  without a gain.

## Unverified

- No statement from Anthropic says that a public repository may name an "All rights reserved" package as a peer
  dependency. The choice follows the examples surveyed and the text of the terms; it is not legal advice.
- npm releases older than 7 do not install peer dependencies; the pinned node 26.13.1 bundles a newer npm, and other
  npm versions were not tried.
- A transitive dependency that breaks in a later release would show only on the next install with a new cache key.
