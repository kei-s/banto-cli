# Split MailLeadRead, MailWorkerRead and ApprovalAll into parts that cover the same states

Date: 2026-12-04. PR: #53

## Context

docs/decisions/20261203-spec-matrix-6min.md split the verify matrix of `.github/workflows/spec.yml` into ten jobs. It
said the three heaviest lines could not be split further without smaller bounds or smaller instances, and it planned
258 s for the job `Mail -MailLeadRead -MailWorkerRead -MailLeadWait -MailSlowWait -MailWorkerWait -MailBase
-MailBgWaitFound`.

Three later runs of the `spec` workflow on GitHub (`gh run view <id> --log`; `scripts/spec-verify` prints
`<module> <instance> <result> <seconds>s` for each line): A = 47136917803, B = 47130449824, C = 47133552714.

| line | A | B | C | max |
|---|---|---|---|---|
| Mail MailLeadRead | 316 | 321 | 421 | 421 |
| Mail MailWorkerRead | 227 | 306 | 396 | 396 |
| Approval ApprovalAll | 304 | 512 | 511 | 512 |
| Mail MailLandWait (new) | 485 | 614 | 355 | 614 |
| Mail MailLeadStop (new) | 56 | 70 | 48 | 70 |
| Mail MailLandBlocksOnSync (new) | 47 | 57 | 39 | 57 |
| each of the other 22 small lines of Mail | 22 to 26 | 27 to 30 | 18 to 20 | 27 to 30 |
| Slots SlotsTwoBase | 296 | 275 | 247 | 296 |

The `Mail -...` job took 1,128, 1,377 and 878 s of lines. It grew because new lines came into it (MailLandWait alone
is 355 to 614 s, with MailLeadStop and MailLandBlocksOnSync) and because each small Mail line now takes about 20 to
28 s, not 13 s: the Mail model is larger, and the fixed cost of each `quint verify` run grew with it. The other jobs
also grew past 270 s (for example `SlotsTwoBase ApprovalBase ApprovalTodayHeadByAnswerTime`: 311 to 355 s).

## Decision

### The instances

Each heavy instance becomes several instances whose reachable states together are exactly the states of the old
instance. No property, bound, broken variant or module body meaning changes; `Bounded` is checked in every part.

- `MailLeadRead` -> `MailLeadReadTerm` and `MailLeadReadSdk`; `MailWorkerRead` -> `MailWorkerReadTerm` and
  `MailWorkerReadSdk`. With one recipient and no land, `init` of `spec/Mail.qnt` has exactly two initial states: the
  recipient's surface (`surf`) is `term` or `sdk` (`rcpt` has one value, `rep` is all false). `step` (and `by`) keep
  `surf' = surf`; only `initLand` sets it. So every reachable state has the surface of its initial state, and the
  reachable states are the disjoint union of those from `term` and those from `sdk`. Each part imports `Mail` with the
  same constants `as L` and sets `init = L::initWith(<every message to the recipient>, <the surface>)`,
  `step = L::step`, `Bounded = L::Bounded`. `initWith` gives the same values as `init` with that choice. The body of
  `Mail` does not change.
- `ApprovalAll` -> `ApprovalAllNoPr`, `ApprovalAllPrNone`, `ApprovalAllPrPr` and `ApprovalAllPrMerge`. `init` of
  `spec/Approval.qnt` has one state, so the split is by a choice of `step`: the `--approve` values (`kinds`) an
  answer carries. `kinds` is set only in `AnswerWith` for answer `n + 1`, and `n` only grows, so the kinds of a posted
  answer never change. The body gets one parameter: `Answer` becomes `AnswerPlan(plan)`, where `plan` gives the values
  answer `a` may carry, and `step` becomes `stepPlan(plan)`; `Answer` and `step` are these with `GRANTS` for every
  answer, so every other instance is as before. The parts: answer 1 carries no grant or merge (any value for answer
  2); answer 1 carries pr and answer 2 none, pr or merge. Every path of the old instance chooses one value for answer
  1 and one for answer 2, so it is a path of exactly one part, up to the point where it posts the answers (the
  states before answer 1, and before answer 2 for the three parts that start with pr, are in more than one part). A
  path of a part is a path of the old instance, since the plans only take values out of `GRANTS`.

The search confirms the partitions (distinct states; the old counts are those of the CI runs above):

| old line, states | new lines, states | check |
|---|---|---|
| MailLeadRead, 8,477,758 | Term 2,732,201 + Sdk 5,745,557 | = 8,477,758 |
| MailWorkerRead, 6,023,313 | Term 2,003,779 + Sdk 4,019,534 | = 6,023,313 |
| ApprovalAll, 5,907,496 | NoPr 1,310,672 + PrNone 879,996 + PrPr 947,220 + PrMerge 2,809,028 = 5,946,916 | the 39,420 more are the states shared by the parts (before the answers are posted) |

A first try split ApprovalAll by answer 1 only (none, pr, merge: 430,140 + 4,596,908 + 880,616 = 5,907,664, 168
states shared); the pr part was too large, so it is split again by answer 2.

### Measurements on this Mac

`sh scripts/spec-verify <instance>`, one line at a time. The Mac ran other work at the same time (load average 13 to
50 on 8 CPUs), so these seconds vary a lot and are not the base of the CI estimate.

| line | seconds | states, depth |
|---|---|---|
| MailLeadRead (before) | 527 | 8,477,758, 33 |
| MailLeadReadTerm | 187 | 2,732,201, 29 |
| MailLeadReadSdk | 477 | 5,745,557, 33 |
| MailWorkerRead (before) | 806 | 6,023,313, 33 |
| MailWorkerReadTerm | 163 | 2,003,779, 29 |
| MailWorkerReadSdk | 324 | 4,019,534, 33 |
| ApprovalAll (before) | 625 | 5,907,496, 20 |
| ApprovalAllNoPr | 265 | 1,310,672, 18 |
| ApprovalAllPrNone | 63 | 879,996, 16 |
| ApprovalAllPrPr | 99 | 947,220, 17 |
| ApprovalAllPrMerge | 365 | 2,809,028, 20 |

After main was merged in (it added the constant `TELL_NO_MARK` to `Mail`; the parts give it `false`, as the other
instances), the four Mail parts were run again: the same states and depths as above (Term 196 s, Sdk 358 s for the
lead; Term 79 s, Sdk 132 s for the worker), so the sums still match MailLeadRead and MailWorkerRead. The old lines were not run on the merged model; the
partition argument above still holds there (`init` with one recipient and no land has the two `surf` choices, and
every branch of `step` keeps `surf' = surf`).

### The CI estimate

The ratio of local to CI seconds of an old line is not stable here (527 s local against 316 to 421 s on CI for
MailLeadRead; 806 s against 227 to 396 s for MailWorkerRead), so the estimate scales the CI maximum of the old line by
the share of its states: `max of old line * states of the part / states of the old line`.

| line | estimate (s) | under 270 s |
|---|---|---|
| MailLeadReadTerm | 136 | yes |
| MailLeadReadSdk | 285 (214 and 218 in runs A and B) | no in the slowest run; yes in the other two |
| MailWorkerReadTerm | 132 | yes |
| MailWorkerReadSdk | 264 | yes |
| ApprovalAllNoPr | 114 | yes |
| ApprovalAllPrNone | 76 | yes |
| ApprovalAllPrPr | 82 | yes |
| ApprovalAllPrMerge | 243 | yes |

### The matrix

Sixteen jobs instead of ten, packed with the max seconds of each line (the table above for the new lines, the max of
runs A, B and C for the others). `sh scripts/check-spec-jobs.sh` passes: 16 jobs run the 116 lines, each once. Each
module is still named whole by one job, so a new line goes there.

| job (`args`) | lines | seconds (sum of max) |
|---|---|---|
| `MailLandWait` | 1 | 614 |
| `SlotsTwoBase` | 1 | 296 |
| `MailLeadReadSdk` | 1 | 285 |
| `MailWorkerReadSdk` | 1 | 264 |
| `MailLeadReadTerm MailWorkerReadTerm` | 2 | 268 |
| `ApprovalAllPrMerge MailReadBeforePrint` | 2 | 271 |
| `MailSlowWait ApprovalAllNoPr MailUnlockBeforeReread` | 3 | 267 |
| `SlotsBase ApprovalQuestions JobLife` | 9 | 253 |
| `MailLeadWait ApprovalAllPrPr ApprovalAllPrNone` | 3 | 245 |
| `MailWorkerWait MailLeadStop MailLandBlocksOnSync MailBase` | 4 | 243 |
| `Approval -ApprovalAllNoPr -ApprovalAllPrNone -ApprovalAllPrPr -ApprovalAllPrMerge -ApprovalQuestions -ApprovalBase` | 18 | 267 |
| `Wake` | 21 | 263 |
| `Handoff ApprovalBase` | 14 | 255 |
| `Slots -SlotsTwoBase -SlotsBase MailBgWaitFound MailStalls` | 16 | 265 |
| ten small Mail lines, named | 10 | 273 |
| `Mail -<the 25 Mail lines named in other jobs>` | 10 | 276 |
| together | 116 | 4,605 |

With `models` and `spec`, a run has 18 jobs, under the 20 jobs a free plan runs at once.

### After the second merge of main

Main added `LandPr` with the constants `LAND_AFTER` and `LAND_PR_BLOCKS` to `Mail`, `LandEnable` with
`LAND_SKIPS_GATE` to `Approval`, and the lines MailLandAfter, MailLandPrBlocks and ApprovalLandSkipsGate. The parts
give the new constants `false`, as main's other instances do, and `stepPlan` has `LandEnable`, so `step` is still
`stepPlan` with `GRANTS` for every answer. `LandPr` keeps `surf' = surf` (it changes only `lsync`), so the Mail
partition still holds. The eight parts were run again on this Mac: the same states and depths as above.

The three new lines took 43, 42 and 11 s in one CI run of main (47177801963), where MailLandBlocksOnSync took 39 s of
its max 57 s; scaled the same way, about 63, 62 and 16 s. The `Mail -...` job (276 s, and MailTellNoMark of the first
merge) and the `Approval -...` job (267 s) have no room for them, so they get a job of their own, `MailLandAfter
MailLandPrBlocks ApprovalLandSkipsGate` (about 141 s), and the two jobs leave them out. Seventeen jobs run the 120
lines; with `models` and `spec`, a run has 19 jobs.

## Options not chosen

- Smaller bounds (for example `K_MAIL` below 29 for MailLeadRead): a smaller K that still passes proves more, and it
  cuts only the states where message 1 waited longer than the new K, a small share. Finding the smallest K takes
  several runs of 5 to 10 minutes each, and a K that is too small fails; lowering `MISS`, `WAITS`, `HEADS` or `NANS`
  instead checks less and is not allowed.
- A constant in the module body for the split (for example `SURFS` for Mail): every instance must give every constant,
  so it changes the import of all 35 Mail instances; later PRs on `spec/Mail.qnt` conflict often. The `import ... as L`
  instances need no change of the Mail body.
- More heap for TLC (`JVM_ARGS`) or more jobs only: the runners have 4 CPUs, and the search already has 4 workers. It
  was not measured; it does not make the longest line shorter in a known way.
- Splitting MailLeadReadSdk again: no other choice of `init` is left, and no value of `step` is kept for the rest of a
  path the way the kinds of an answer are, so a further split would make parts that share most of their states.

## Unverified

- The CI seconds of the new lines are estimates from the state counts; the CI run of the pull request shows them.
  MailLeadReadSdk may go over 270 s on a slow runner (285 s by the slowest run).
- MailLandWait (355 to 614 s) and SlotsTwoBase (247 to 296 s) are longer than 270 s alone and are not split here, so
  the workflow still takes about 11.5 minutes in a slow run. MailLandWait has eight initial states (the surface and
  whether each message is a report, `rep`), so the same split would work for it.
- The 22 small Mail lines are counted with the max of three runs (27 to 30 s); runs A and C were faster.
