# spec.yml runs spec-verify in a matrix of jobs

Date: 2026-12-01. PR: none (stage 30 of the staged build, committed to main)

## Context

The `spec` job of `spec.yml` ran everything one after another on one `ubuntu-24.04` runner, and took 30 min 29 s:

| part | time |
|---|---|
| set up, checkout, mise-action (cache miss), the quint version step (it installs the other tools of `mise.toml` too) | 27 s |
| `mise run spec` (with the download of the evaluator) | 90 s |
| `mise run spec-verify`: 55 lines of `spec/expect.txt`, one at a time | 1,706 s (28 min 26 s) |
| saving the caches, cleanup | 3 s |

`scripts/spec-verify` checks one instance at a time (each start of quint, Java and Apalache costs about 8 to 10 s), and
a runner has 4 CPUs and 16 GB. Every check must still run on every pull request. The seconds of each line in that run:

| module | lines | seconds | the heavy lines |
|---|---|---|---|
| Mail | 13 | 565 | MailLeadRead 169, MailWorkerRead 122 |
| Approval | 12 | 498 | ApprovalAll 373 |
| Slots | 12 | 433 | SlotsTwoBase 235 |
| Handoff | 6 | 74 | |
| Wake | 6 | 70 | |
| JobLife | 6 | 66 | |

## Decision

### The jobs

`spec.yml` has three jobs:

- `models`: the spec map check, `scripts/quint-evaluator` and `mise run spec` (as before; `ci.yml` is unchanged).
- `verify`: a matrix of five jobs, all at the same time (`fail-fast: false`, so every job runs to its end). Each runs
  `scripts/spec-verify` with the names of its `args`.
- `spec`: needs `models` and `verify`, and passes only when both results are `success`.

`scripts/spec-verify` takes names: a module or an instance runs its lines, and `-<name>` leaves out the lines of a
module or an instance. With no name it runs every line, as before, and it still compares each result it gets with its
line of `spec/expect.txt`. `--list` prints the chosen lines without checking them.

| job (`args`) | lines | seconds of the lines |
|---|---|---|
| `ApprovalAll` | 1 | 373 |
| `SlotsTwoBase Approval -ApprovalAll` | 12 | 235 + 125 = 360 |
| `MailLeadRead MailWorkerRead Handoff` | 8 | 291 + 74 = 365 |
| `Mail -MailLeadRead -MailWorkerRead Wake` | 17 | 274 + 70 = 344 |
| `Slots -SlotsTwoBase JobLife` | 17 | 198 + 66 = 264 |
| together | 55 | 1,706 |

The longest line, ApprovalAll (373 s), sets the floor; the other jobs are packed to stay under it. The modules keep
their lines together where they can, so a job's name says what it checks.

### Estimate

Each job adds about 30 to 45 s of set up to its lines (the start of the runner, checkout, the mise cache, the quint
version step, the quint cache). The longest verify job is about 373 + 45 s, so about 7 min; `models` is about 2 min and
runs beside them; `spec` adds a few seconds after them. The workflow takes about 7 to 8 min instead of 30 min 29 s,
when the runners start at once. The minutes used grow a little (six set ups instead of one), and they are free while
the repository is public.

### No line left out, none twice

`scripts/check-spec-jobs.sh` reads the `args:` lines of the matrix in `spec.yml`, lists the lines of each with
`scripts/spec-verify --list`, and fails when a line of `spec/expect.txt` is in no job, a line is in two jobs, or a
job names no line. `mise run lint-guide` runs it, so `mise run ci` and the `ci` check of every pull request do. A new
instance added to `spec/expect.txt` fails `ci` until a job names it. A module named whole (`Mail -MailLeadRead ...`)
takes its new instances without a change to the matrix.

### The result for the protection of main

The checks that the protection of main requires are `ci` (`ci.yml`) and `spec` (this workflow). `spec` runs with
`if: ${{ always() && !github.event.repository.private }}`:

- `always()` makes it run when a job it needs failed or was cancelled (without it, `spec` would be skipped, and a
  required check that is skipped counts as passed).
- It passes only when `needs.models.result` and `needs.verify.result` are both `success`; `failure`, `cancelled` and
  `skipped` fail it. The result of a matrix job in `needs` is that of the whole matrix: one failed job makes it
  `failure`.
- In a private repository it is skipped, like the jobs it needs (docs/decisions/20261201-stage-26-hosted-runners.md):
  no runner starts.

The verify jobs are named `verify <args>`; the protection of main does not require them one by one, so the matrix
can change without a change to the protection.

### Caches

- mise-action: the same `install_args` (`node java npm:@informalsystems/quint`) in `models` and in every verify job,
  so every job has the same key (the hash of `mise.toml` and of `install_args`) and restores one cache.
- `actions/cache` of `QUINT_HOME` (Apalache): only in the verify jobs, with the key
  `quint-<version>-<os>-<arch>`, which has no matrix value. Every verify job downloads the same Apalache when the
  cache misses, so the job that saves first saves what all of them need. `models` keeps no cache of `QUINT_HOME`: it
  never downloads Apalache, and a cache it saved under the same key first would hide Apalache from every later run.
  It downloads the evaluator (2.4 MB) with the job's token each time.

## Options not chosen

- One job per module (6 jobs): Mail alone is 565 s, so about 10 min, 3 min longer than the split above, for one job
  more.
- One job per instance (55 jobs): the longest is still ApprovalAll, so it is not faster, and 55 set ups use about
  30 min more runner time and more than the 20 jobs a free plan runs at once.
- A larger runner with more CPUs, running several checks at once: billed even for public repositories, and the
  longest check would still take its 373 s.
- A job that only prepares the caches before the matrix: it would add its own time to every run.

## Unverified

- The times above come from one run; runner speed varies. The split is checked only by the first run of the new
  workflow on a pull request.
- When every verify job misses the cache at once, each downloads Apalache and tries to save the same key; one save
  wins and the others are expected to print a warning, not fail.
- The quint version step still installs every tool of `mise.toml` (about 15 s, rust the most) through `mise exec`; not
  changed here.
