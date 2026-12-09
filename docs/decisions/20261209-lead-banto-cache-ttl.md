# Leads and the banto keep the prompt cache for 1 hour, set by bnt

Date: 2026-12-09. PR: #138

## Context

`docs/decisions/20261201-worker-cache-ttl.md` gave workers `CLAUDE_CODE_PROMPT_CACHE_TTL=1h` and reviewers `5m`, and
left a lead and the banto without the variable. That decision said to check it with `bnt-stats --cache` after the
release.

We measured one week (2026-12-02 to 2026-12-09) of banto-cli's own conversations with `bnt-stats --cache`. Real data
starts at 2026-12-05 22:46, so about 3.05 days were scaled to a week. The method and the weights are the same as in the
20261201 record: input 1, 5-minute write 1.25, 1-hour write 2.0, read 0.05, output 5 (w = weighted tokens). M/T5 is the
share of cache writes read again after a gap of 5 to 60 minutes; 1 hour costs less than 5 minutes when M/T5 is above
0.75 / 1.95 = 0.385.

- Leads and the banto already write the cache 100% as 1 hour without the variable
  (`usage.cache_creation.ephemeral_1h_input_tokens`; 5-minute tokens are 0). The 1 hour comes from Claude Code's
  default, not from bnt.
- lead: M/T5 0.525. 1 hour saves about 11.55M w per week compared with 5 minutes. 99 of the 137 gaps of 5 to 60
  minutes are background `bnt land` and `bnt wait` (the median `bnt land` is 16.3 minutes).
- banto: M/T5 0.783. 1 hour saves about 18.19M w per week. The gaps come from messages (final, question) and the
  user's answers.
- worker: M/T5 0.500. 1 hour saves about 11.27M w per week, so the 20261201 decision holds with banto-cli's own data
  (the sister tool had 0.593).
- reviewer: no gap of 5 minutes or more (the longest is 1.8 minutes), M/T5 0. 1 hour would cost about +1.49M w per
  week.
- Misses after more than 60 minutes (lead 41, 5.90M w; banto 11, 2.09M w) are not saved by any TTL.

The measured savings of leads and the banto depend on a default that bnt does not control. If Claude Code changes it,
the cost goes up without any change in bnt.

## Decision

- `prompt_cache_ttl` in `src/agent/claude/mod.rs` gives `CLAUDE_CODE_PROMPT_CACHE_TTL=1h` to the banto, a lead and a
  worker, `5m` to a reviewer, and nothing to the ui (it starts no claude). The match lists every role.
- Every way bnt starts a lead's or the banto's claude passes it: role terminals (`role_env`, which a lead in an SDK
  host also gets through `hc_run_head`), the terminal banto (`bnt banto start`), and the banto's SDK host
  (`host_env`).
- As for workers, bnt's value is set even when the caller has the variable; no new option.
- `docs/decisions/20261201-worker-cache-ttl.md` still holds for workers and reviewers; this record only replaces its
  line "A lead and a banto get no TTL variable".

## Options not chosen

- Keep relying on Claude Code's default for leads and the banto. It gives the same result today, but a change of the
  default would silently cost about 29.7M w per week (lead and banto together).
- 1 hour for reviewers. They have no gap of 5 minutes or more, so it would only cost more (+1.49M w per week).
- Wake a lead every 55 minutes to keep the cache warm through long waits. An untested estimate says about -11.4M w per
  week for leads, but it adds API calls and a new wait; not part of this change.

## Unverified

- Why Claude Code chooses 1 hour for leads and the banto by default, and whether it does the same with an API key.
- The 55-minute wake estimate above.
- The sister tool's figures in the 20261201 record do not exactly match its own 0.385 formula: 0.75 * T = 20.51M w
  with M/T = 0.593 implies 1.95 * M = about 31.6M w, not the 47.76M w it gives.
- The week was scaled from about 3.05 days of data.

Sources:

- Anthropic, "Prompt caching": https://platform.claude.com/docs/en/build-with-claude/prompt-caching
- Claude Code, "Environment variables": https://code.claude.com/docs/en/env-vars
