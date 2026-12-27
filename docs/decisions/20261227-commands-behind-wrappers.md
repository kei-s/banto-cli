# Judge a command behind a wrapper like the command itself

Date: 2026-12-27. PR: #<n>

## Context

The pre-tool hook reads the words of each command. It knew the wrappers whose command is simply the next words (`env`,
`timeout`, `sudo`, `xargs`, …) and went into `bash -c` and `eval`. `mise exec -- gh release create v1` was no hit:
`20261227-operation-table-and-forced-review.md` lists this as a known limit. The same gap was in the older checks: a
worker's `bnt slot -- git push` passed. Where nearly every tool runs through mise, the wrapped form is the usual one.

## Decision

One function (`inner_cmds` in `src/pretool.rs`) takes the words of a command and gives the commands it runs:

| wrapper | what is read |
|---|---|
| `mise exec`, `mise x` | the words after `--`, and the script of `-c` or `--command`; global flags and `<tool>@<version>` are skipped |
| `bnt slot --` | the words after `--` joined with spaces, as a script |
| `op run --`, `asm-exec --` | the words after `--` |
| `uv run`, `uvx`, `uv tool run` | the words after the options (`uv run -m <module>` counts as the command `<module>`) |
| `npx`, `npm exec`, `npm x` | the words after the options, or the script of `-c` or `--call` |
| `find` | the words after each `-exec`, `-execdir`, `-ok` and `-okdir`, up to `;` or `{} +` |

- The script of a shell's `-c` and `eval` come from the same function. Only a script is split into commands again. Words
  that are run as they are stay as they are, so a quoted commit message is not read as a command.
- `bnt slot` is a script because it joins its words and gives the line to a shell.
- For `uvx`, `uv tool run`, `npx` and `npm exec` a version on the command (`twine@6.1`) is dropped.
- Every check that went into `bash -c` uses it, not only the table: a rule that holds for a command holds for its wrapped
  form, and a list per check would drift apart. So a worker's push, a lead's merge, `hc keys`, a child agent, `pkill`, a
  commit identity and an assignment of the role variable are refused behind a wrapper too.
- The outer command is looked at first, then the inner ones. A heavy command or a VERIFY that itself starts with
  `mise exec` still matches.
- The heavy check does not go into `bnt slot --`, since that is the way to run a heavy check. It goes into the others.
- Wrappers nest up to the depth limit that was there (four levels).

## Options not chosen

- Adding the wrappers to the list of `env` and `timeout` (`wrapper_value_flags`): the outer command would no longer be
  looked at, and scripts, `find` and the slot do not fit that form.
- Only in the table: the same slip would stay open for a push or a merge.
- Looking for the words of the table anywhere in the line: quoted text and searches would be hits.
- Joining the words and splitting them again for every wrapper: the text of a quoted argument would become a command.
- Every option of `uv` and `npm` that takes a value: only the ones in everyday use are listed.

## Unverified

Still not seen. It guards against slips, not against an attacker:

- Script files, `mise run <task>`, `npm run`, words built with variables, `ssh`, `docker run`, and wrappers that are not
  in the list (`pnpm exec`, `yarn dlx`, `bunx`, `poetry run`, `watchexec`, …).
- An option with a separate value that is not in the list of its wrapper: the value is taken for the command.
- The folder that a wrapper changes to (`mise -C <dir>`, `uv --directory`, `find -execdir`): the check of git outside the
  own worktree goes by the folder of the outer command.
- The two checks that never went into `bash -c`: the lead's `bnt wait … &` and its file writes by redirection.

`asm-exec` was not installed: only its `--` form is assumed.
