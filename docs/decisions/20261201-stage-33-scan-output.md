# The scan names where it found personal data, not the data

Date: 2026-12-01. PR: none (stage 33 of the staged build, committed to main)

## Context

`scripts/scan` runs in the `ci` job (`mise run ci`). The repository is public, so anyone can read the logs of its
Actions runs. The scan printed what it found as it was:

- the personal-data greps (home directory path, machine name, tailnet host, launchd job, token prefix, email address,
  account name) printed each matching line, `file:line:text`
- the commit email check printed each author, committer or `user.email` address that is not a GitHub noreply address
- trufflehog printed each finding with its raw secret (`Raw result: ...`)

A run on `main` found the personal address of the author of a merge commit and wrote it to the log. A check that copies
what it finds into a public log leaks the value it was written to keep out.

gitleaks already runs with `--redact` and without `--verbose`, so it prints only a count; it is not changed.

## Decision

- Every check prints only the place of each hit and the name of the check:
  - the greps print `file:line` (one line per place, even when one line has several hits)
  - the commit email check prints `<short SHA> author` or `<short SHA> committer`, and `user.email`
  - trufflehog runs with `--github-actions`, whose lines have the file and the line but not the secret
- Exit codes and what each check reads are unchanged, with one exception below. The commit email check matches each
  whole email against the allowed addresses, as before; the SHA and the field are kept apart from the email.
- The author of a commit whose committer is GitHub (`github_committer` in the scan) is not checked. GitHub makes such a
  commit when it merges a pull request on the web or by the API, and takes its author address from the settings of the
  GitHub account, not from the repository, so the person who writes the repository cannot set it there. The merge commit on
  `main` that the scan found is such a commit; its owner agreed that its address may be public. Allowing it by its
  value would write the address into the repository, which is what the scan keeps out. The committer of every commit,
  and the author of every commit that GitHub did not make, are checked as before.
- To see the values on one's own machine, `BANTO_SCAN_SHOW=1 mise run scan` prints the old output. When `CI` is set
  (GitHub Actions sets `CI=true`), the variable is ignored with a note, so a workflow edit cannot turn it on by
  mistake.
- `tests/scan.rs` runs the scan on a throwaway repository with one hit of each kind (fake gitleaks and trufflehog) and
  checks the exit, that no value is printed, and that each place is.

## Options not chosen

- Print only the name of each failed check. Safe, but the reader must then run the scan again locally to find the
  place; the place is not personal data.
- Mask the value in place (`a.txt:2:/Users/***`). Each check would need its own mask, and a mask that misses part of a
  value still leaks it; the line around a hit can hold other personal data too.
- No local way to see the values. A developer can run the greps by hand, but the scan already knows the patterns and
  the exclusions; repeating them by hand is where mistakes come in.
- Turn on the local output by a flag argument instead of a variable. `mise run scan` passes arguments on, but `mise run
  ci` does not; a variable works for both.
- Allow the found address by its value, in the scan or a config file. It puts a personal address into a public
  repository.
- Rewrite the history to replace the merge commit. It changes published commits.

## Unverified

- That every CI service sets `CI`. GitHub Actions does; the scan runs only there.
- The `--github-actions` lines of trufflehog become annotations on the run page; they hold the file and the line only.
