# Brief template (the lead writes it in jobs/<job>/briefs/<task>.md)

```
GOAL: <what becomes possible, 1-2 lines>
SCOPE: Paths: <globs you may touch,…> (you may add text from the 2nd line)
ACCEPTANCE:
- <a condition to meet, in a form that can be checked>
VERIFY: <check command, one line; the lead runs the same command again>
NONZERO: failure | artifact (optional. artifact if a nonzero VERIFY is the result of what it found)
SETUP: <the command to run first in the worktree (e.g. `npm ci`, `mise install`). none if nothing>
FORBIDDEN: Paths: <globs you must not touch,…> (leave the line empty if none. What paths cannot express goes in text from the 2nd line)
NOTES: <background, reference files, what is decided, the project's goals and conventions, related pitfalls>
REVIEW: yes | no (yes only when you want eyes on it, such as auth, data or concurrency)
MODEL: <sonnet|opus|…> (optional; the default is in the user's config)
WAVE: <an integer 1 or more> (optional; none is wave 0)
```

- `Paths:` globs are relative to the repository root and separated with `,`: `**` (includes `/`), `*` (does not include `/`), `?` (one character); ending in `/` means everything under it; with no glob characters, that path or anything under it. bnt does not check as paths, and does not refuse, `~/…`, `/…`, and words with spaces or non-ASCII characters
- A changed path in FORBIDDEN fails `bnt verify`; one outside SCOPE is only shown
- VERIFY: if the project has an entry point that picks the tests and checks from the changed files (look in its CLAUDE.md, AGENTS.md or README), use it, and leave all the tests to the integration verify and CI. Add all tests or specific tests only when there is a strong reason (concurrency, fragile parts). With no entry point, write all the checks on one line
- What an entry point can read: `BANTO_VERIFY_BASE`, the base to compare with (the integration branch for a task, `origin/<base>` for the integration, the integration head before the merge-in for a sync), and `BANTO_VERIFY_SCOPE` (`task`, `integration`, `sync`). It runs everything for the integration, but not again when `BANTO_VERIFY_FULL_DONE=1` says the project's verify_full already ran
- Ask for tests in ACCEPTANCE only for behavior that fails when the change is put back, whose expected value can be written by hand, and that can be tested in one layer (e.g. "one test that <input> returns <expected value written by hand>"). Do not ask for tests of wording, constants, times or counts
- Write places as file paths and function names, not line numbers or terminal IDs, because those change. Do not read the source to find line numbers
