# The permission trial

`scripts/permission-trial/run.sh` plays short scenes with the real Claude Code in hc terminals and records how its
PermissionRequest hook behaves. The feature that answers permission prompts from a screen depends on this behavior, and
the documents of Claude Code do not settle it.

**Only a person runs it.** It starts real conversations, which use the plan of the person who is logged in. A test, CI
or an agent never runs it (`DRY_RUN=1` is fine for everyone).

## What it answers

| question | scenes |
|---|---|
| 1. After Yes at the terminal, does the hc status leave "waiting for permission" at once, or only when the command ends? | `q1` |
| 2. When two permissions are needed at once, do both hooks run, and can the second be allowed first? | `q2a` (two Bash calls), `q2b` (two Read calls), `q2c` (two subagents) |
| 3. Does a hook with `timeout: 86400` live past the default 600 s, and does its answer work? | `q3` |
| 4. Auto mode blocks a dangerous command after 2 minutes. Do an allow and a deny work 30 s into this countdown? | `q4a` (allow), `q4b` (deny) |
| 5. Does an allow work after a key stopped the countdown, past the 2 minutes? | `q5` |

The scenes `s01` to `s21` are from an earlier trial (Claude Code 2.1.346). They cover the basics: allow, deny, no answer,
a timeout and a failure of the hook, an answer at the terminal first, ask and deny rules, auto mode, two hooks,
AskUserQuestion, the sandbox, `-p` and a long command. `DRY_RUN=1 SCENES=all` prints the title of each.

Run it again when a new version of Claude Code or hc changes permission prompts, hooks, auto mode or the status of a
terminal, and before work that depends on one of the answers.

## Run it

From the top of the repository, with an out dir that does not exist yet (or is empty):

```bash
hc run --bg --no-parent --no-notify --name permtrial-run -- /bin/bash "$PWD/scripts/permission-trial/run.sh" "$HOME/permission-trial-out"
```

It returns at once; the trial goes on in the terminal `permtrial-run`. There is nothing to press. The trial is over when
the file `done` is in the out dir. It holds `finished`, or `stopped` when the run was ended before its end. The default
scenes take about 12 minutes: 8 conversations with Haiku, at most 4 at once. `q3` alone needs 11 of them.

- `SCENES=all`, or a list such as `SCENES="q1 s04"`, chooses other scenes. Set it inside the terminal, so write
  `-- /usr/bin/env SCENES=all /bin/bash …` in the command above.
- `DRY_RUN=1 bash scripts/permission-trial/run.sh /tmp/out` prints the settings and commands. It starts and writes
  nothing.
- `TRIAL_MODEL` is another model; `TRIAL_CLAUDE` and `TRIAL_HC` are other programs (fakes, to try the script itself).

To stop it early: `hc kill permtrial-run`. It then cleans up as at its normal end, which takes a few seconds. If `done`
does not appear, see below.

## What it touches

It makes:

- one folder `/tmp/permtrial.XXXXXX` with the work folders and the settings of the scenes. It is removed at the end.
- the out dir with the records. It stays.
- hc terminals named `permtrial-<pid>-<scene>`. It presses keys only in these and ends only these.

The hooks are only in the settings of the throwaway folders. Claude Code starts with `--setting-sources project` and
without the `BANTO_*` variables, so your own settings and the jobs of `bnt` are not touched. The commands are `touch`,
`rmdir`, a script that waits 20 s, and Read calls. `rmdir` gets only a throwaway folder that is not empty, so it removes
nothing even when it is allowed. The hook answers only for the commands of its scene.

It leaves behind, besides the out dir:

- what Claude Code itself keeps of every conversation: the logs under `~/.claude/projects/` and the trust of the
  throwaway folders in `~/.claude.json`. The scenes of question 2 copy their log to the out dir.
- the ended terminals in `hc ls --all`.

After a kill that a script cannot catch (`kill -9`, a crash of the machine), `done` is missing. Look for what is left
with `hc ls` and `ls -d /tmp/permtrial.*`.

The records hold paths of your machine. Do not commit them.

## Read the result

`summary.md` in the out dir has one verdict for each question, then one fact line for each scene.

- **yes** and **no** come with the times and the files they are based on.
- **unclear** means that the records do not show it: a scene that was stopped, a dialog or a countdown that never came,
  a model that did not make the calls as asked, two subagents (`q2c`) that did not need their permissions at the same
  time. It is not a "no". Read the files it names, then run the scene again in a new out dir. When the text of a dialog
  changed with a version, change the patterns in `run.sh` and `summary.sh`.
- "not recorded" in a fact line means that there is no record, not that it did not happen.

`scripts/permission-trial/summary.sh <out-dir>` prints the summary again from the records alone. It starts nothing, so
anyone may run it, also on old records.

The records of one scene are in `<out-dir>/<scene>/`:

| file | what |
|---|---|
| `hook.log` | the start, the end and the signals of each hook, the time in ms in the last column |
| `*.input.json` | the JSON each hook got |
| `*.ticks` | one line for each second a hook lived |
| `screen-*.txt`, `files.log` | the screen and the files of the work folder at that time |
| `keys.log` | the keys the script pressed |
| `status.log`, `command.log` | `q1`: the hc status several times a second; the start and end of the command |
| `transcript.jsonl` | question 2: the log of the conversation |
| `note.txt` | why a scene ended early |
| `complete` | the scene was played to its end |
| `command.txt`, `settings.json`, `debug.log` | how Claude Code was started, and its debug log |

`run.log` in the out dir has the messages of the script itself.
