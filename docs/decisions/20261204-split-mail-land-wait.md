# Split MailLandWait into four parts that cover the same states

Date: 2026-12-04. PR: #65

## Context

`MailLandWait` (`spec/Mail.qnt`) is the slowest line of `spec/expect.txt`: in nine runs of the `spec` workflow on
GitHub that printed it (for example 47224262775, 47220250091, 47216557346, 47168290190) the line took 343 to 478 s,
always 8,935,335 states at depth 27. With the set up of its job, that is a job of up to about 10 minutes, and the
other jobs of the matrix have about 270 s of lines or less. On this Mac the line took 1,013 s.

docs/decisions/20261204-spec-split-heavy-instances.md split MailLeadRead and MailWorkerRead by the surface chosen at
`init`, and said in Unverified that MailLandWait has eight initial states, so the same split would work for it.

## Decision

### The instances

`MailLandWait` is replaced by four instances: `MailLandWaitTermRep`, `MailLandWaitTermNoRep`, `MailLandWaitSdkRep`
and `MailLandWaitSdkNoRep`. Each imports `Mail` with the same constants as the old instance `as L`, and has
`step = L::step` and `Bounded = L::Bounded`. Only `init` is narrowed, with `L::initLand`. The body of `Mail` does not
change.

Why the parts reach exactly the states of the old instance:

- `init` of `Mail` picks `t` (the recipient of each message) from `setOfMaps(M, R)`, `s` (the surface of each
  recipient) from `setOfMaps(R, Set("term", "sdk"))` and `k` (whether each message is a report, `rep`) from
  `setOfMaps(M, Set(false, true))` when `LAND = true`, then runs `initLand(t, k, s)`. With `R = Set("lead")` and
  `M = 1.to(2)`, `t` has one value (both messages to the lead), `s` has two and `k` has four: eight initial states.
- `initLand` is the only action that sets `surf` and `rep` to a new value. Both branches of `step` (`system` with
  `tick`, and `DeliverEnd`) and `by` keep `rcpt' = rcpt`, `rep' = rep` and `surf' = surf`. So every reachable state
  has the surface and the `rep` of the initial state it came from.
- A part fixes the surface (`term` or `sdk`) and `rep` of message 1 (`true` for `Rep`, `false` for `NoRep`), and
  picks `rep` of message 2 with `nondet` from `Set(false, true)`. The four parts together have the eight initial
  states, each once, with the same values as `init` gives. The reachable states are the disjoint union of the states
  reached from each part, because a state of one part has a surface or a `rep` of message 1 that no state of another
  part has.

A split by the surface alone (two parts, as for MailLeadRead) was measured first: Term 3,300,455 states in 409 s and
Sdk 5,634,880 states in 642 s on this Mac, so it was not short enough; `rep` of message 1 splits each again.

### Measurements on this Mac

`sh scripts/spec-verify <names>`, one run at a time. The Mac ran other work at the same time (load average 11 to 25 on 8
CPUs), so the seconds vary.

| line | seconds | states, depth |
|---|---|---|
| MailLandWait (before) | 1,013 | 8,935,335, 27 |
| MailLandWaitTermRep | 159 | 1,662,065, 24 |
| MailLandWaitTermNoRep | 131 | 1,638,390, 24 |
| MailLandWaitSdkRep | 314 | 2,826,884, 27 |
| MailLandWaitSdkNoRep | 295 | 2,807,996, 27 |
| the four parts together | 899 | 8,935,335 |

1,662,065 + 1,638,390 + 2,826,884 + 2,807,996 = 8,935,335, the count of the old instance: no state is lost or
counted twice. The depth of the old search (27) is the largest depth of the parts.

### The matrix

The CI seconds of a part are estimated as in the record of the first split: the max of the old line on CI (478 s)
times the share of its states.

| line | share | estimate (s) |
|---|---|---|
| MailLandWaitTermRep | 18.6 % | 89 |
| MailLandWaitTermNoRep | 18.3 % | 88 |
| MailLandWaitSdkRep | 31.6 % | 151 |
| MailLandWaitSdkNoRep | 31.4 % | 150 |

The job `MailLandWait` of `.github/workflows/spec.yml` becomes two jobs, each one Sdk part and one Term part:
`MailLandWaitSdkRep MailLandWaitTermNoRep` (about 239 s) and `MailLandWaitSdkNoRep MailLandWaitTermRep` (about
239 s). The `Mail -...` job leaves out the four new names instead of `MailLandWait`. `sh scripts/check-spec-jobs.sh`
passes: 18 jobs run the 123 lines, each once. With `models` and `spec`, a run has 20 jobs, the number a free plan
runs at once. SlotsTwoBase is now the only job with a line longer than 270 s; the comments of the workflow say so.

## Options not chosen

- Two parts by the surface only: the Sdk part took 642 s on this Mac and would be about 301 s on CI, more than the
  270 s of a job.
- Eight parts, one for each initial state: four parts already put each part near 150 s or less on CI, and more
  parts add the fixed cost of a `quint verify` run (about 20 s each) and more jobs or longer jobs.
- Each part in its own job (four jobs): a run would have 22 jobs, more than the 20 a free plan runs at once, so some
  would wait. Two jobs of two parts are each about 239 s.
- A constant in the body of `Mail` to choose the surface or `rep`: every Mail instance would have to give it, and
  later changes of `spec/Mail.qnt` would conflict more. The `import ... as L` instances need no change of the body.
- Smaller bounds (`K_WAIT`, `DEATHS`, `MISS`, `WAITS`): they check less, and changing a bound is a decision of its
  own.

## Unverified

- The CI seconds of the new lines are estimates from the state counts; the CI run of the pull request shows them.
  Reports of slower runs of the old line (up to about 800 s) were not checked here; if such runs happen, a job of two
  parts could take up to about 400 s of lines.
- The old line was measured on the model of this branch only once on this Mac; the parts were measured once each.
