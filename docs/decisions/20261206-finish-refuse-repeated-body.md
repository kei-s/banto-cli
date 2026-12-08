# Refuse a finish body that an earlier finish already sent

Date: 2026-12-06. PR: #101

## Context

`bnt land` and the guides tell the lead to run `cat notice.md | bnt finish hold`. When the job is reopened later and
closed with `cat notice.md | bnt finish done`, an old `notice.md` from the hold can go out again as the info of the
done. The banto then reads the old hold text as the result of the job. Nothing in `bnt` noticed that the body was not
new.

## Decision

- `bnt finish done|hold|wait` refuses a body that is the same as the body of an earlier finish of the same job. Exit 5
  (`Code::Guard`, an input that does not meet a guard and has a fix); the fix tells the lead to write a new body for
  this finish. Nothing is written: the check runs in a read transaction before step (1) of finish and before
  `finish_wait`.
- The check is one function, `lifecycle::refuse_repeated_body`, with the decision in the plain function
  `lifecycle::repeats_body`. It reads the earlier bodies from the info messages the lead posted to the banto in this
  job (`messages`, kind `info`). The head that done and hold put in front of the body (`<route> (<result>)` and a blank
  line, built by `close_head` in one place) is taken off before comparing. No new table or column.
- Bodies are compared after trimming whitespace at both ends. An empty body is never compared (finish with no stdin
  works as before).
- A rerun of finish while the job is closing, held or done is not checked: the first run was checked, and the rerun
  posts no new info from an earlier finish (`bnt finish ... again` with the same notice keeps working).
- `spec/JobLife.qnt` does not model the body of a finish, so it does not change.

## Options not chosen

- Mark the finish infos with a new column or event and compare only those: it needs a schema change for a check that
  the stored messages already allow.
- Warn and post anyway: the stale text would still reach the banto, which is the fault.
- Remove `notice.md` after `finish hold`: the file belongs to the lead's work and other steps read it; the fault is the
  repeated text, wherever it comes from.

## Unverified

- An info that the lead posted with `bnt post info` (not by finish) counts as an earlier body too. A finish with the same
  text is refused then; that text already reached the banto, so this is taken as intended, but no case was checked.
