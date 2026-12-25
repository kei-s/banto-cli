Superseded by 20261225-cache-keep-12-hours.md (only the 24 h after which the returns stop; the rest stays)

# A lead's background wait returns every 55 minutes to keep its prompt cache

Date: 2026-12-09. PR: #153

## Context

This builds on `docs/decisions/20261203-wait-background-form.md`: a lead's background `bnt wait` without `--worker`
and `bnt land --timeout 1800` got the long limit (`wait::LONG_MAX_S`, 86,400 s) and did not return while nothing came.

The lead's prompt cache lives 1 hour (the Claude Code default). A turn within the hour reads the cache and keeps it;
a turn after it writes the whole context again. In the week 2026-12-02..12-09 the lead had 41 cache misses after waits
of over 60 minutes (5.90M weighted tokens). What woke it: a message 32 (mostly the banto's answer after a final or a
question, while the lead had ended the turn), `bnt wait` 6, `bnt land` 1, typed by hand 2. The median wait was 137
minutes; 24 were under 3 hours and 7 over 8 hours.

While the lead waited for the banto (awaiting-final, waiting, or the answer to a question), `bnt next`,
`bnt post final`, `bnt post question`, `bnt finish wait` and `bnt help finish` told it to end the turn, so the answer
woke it after the cache had expired.

## Decision

- `wait::CACHE_KEEP_S` (3300 s, 55 minutes) is the limit of a lead's background wait without `--worker` and of
  `bnt land --timeout 1800` (both through `wait::limit`), while the job is in use. Workers and reviewers keep
  `LONG_MAX_S`: their waits over an hour were rare (2 misses in the week).
- In use (`wait::keeps_cache`, one plain function of the newest message time and now): a message to or from the lead in
  the job came less than `LONG_MAX_S` (24 h) ago. Otherwise nobody is coming back soon, and the wait falls back to the
  long limit, so a forgotten session is not woken every 55 minutes for ever.
- When the cache limit runs out with nothing, `wait::cache_return` writes the output: a `Not yet: ` line that says the
  wait returned to keep the prompt cache, and a `Next:` with the same command in the background form (`wait` with the
  same arguments, or `land`). A lead's `bnt wait` leaves out the phase and next of `bnt next` on this return (nothing
  came, so they did not change), which keeps the wake short.
- While the lead waits for the banto (awaiting-final, waiting), the step is `wait::bg_step("--message")` instead of
  "end the turn": `bnt next`, `bnt post final` (new and rerun), `bnt finish wait` and `bnt help finish`. The wait
  returns on the banto's answer or request, and while it waits for messages delivery does not send the message signal,
  so the lead is not woken twice.
- After `bnt post question` the step is `wait::bg_step("")` instead of "end the turn": the lead waits for the answer, and
  questions also come while workers run, so the wait without a target returns on the answer and on the workers. After
  the other kinds (info and so on) the lead goes on, so the turn may still end. One function (`message::lead_post_step`)
  decides the step by kind. The lead's Stop hook (`hook::idle_without_wait`) reminds a lead whose wait was killed
  to run this same step; it does not fight it.

### Guide changes

- `share/docs/lead.md`: the land line says the background form returns with `Not yet: ` after 55 minutes of nothing while
  the job had a message in the last day, and that the lead runs the `Next:` at once; only without messages for a day
  does it not return while nothing comes.
- `share/docs/lead-finish.md`: one line under Waiting: while waiting for the banto, run the background `wait --message`
  instead of ending the turn, and run it again after a cache return.
- `share/docs/lead.md`: one line: after `bnt post question` (and the final), run the background wait its `Next:` gives
  instead of ending the turn, and run it again after a cache return.
- Why not a command, a hook or a check: the outputs already give the step (`bnt next`, the `Not yet:` return). The guide
  lines only keep the guide from contradicting those outputs ("It does not return while nothing comes" was no longer
  true), and tell the lead why an empty return is not an error.

## Options not chosen

- Keep ending the turn and let the delivery wake the lead: that is the miss this record removes.
- A shorter limit (for example 30 minutes): twice the wakes for no more hits; 55 minutes leaves 5 minutes for the turn
  that runs the wait again.
- Re-wake for ever (no 24 h fall-back): a session nobody comes back to would cost a wake every 55 minutes.
- The same limit for workers and reviewers: their long waits were rare, so the wakes would cost more than they save.
- An env override of the limit for an e2e of the empty return: no test hook shortens the limit today, and the brief
  asks for the smallest change.

## Unverified

- The wake cost per return is an assumption: about 0.05 x context + 2,000 weighted tokens (172 wakes a week, 0.94M w).
- The saving (about -11.4M weighted tokens a week for the lead) is to be measured one week after install.
- The empty return at 3300 s is tested through `wait::limit` and `wait::keeps_cache`, not by a `bnt wait` or
  `bnt land` that runs 55 minutes (no test hook shortens the limit).
- That the lead runs the wait again after a cache return instead of ending the turn (only the lines it reads changed).
