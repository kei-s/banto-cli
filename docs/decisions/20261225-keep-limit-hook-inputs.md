# Keep what the usage-limit hook inputs hold, without text

Date: 2026-12-25. PR: #<n>

## Context

Claude Code runs StopFailure when a turn ends on an API error, and Notification with a `quota_auto_resume_*` type when a
wait for a usage limit ends: it went on (`fired`), it waits for Enter because the computer slept through the reset
(`stale`), or it ended the wait (`disabled`). `bnt` kept only `error` of a StopFailure, in a mark that the next normal turn
removes, and did not run on the `quota_auto_resume_*` types. Whether `bnt` should tell the user when a usage limit ends
will be decided on 2027-01-22, and that needs to know what real inputs hold.

## Decision

- `bnt hook stop-failure` and `bnt hook notification` (for the three `quota_auto_resume_*` types, now in the matcher of
  the plugin's hooks.json) write one events row for the banto or a bound lead, worker or reviewer: `ev` `hook-input`
  (`names::HOOK_INPUT_EVENT`), the job (null for the banto) and the role address as actor. An agent with no role writes
  nothing.
- The data is made in one function (`hook::inputlog`), as an allowlist:
  - `hook`: the name of the `bnt` hook.
  - `fields`: the names of all top-level fields, sorted.
  - `values`: `hook_event_name`, `error`, `error_details`, `notification_type` and `permission_mode`, and every top-level
    field that is a number or a bool. A field that we do not know yet, such as a reset time, is then kept.
- A text value is kept only when it is one line, at most 64 characters, and has no `@`, `/` or `\`. The rule is there for
  `error_details`, which is free text (the documented example is `429 Too Many Requests`): it lets a status line through
  and stops a path, an address, a URL or a long body. It holds for the other four too, so that a wrong input cannot put
  long text there.
- Every other string, object or array leaves only its name: the paths (`transcript_path`, `cwd`, `scratchpad_dir`), the
  texts (`last_assistant_message`, `message`, `title`), the ids and the fields we do not know. They can hold personal
  data or what the agent worked on, and the ledger is no place for them.
- The row of a StopFailure is written in the same transaction as the mark of the failed turn, so it adds no wait for the
  lock. A `quota_auto_resume_*` notification writes only its row: it does not touch a mark, tell or wake anybody.
- Read the rows with
  `bnt events --json | jq -c 'select(.ev == "hook-input")'`. A name that is in `fields` and not in `values` was there,
  and its value was not kept. Nothing in `bnt` acts on the rows.
- An agent that was started before the install keeps the old matcher: restart it to get the `quota_auto_resume_*` rows.

## Options not chosen

- Keep the whole input: it holds paths and the words of the conversation.
- A denylist of the known paths and texts: a new field of Claude Code would go into the ledger until someone sees it.
- Tell the banto or remove the mark on `quota_auto_resume_fired` now: no real input was seen yet, and that is the
  decision these rows are for.

## Unverified

- No real StopFailure or `quota_auto_resume_*` input has been seen in this project. The fields and types are from
  https://code.claude.com/docs/en/hooks (read 2026-12-25).
- That Claude Code compares a matcher with several types joined by `|` is from the same page, not tried.
- Whether a reset time comes at all, and as a number: as a string it would leave only its name.
