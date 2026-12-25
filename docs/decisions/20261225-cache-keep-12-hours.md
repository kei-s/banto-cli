# A lead's wait stops returning for its prompt cache after 12 hours without a message

Date: 2026-12-25. PR: #<n>

## Context

This changes one value of `docs/decisions/20261209-lead-rewait-keep-cache.md`. A lead's background `bnt wait` or
`bnt land` returns every 55 minutes to keep the lead's prompt cache (it lives 1 hour) while its job is in use: the
newest message to or from the lead is recent enough (`wait::keeps_cache`). "Recent enough" borrowed `wait::LONG_MAX_S`
(24 h), which is the long limit of a wait and was not chosen for this.

Measured over about 8 days of records (2026-12-05 to 12-13), in weighted tokens (w: input 1, 1-hour cache write 2,
cache read 0.05, output 5):

- 271 waits for an answer: median 0.18 h, p90 6.53 h, 5 over 24 h.
- Those 5 came from one long absence. They used 135 returns and 1.92M w, and all 5 lost the cache in the end.

The estimated total cost of the answer waits by bound:

| bound | cost |
|---|---|
| 24 h | 9.27M w |
| 16 h | 8.78M w |
| 12 h | 8.64M w |
| 8 h | 9.48M w |

One avoided cache miss is worth about 8.7 returns, which is about 8 hours of returns (estimate).

## Decision

- `wait::CACHE_KEEP_MAX_S` (43,200 s, 12 hours) is the bound of `wait::keeps_cache`, and only of it. It is the cheapest
  bound in the table, about 0.63M w less than 24 h.
- `LONG_MAX_S` stays 24 hours: the long limit of every wait and the largest `--timeout` of `bnt land`. `CACHE_KEEP_S`
  stays 55 minutes.
- No agent waits longer: a message still ends the wait at once. Only the empty returns stop earlier.

## Options not chosen

- Lower `LONG_MAX_S` itself: it also bounds the waits of workers and reviewers and the `--timeout` of `bnt land`.
- 8 h: a night of 8 to 12 hours pays both the returns and the miss.
- 16 h: about 0.14M w more than 12 h in the same records.

## Unverified

- The bound is fitted to this one sample, with one long absence. In a period with many waits of 12 to 24 hours, 12 h can
  cost slightly more than 24 h.
- The costs by bound are estimates from the records, not measured with the new bound.
