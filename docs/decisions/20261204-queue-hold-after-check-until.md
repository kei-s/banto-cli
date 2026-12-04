# queue hold checks after: names, says whether a hold is in effect, and reads until:

Date: 2026-12-04. PR: #TBD

## Context

`bnt queue add --after` checks each name (`resolve_after`): a name that matches nothing, or the titles of two or more
items, is refused, and a title of one item is stored as its `q<ID>`. `bnt queue hold <ID> --reason 'after:…'` stored
the reason as written, so a typo kept the item held for ever (list showed "after names not found" only when someone
looked). `bnt queue list --json` gave `held` but not whether next and the watcher still skip the item, so a reader had
to repeat the after: rule. There was no way to hold an item until a time.

## Decision

- The reason of `queue hold` is parsed once at the command into `HoldSpec` (`after: Option<AfterSpec>`,
  `until: Option<Until>`, `other`). Its after: names go through `resolve_after`, the same function as
  `queue add --after` (exit 2 and nothing written for a name that matches none or two or more; a title of exactly one
  item is stored as `q<ID>`). An after: list ending with `,` and an until: time that cannot be read are exit 2 too. An
  ordinary reason is stored as before.
- `until:<YYYY-MM-DD>` (00:00) or `until:<YYYY-MM-DDTHH:MM>` in local time (TZ), read by `timefmt::parse_local`. The
  hold counts as none at or after that time. It may stand alone or with after: in either order
  (`after:q3 until:2026-12-05T09:00 text`); both must be met. Text after `／` still keeps the hold, as before.
- `HoldCheck` (was `AfterCheck`) checks both conditions; `hold_effective` is the one rule used by next, the watcher,
  list and now `queue list --json`, which gains `hold_effective` per item (the other keys are unchanged).
- The release event stays `queue-after-released` (once per item) and gains `until` (epoch ms or null); `after` is
  `[]` for an until: hold.

## Options not chosen

- Checking the names when the hold is read (list, next): the typo would still be stored; the boundary is the command.
- A separate `--until` option of `queue hold`: a second place for the same condition; the reason already carries
  after:.
- Epoch ms or relative times (`until:+2h`) for until:: epoch ms is hard to write by hand, and a relative time needs the
  clock at write time to be stored as an absolute one anyway.

## Unverified

- A local time in a daylight saving gap or overlap is read with the offset rule of `local_midnight_ms`; not tested.
- The watcher wakes for an until: hold only at its next read after the time; no extra timer was added.
