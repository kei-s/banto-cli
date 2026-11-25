# Shell scripts

`mise run lint-sh` checks every file under `scripts/`, the shell fakes of the tests (`tests/common/*.sh`) and the
entry scripts of the SDK host (`sdk-host/bin/`, `sdk-host/launcher/`). The file list comes from `find`, so a new file
is not missed. It runs:

- shellcheck (pinned in `mise.toml`). The dialect comes from the shebang (no `-s`).
- a check that fails on a line (not a comment) where a non-ASCII character comes right after `$name`. perl reads bytes,
  so it works the same on macOS and on Linux (the BSD grep of macOS has no `-P`).
- `scripts/test-changed --check-map`: every `src/**.rs` has a line in `scripts/test-changed.map`, and every test name
  in the map is a file in `tests/`.

## Why `${name}`

macOS `/bin/sh` is bash 3.2. With a UTF-8 locale such as `ja_JP.UTF-8`, it reads the first byte of a non-ASCII
character right after `$name` as part of the name, so the variable expands empty and the rest of the character comes
out garbled. Linux `/bin/sh` is usually dash, which does not do this. `scripts_under_bin_sh_and_ja_locale_keep_variables`
in `tests/release.rs` runs the shipped scripts (`install.sh`, `bnt-install`, `bnt-rollback`) with `/bin/sh` and
`LANG=ja_JP.UTF-8` and checks that the variables in their messages are not empty. It finds the fault only on macOS; on
dash it just passes.

## Rules

- Write `${name}`, and quote it (`"${name}"`) so that a value with spaces or an empty value does not split or vanish.
  When a value must split into words (for example `for d in $(ls -1t "${rel}")` over names that are only hashes),
  say why on the line.
- Use `# shellcheck disable=SCxxxx` only with the reason on the same line.
- Before `rm -rf`, make sure the target is not empty and is under the expected root: `rm -rf "${dir:?}"`.
- Do not mix a pipe and `</dev/null` on one line: in `a | b </dev/null`, `b` reads `/dev/null` and the pipe's data is
  lost.
- A script that starts children makes sure signals reach them: keep the child in the foreground and the same process
  group, forward signals with `trap`, or, when it must detach the child, do it with `setsid` so that it is clear.
- Do not hard-code the absolute path of an external tool (node, npm, sqlite3 and the like). Look for it in this order:
  `BANTO_<TOOL>_BIN`, then a fixed way such as mise, then `PATH`; when it is missing, stop with a line that says how to
  fix it (`find_sqlite` in `bnt-rollback`, the node of `sdk-host` in `bnt-install`).

## Shell kept in Rust strings

A few fakes and helpers in the tests are short scripts built with `format!` (a fake `claude` of two to five lines, a
one-line `#!/bin/sh\nexit 0\n`, a loop that waits for a signal). shellcheck cannot read them as they are; moving them
out needs a template step that costs more than the check would give. Longer fakes live in `tests/common/*.sh` and are
read with `include_str!`. `shell::KEEP_OPEN` in `src/shell.rs` is one line for the launch shell (zsh on most machines),
which shellcheck cannot check.
