# Brief template (the lead writes it in jobs/<job>/briefs/<task>.md)

```
GOAL: <what becomes possible, 1-2 lines>
SCOPE: Paths: <globs you may touch,…> (you may add text from the 2nd line)
ACCEPTANCE:
- <a condition to meet, in a form that can be checked>
VERIFY: <check command (one line. The lead runs the same command again. If the project has an "entry point for tests related to the change", use it. The test entry point in the project's CLAUDE.md, AGENTS.md or README, e.g. `npm test`, `cargo test`, `make check`)>
NONZERO: failure | artifact (optional. artifact if a nonzero VERIFY is the result of what it found. failure if omitted)
SETUP: <the command to run first in the worktree (e.g. `npm ci`, `mise install`). none if nothing>
FORBIDDEN: Paths: <globs you must not touch,…> (leave the line empty if none. What paths cannot express goes in text from the 2nd line)
NOTES: <background, reference files, what is decided. The lead summarizes the project's goals, conventions and related pitfalls>
REVIEW: yes | no (yes only when you want eyes on it, such as auth, data or concurrency)
MODEL: <sonnet|opus|…> (optional. If omitted, the default in the user's config; the `Default models: ` line of `~/.local/share/banto/bin/bnt doctor`)
WAVE: <wave number, an integer 1 or more> (optional. No WAVE: is wave 0)
```

- The place is `~/.local/state/banto/jobs/<job>/briefs/<task>.md` (task is lowercase letters, digits and -). `~/.local/share/banto/bin/bnt worker <task>` reads it and copies VERIFY, SETUP, REVIEW and WAVE to the ledger (SCOPE to allow). bnt worker refuses a format violation with a fix
- Write VERIFY, SETUP, MODEL and WAVE on one line
- The first line of SCOPE and FORBIDDEN is `Paths: <glob,…>` (relative to the repository root. Separate with `,` (the old `、` is read too). The colon may be half-width or full-width). Text goes from the 2nd line or in NOTES. Globs are `**` (includes `/`), `*` (does not include `/`) and `?` (one character); ending in `/` means everything under it; with no glob characters, that path or anything under it. Words such as `~/…` and `/…`, or words with spaces or non-ASCII characters, are not checked as paths
- `~/.local/share/banto/bin/bnt verify <task>` checks the task's diff (`git diff --name-only <integration branch>...HEAD`) and shows at the end of the result Out of scope (matches none of SCOPE), Forbidden (matches FORBIDDEN) and Unchecked words (words outside Paths: and the text from the 2nd line; everything for a brief without Paths:). A Forbidden path fails verify (nonzero exit, and merge refuses the task); out-of-scope paths do not change verify's exit code
- If the project has an "entry point for tests related to the change" (a command that picks tests and checks from the changed files), make VERIFY that, and leave all the tests to the integration verify and CI. Add all tests or specific tests only when there is a strong reason (concurrency, fragile parts). `bnt verify` passes to VERIFY the base to compare with, `BANTO_VERIFY_BASE` (the integration branch for a task, `origin/<base>` for the integration), and the phase `BANTO_VERIFY_SCOPE` (`task`, `integration`, `sync`. sync is the sync after the integration verify passed, and its base is the integration head before the merge-in). The entry point reads them and runs everything for the integration (if the integration ran the project's verify_full first, `BANTO_VERIFY_FULL_DONE=1` comes, so do not run it twice). For a project with no entry point, write all the checks on one line
- Ask for tests in ACCEPTANCE only for behavior that fails when the change is put back, whose expected value can be written by hand, and that can be tested in one layer (e.g. "one test that <input> returns <expected value written by hand>". Do not ask for tests of wording, constants, times or counts)
- Make one brief small enough to be complete on one branch (`<theme>--<task>`)
- Write places as file paths and function names. Do not read the source to find line numbers (`bnt worker` warns on `<path>:<line>`, terminal IDs and pitfalls not in NOTES, and refuses a VERIFY pipe without pipefail)
- The worker does not read outside the brief (the project records `projects/<project>/pitfalls.md` and `memory.md`, final and so on). The lead summarizes the related pitfalls and decisions into NOTES
