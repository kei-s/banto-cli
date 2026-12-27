# Split the instances of the Wake model into two files of their own

Date: 2026-12-27. PR: #<n>

## Context

`spec/Wake.qnt` held the module `Wake` and 53 modules that import it. The JSON text that `quint verify` hands to the
checker had grown to 258.8 MB for it, near the 256 MiB (268.4 MB) where node runs out of memory now and then: room for
two more instances at most, and a new action in `Wake` grows every copy. The Mail model had the same problem.

## Decision

Three files, as for Mail (docs/decisions/20261227-split-mail-model-files.md says why three and not two):

- `spec/Wake.qnt`: the modules `Wake` (the behavior and the properties) and `WakeBase` (the inductive check)
- `spec/WakeAsk.qnt`: 26 instances about messages, the asks, the checks at Stop, the free slot, the usage limit and the
  SDK host's queue
- `spec/WakeHold.qnt`: 26 instances about the held PR, the alarms and failed turns, the backlog hold and the queue hold

The two new files import `Wake` with `from "./Wake"`. No property, bound, constant, action or expected result changes.
In `spec/expect.txt` only the first column (the file) of the moved lines changes. `spec/map.txt` still maps the code to
`spec/Wake.qnt`, where the behavior is.

A new instance goes to `WakeAsk.qnt` or `WakeHold.qnt` by its subject, with a line in `spec/expect.txt`; never to
`Wake.qnt`, whose modules are in the input of all three files.

### Sizes

The bytes of the JSON text, measured as for Mail (quint 0.34.0, read inside the quint process just before the request).

| instance | before | after | room to 256 MiB after |
|---|---|---|---|
| `WakeBase` (`Wake.qnt`) | 258,806,998 | 12,217,030 | 256,218,426 |
| `WakeFreeSlot` (`WakeAsk.qnt`) | 258,718,783 | 136,760,232 | 131,675,224 |
| `WakeQueueEndStartAny` (`WakeHold.qnt`) | 258,742,570 | 136,447,593 | 131,987,863 |

One instance is about 4.8 MB, so each new file has room for about 27 more at the size of `Wake` today.

### The matrix

Still 21 jobs, three of them for Wake. The seconds of the lines before the split (run 52012094272 of the `spec`
workflow, ubuntu-24.04), added up for each new job:

| job | lines | seconds before the split |
|---|---|---|
| `Wake` (`WakeBase` 101) and 17 lines named one by one | 18 | 922 |
| `WakeAsk`, the rest | 18 | 899 |
| `WakeHold`, the rest | 17 | 903 |

The 17 named lines, with their seconds:

- from `WakeAsk`: `WakeLimitedTick` 91, `WakeFreeSlot` 53, `WakeTickLimitMarkStays` 42, `WakeLimitMarkStays` 42,
  `WakeHostHoldStays` 42, `WakeTickWhileLimited` 41, `WakeWakeWhileLimited` 41, `WakeHostPassWhileLimited` 41
- from `WakeHold`: `WakeAlarm` 90, `WakeQueueEnd` 58, `WakeAlarmNoMark` 42, `WakeAlarmNoTick` 42, `WakeFailNoTime` 41,
  `WakeFailDropStanding` 40, `WakeQueueEndNoWake` 39, `WakeQueueEndStartAny` 39, `WakeQueueEndNoMark` 37

This run is used because its three Wake jobs ran at about the same speed. In the later run 52015272746 the machine of
one job was about half as slow again (its small lines took about 61 s, those of another job 40 s). The number of lines
is balanced too, since most of the time of a small line is the work of quint on the JSON text, which the split makes
shorter. A new line of `WakeAsk` or `WakeHold` goes to the job that names its file whole, with no edit of the workflow.

### The rule of scripts/spec-changed

An instance that only moves to another file picks no line of `spec/expect.txt`: the text of its module is the same apart
from the ` from "./<model>"` of its import, and its result is the same. An instance whose text or result changes with
the move still picks its line. Without the rule, this move picks all 52 lines for the local check, far over 20 minutes,
though the model did not change and GitHub runs every line.

## Options not chosen

- The options of the Mail split (two files, `WakeBase` in a file of its own, one file for each instance, more memory for
  node): the same reasons hold.
- All the long lines in the job of `WakeBase`: its seconds would be the same, but the two other jobs would have more of
  the lines, and the time left after the split goes mostly with their number and their states.
- A flag for `scripts/spec-changed` that says "this is a move": someone would have to remember it, and it would also
  hide a real change made with the move.

## Unverified

- The seconds of the jobs after the split on GitHub: the first run of the PR shows them.
- The 256 MiB limit was not measured again here.
