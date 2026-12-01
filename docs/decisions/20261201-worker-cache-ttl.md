# Workers keep the prompt cache for 1 hour

Date: 2026-12-01. PR: (this PR)

## Context

Workers and reviewers started with `CLAUDE_CODE_PROMPT_CACHE_TTL=5m`. The reason was "workers and reviewers work
without pauses", and a 1-hour cache write costs more than a 5-minute one.

How the prompt cache works (Anthropic "Prompt caching"):

- The default TTL is 5 minutes. Each use of the cache refreshes it. A 1-hour TTL is an option.
- A 5-minute write costs 1.25 times the input price, a 1-hour write 2 times, a read 0.1 times.
- Claude Code chooses the TTL with `CLAUDE_CODE_PROMPT_CACHE_TTL` (`5m` or `1h`).

A worker runs VERIFY in a foreground `bnt slot`. No API call happens while it waits, so the 5-minute cache is not
refreshed, and the next turn writes the whole prefix again.

We measured one week (2026-11-24 to 2026-12-01) of worker conversations of a sister tool with the same design. Costs
are in weighted tokens (w): input 1, 5-minute write 1.25, 1-hour write 2.0, read 0.05 (as measured), output 5.

- 85 cache misses came from VERIFY waits: 26.78M w. The median gap was 7.8 minutes, the longest 12.8 minutes.
- 80 more misses came from other waits: 14 waited for messages or hooks, the rest were the worker's own `until` or
  `while` loops.
- 59% of the worker's cache writes (M/T = 0.593) were read again after a gap of 5 to 60 minutes. 1 hour costs less
  than 5 minutes when this ratio is above 0.385, so 1 hour wins.
- Estimate: writes at 2.0 instead of 1.25 cost +20.51M w more per week, and the misses after 5 to 60 minutes become
  reads: -47.76M w. The net is about -27.24M w per week.

The old reason holds less for workers: they wait for VERIFY and for answers from the lead. Reviewers do not run
VERIFY, so it may still hold for them.

## Decision

- Workers start with `CLAUDE_CODE_PROMPT_CACHE_TTL=1h`.
- Reviewers stay at `CLAUDE_CODE_PROMPT_CACHE_TTL=5m` until they are measured.
- A lead and a banto get no TTL variable (unchanged).
- Workers and reviewers still move the dynamic sections out of the system prompt
  (`--exclude-dynamic-system-prompt-sections`); only the TTL changes.
- In `src/agent/claude/mod.rs`, `prompt_cache_ttl` gives the TTL of each role and `excludes_dynamic_sections` decides
  the dynamic sections, so each choice is made in one place.

## Options not chosen

- Keep 5 minutes and split VERIFY into waits shorter than 4.5 minutes, so that each wait refreshes the cache. It adds
  steps for the worker, and if it were done together with 1 hour, 1 hour would become a loss.
- 1 hour for reviewers too. Their waits are not measured.

## Unverified

- The numbers come from the sister tool, not from banto-cli itself.
- With an API key, the 1-hour writes are billed at 2 times the input price.
- How the cache is counted outside the subscription usage limit is not confirmed.
- To be checked with `bnt-stats --cache` after the release.

Sources:

- Anthropic, "Prompt caching": https://platform.claude.com/docs/en/build-with-claude/prompt-caching
- Claude Code, "Prompt caching": https://code.claude.com/docs/en/prompt-caching
- Claude Code, "Environment variables": https://code.claude.com/docs/en/env-vars
