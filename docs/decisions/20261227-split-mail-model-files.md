# Split the instances of the Mail model into two files of their own

Date: 2026-12-27. PR: #<n>

## Context

`quint verify` hands the checker one JSON text with every module of the file it reads, not only the instance it checks.
`spec/Mail.qnt` held the module `Mail` and 54 modules that import it, and each import copies the whole of `Mail` into
that text. It had grown to 261 MB. Past 256 MiB (268.4 MB) node runs out of memory now and then, so there was room for
one more instance at most, and a new action in `Mail` grows every copy.

## Decision

Three files:

- `spec/Mail.qnt`: the modules `Mail` (the behavior and the properties), `MailBase` (the inductive check) and
  `MailTrace` (the replay of `tests/spec_mail.rs`)
- `spec/MailWait.qnt`: 26 instances about messages, delivery, the waits and `bnt land`
- `spec/MailStop.qnt`: 26 instances about stops, deaths, stalls, alarms, the push cap and the usage limit

The two new files import `Mail` with `from "./Mail"`. No property, bound, constant, action or expected result changes.
In `spec/expect.txt` only the first column (the file) of the moved lines changes.

Why three files and not two: quint 0.34.0 loads every module of an imported file and flattens them all. A second file
that imports a `Mail.qnt` with half of the instances would carry these too and would be as large as before. So the file
with the module `Mail` must hold little else, and the instances need two files beside it.

A new instance goes to `MailWait.qnt` or `MailStop.qnt` by its subject, with a line in `spec/expect.txt`; never to
`Mail.qnt`, whose modules are in the input of all three files. `.github/workflows/spec.yml` needs no edit: one job names
each file whole and leaves out the lines that other jobs name.

`scripts/spec-changed` only typechecks a file with no `<file>Base` module, and a change to a model file also picks the
files that import it.

### Sizes

The bytes of the JSON text that `quint verify` puts in its request to the checker (quint 0.34.0, read inside the quint
process just before the request). The request holds this text as a string, so its quotes are escaped once more and the
request is about 18% larger; the 256 MiB limit is compared with the text, as before.

| instance | before | after | room to 256 MiB after | request before | request after |
|---|---|---|---|---|---|
| `MailBase` (`Mail.qnt`) | 261,134,981 | 17,095,029 | 251,340,427 | 308,504,375 | 20,183,161 |
| `MailLandAfter` (`MailWait.qnt`) | 261,023,630 | 140,200,986 | 128,234,470 | 308,367,128 | 165,415,112 |
| `MailPushCap` (`MailStop.qnt`) | 261,018,554 | 139,940,136 | 128,495,320 | 308,362,064 | 165,131,754 |

One instance is about 5 MB, so each new file has room for about 25 more at the size of `Mail` today.

### The matrix

Still 21 jobs. The seconds of the Mail lines before the split (run 51968080424 of the `spec` workflow, ubuntu-24.04),
added up for each new job:

| job | seconds of its lines before the split |
|---|---|
| `Mail` (`MailBase`), `MailLeadStop` | 748 |
| `MailStop`, the 13 lines named one by one | 842 |
| `MailStop`, the rest (11 lines) | 643 |
| `MailWait`, the rest (11 lines) | 718 |
| `MailLandAfter`, `MailLandPrBlocks`, `MailLandBlocksOnSync`, `ApprovalLandSkipsGate` | 329 |
| `MailSlowWait`, `MailUnlockBeforeReread`, `MailReadBeforePrint`, `ApprovalAllNoPr` | 302 |
| `SlotsTwoBase`, `ApprovalAllPrMerge` | 348 |

The job with the rest of the Mail lines had 1,460 s of lines and took 25 minutes. Most of the time of a small line is
the work of quint on the JSON text, so these lines should also get shorter with the split.

## Options not chosen

- Two files: the second would import the instances that stay beside `Mail`, and would not get smaller (above).
- `Mail` alone in a file, with `MailBase` and `MailTrace` in another: `tests/spec_mail.rs`, `spec/map.txt` and
  `scripts/spec-changed` find them in `spec/Mail.qnt`, and the two modules add only about 10 MB to each new file.
- One file for each instance: the smallest inputs, but 52 more files, and the comments that cover a group of instances
  would be copied or lost.
- More memory for node: it moves the limit but not the growth, and the runners and an 8 GiB Mac have little to spare.

## Unverified

- The seconds of the jobs after the split on GitHub: the first run of the PR shows them.
- The 256 MiB limit is the one seen before (node out of memory now and then near it); it was not measured again here.
