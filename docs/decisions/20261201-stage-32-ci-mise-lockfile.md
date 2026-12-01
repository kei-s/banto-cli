# The ci job runs the mise install once more after a failed download

Date: 2026-12-01. PR: none (stage 32 of the staged build, committed to main)

## Context

The `ci` job of `ci.yml` on `macos-15` failed in the step of `jdx/mise-action@v5.2.8`, before any check ran:

```
mise ✗ actionlint@1.7.12  1.5s · failed: lockfile entry for actionlint@1.7.12 on macos-arm64 locks https://github.com/rhysd/actionlint/releases/download/v1.7.12/actionlint_1.7.12_darwin_arm64.tar.gz
mise ERROR installation failed; previous lockfiles were preserved
```

The words "lockfile entry" do not mean that a `mise.lock` was used. What the run and mise 2026.11.15 show:

- The repository has no `mise.lock`, and the action ran `mise install` without `--locked` (the action adds it only when
  it finds a lock file). Settings and inputs were the defaults; the commit before it changed only task descriptions in
  `mise.toml`, which gave the cache a new key, so the job installed every tool fresh.
- mise keeps the expected URL and checksum of each download in memory in the same structure as a lock entry. For an
  `aqua:` tool it fills the checksum from the digest GitHub gives for the release asset and from the checksum file of
  the release. `verify_checksum` (`src/backend/mod.rs`) wraps a failed check with "lockfile entry for ... locks
  <url>", and the line of the progress display shows only that outer message, not the cause under it.
- `installation failed; previous lockfiles were preserved` comes from `ensure_install_succeeded`
  (`src/lockfile/generate.rs`), which fails a command after any failed install in the default
  `lockfile_mode = "generate"`; it keeps the lock files as they were and here there were none.
- The asset of actionlint 1.7.12 for darwin arm64 was uploaded on 2026-03-30 and not changed since; its sha256 equals
  both GitHub's digest and the release checksum file.
- The next run with the same cache key (also not found), the same mise and the same runner image installed
  actionlint 1.7.12 in 0.8 s. The ubuntu jobs of `spec.yml` at the same minute installed it too.
- Given a shortened copy of the same asset, mise 2026.11.15 prints the same progress line word for word; the cause
  under it is `Checksum mismatch ... Expected: sha256:aba9ced2... Actual: ...`. A second `mise install` with the same
  data directory then succeeds: mise removed the bad download.

Cause, as far as the log shows: the archive that runner received did not match the release digest (a bad download),
not a setting of this repository. The run printed no hash, so which bytes it got is not seen.

## Decision

- `ci.yml` gives the step of `jdx/mise-action` the id `mise` and `continue-on-error: true`, and runs the same action
  with the same inputs once more when that step failed. The second run restores no cache (the first saved none),
  installs only what is missing, sets the environment of the later steps and saves the cache. If it fails too, the job
  fails as before. The first failure stays in the log and the annotations.
- No change to `mise.toml`, the backends or the mise settings.

## Options not chosen

- Undo a change of the stage before: none of its changes caused the failure; it only made the cache miss.
- `lockfile = false` (or `MISE_LOCKFILE=0`) in CI: the expected checksum comes from the release, not a lock file, so the
  check would still fail on a bad download.
- Another backend for actionlint (`github:rhysd/actionlint`): it checks the same GitHub digest, so a bad download fails
  it the same way.
- A retry in a shell step (`mise install || mise install`) with `install: false`: the action would then have to save
  the cache in its post step and the environment of mise would not be exported by it.
- The `jactionlint` fork that mise suggests: a change of a dependency, for a separate change.

## Unverified

- That the bytes the runner received were wrong: the log shows only the outer message. The matching message and a
  passing second install are reproduced locally with a shortened file, not on a runner.
- That the second step works on a runner: the failure is rare and is not reproduced there.
- The ubuntu jobs of `spec.yml` download tools the same way (the action installs node, java and quint; `mise exec`
  installs the rest later) and can fail the same way; they are not changed here.
