# A name head of its own for the terminals of a job

Date: 2026-12-01. PR: none (stage 23 of the staged build, committed to main)

## Context

`bnt` runs next to another orchestrator on the same hc server (stage 22). Both name their terminals from a short
name: a lead was `<short>`, a worker `<short>-<task>` and a reviewer `<short>-<task>-reviewer`, and the other
orchestrator uses the same forms. Stage 22 made the stray cleanup, `finish` and `cleanup` stop a terminal only when it
has the job's `banto.job` label. Three places still found a terminal by its name alone:

- delivery (`hc send` to the terminal name of the ledger),
- the "already awake" check of `bnt worker` and `bnt reviewer` (`hc get` of the name),
- `bnt start` (refused when hc has a live terminal of the short), `bnt reopen` (live or not) and the count of live
  awaiting-final leads.

When the other orchestrator had a live terminal with the same name, `bnt` could type into it, take it for its own
worker and not launch one, or refuse a start.

## Decision

- Every terminal `bnt` starts for a job gets the head `names::TERM_PREFIX` (`bnt-`): the lead is `bnt-<short>`, a
  worker `bnt-<short>-<task>`, a reviewer `bnt-<short>-<task>-reviewer`. One function builds them,
  `context::JobTerm::name`; `start`, `worker`, `reviewer`, `reopen`, the lead lookups of `worker` and `reviewer` and
  `dev bind` all use it. The banto's terminal is not named from a job and keeps its name (an SDK banto stays
  `banto-sdk-<secs>`).
- A name is looked up the way it was before: the newest terms row of the role in the job
  (`context::job_term`), else the new name. No `hc get` is added, so no delivery or wait takes longer
  (`scripts/latency`, 20 runs each: the medians of L1, L2 and L4 moved by less than 2%).
- Old rows are not rewritten. A job opened before this change has bare names in terms; those rows are read as they
  are, so a live lead or worker under its old name is still found (live, already awake, delivery), and a gone one is
  relaunched under the same old name. New tasks of such a job, and every new job, get the new names. Once the jobs that
  were open at the update are closed, no bare name is left.
- The limit of a terminal name (`workers::TERM_MAX`) counts without the head, so the same task names pass.
- The Herdr app tab names stay those of the short (`tbbanto-<short>-<secs>`, renamed `<short>`; the workers tab is
  renamed `<short>-workers`).
- The label check of stage 22 stays: a name is no proof that a terminal is `bnt`'s, so stopping a terminal still needs
  the job's label.

The name space: the other orchestrator may use any name that does not start with `bnt-`. A terminal that the user
names `bnt-…` by hand is in `bnt`'s space and can still be taken for a lead or a worker of the same short.

## Options not chosen

- Check the `banto.job` label before every delivery and "already awake": one more `hc get` per delivery and launch,
  against "Do not add waiting", and it still leaves `bnt start` refusing a short the other orchestrator uses.
- Rename the open jobs' rows in a ledger migration: the live terminals keep their hc names, so the rows would point to
  terminals that do not exist until the job relaunches them; renaming a live hc terminal is not something `bnt` does.
- Give reopen the new name even for an old job: the live check must read the old name anyway, and the worker and
  reviewer lookups would need two names (the one to check and the one to launch). Keeping the ledger's name is one
  rule for every role.
- A head made from `names::BIN` at run time: the head is part of stored values (terms names), so it is a constant of
  its own that a rename of the binary does not change.

## Unverified

- Whether the real hc allows two live terminals of the same name, and what it does on `hc run --name` of a name that
  is live (stage 22 could not check it either). With the head, `bnt` and the other orchestrator no longer ask for the
  same names, except for the open jobs of the update above.
- Jobs open at the update were not tried on a real machine; the tests seed a bare lead row and reopen it.
