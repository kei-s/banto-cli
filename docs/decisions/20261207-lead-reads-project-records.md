# The lead gets the project records folder with --add-dir

Date: 2026-12-07. PR: #115

## Context

`bnt next` tells a lead to read the project records (`pitfalls.md` and `memory.md` in `projects/<project>/` under the
state root). That folder was not one of the lead's working directories (its cwd, the job folder and the shipped docs), so
Claude Code stopped the lead on a "Read outside the working directories" prompt until the user answered on the screen
(issue #112).

## Decision

- `bnt start` and `bnt reopen` pass `projects/<project>/` to the lead with `--add-dir`, besides the job folder and the
  shipped docs. The list comes from one function, `launch::lead_add_dirs`, which takes the folder from
  `ProjectRecords::of` (now with a `dir` field). A lead on surface sdk gets it too, through the same agent arguments.
- The range is the one project's folder, not all of `projects/`: the lead reads only its own project's records.
- When the folder does not exist yet (a project with no records), `bnt` makes it before the launch. Claude Code then
  takes the flag, the added-folder trust prompt (answered only for folders in the list) has a real folder to show, and
  the lead can write the first record there. `bnt` still does not make the record files.
- A job with project `none` gets no records folder (there is no guidance to read records).
- Workers and reviewers do not change: they do not read the records; the lead copies what is needed into the brief.

## Options not chosen

- `--add-dir <state root>/projects`: works too, but gives the lead every project's records for no need.
- Pass the folder only when it exists: a lead whose project has no records yet would still stop on the prompt when it
  writes the first record, and the list would depend on the files at launch time.
- Turn off the read check in the lead's settings: wider than needed, and it hides the same check for other folders.

## Unverified

- That this Claude Code version refuses `--add-dir` with a folder that does not exist; the folder is made, so this does
  not matter now.
- A real lead reading the records without a prompt was not run; the tests check the arguments the fake claude gets.
