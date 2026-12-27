# Ask before commands of a built-in table, review where nothing checks, and tell a change of the always-ask list

Date: 2026-12-27. PR: #<n>

## Context

The user will take `main-merge` off the always-ask list, so a merge asks only when its content hits an exception
(`20261227-content-exceptions-before-merge.md`). Three things were still open:

- A cloud cleanup, a release or a purchase is a command. It never shows in the diff of a change, and only the user's own
  `[[guard]]` rules stopped one.
- In a repository with neither CI nor a check command, a lead could write an empty VERIFY and `REVIEW: no`. Then nobody
  looks at the change before it is merged.
- What is asked comes from the config, a file that an agent could change by mistake. A change of `[[delegate]]` was told
  to the user, but a change of the always-ask list was not.

## Decision

The built-in table (`src/optable.rs`, `op_gate` in `src/pretool.rs`):

- The pre-tool hook reads the words of each command, also inside `bash -c`, `eval` and `$(…)`, and looks them up in a table
  that needs no setting. A commit message or a grep that holds the words is no hit. The CLI command given to the AWS MCP
  tool `call_aws` goes through the same table.

  | category | rows in short |
  |---|---|
  | `data-delete` | `gh repo delete`, `gh release delete` and `delete-asset`; AWS `delete-`, `terminate-`, `purge-`, `deregister-`, `schedule-key-deletion`, S3 `rm`, `rb` and `sync --delete`; `gcloud … delete`; `terraform` and `tofu` `destroy` |
  | `external-publish` | releases; `gh repo create --public` and `--visibility`; gists; package and image registries; tag pushes; SES and SNS sends |
  | `billing` | AWS `purchase-`, Cost Explorer (`aws ce`), what costs money while it only exists; `terraform` and `tofu` `apply`; codespaces |
  | `secrets-perms` | writes of `gh secret` and `gh variable`; PUT, PATCH and DELETE of a branch protection or a ruleset |

- The `gh api` writes that do the same are rows too. `--help` and dry runs are no hit.
- A lead, worker or reviewer needs the approval of every category in the line, and is then answered `allow`. The banto is
  asked each time. A category that the config does not ask for gives no hit, except after `bnt go off`.
- The user's `[[guard]]` rules and the other checks run first. What a role may never run keeps its own fix and does not
  say to ask for an approval that would not help.
- What the table covers left `check_publish`, which refused an approved release, secret or visibility change of a lead
  whatever was approved. New there: a `gh api` write of `contents/<path>` to a guarded branch, or to one that cannot be
  read, is refused like a push to it.

The forced review (`src/repocheck.rs`):

- In a job with an integration branch, the review of a task can be turned off only when the repository has a check of its
  own: `[check] run` in `bnt.toml` of the default branch, `verify_full` of the config, or a status check that GitHub
  requires on the base (a ruleset or the classic protection, read with GET). A VERIFY does not count, since the lead
  writes it.
- Without one, `bnt worker` writes review yes for a brief with `REVIEW: no` and says why, and `bnt task --review no` exits
  5. `bnt merge` then needs `VERDICT: OK`, as before.
- It is judged once, when the value is written. The gates still read only the ledger.
- What cannot be read on GitHub is no check. A yes from one of the two reads counts when the other one fails.

The notice (`src/apprnotice.rs`):

- The banto's Stop keeps, under the state root, whether the config asks about each item of the always-ask list
  (`ask-list.state`). When that changes, it blocks once with a fixed line that names what is no longer asked and what is
  asked again, and tells the banto to write it to the user as it is.
- It has the mechanism of the `[[delegate]]` notice: one function reads and rewrites both records, and only a rewrite that
  worked is told. The record file of `[[delegate]]` keeps its name and form. Both notices and a missing approval line
  come in one block, and a `stop_hook_active` continuation tells nothing.
- The first Stop without `ask-list.state` writes it and tells nothing. An item that the record does not know, because a
  newer `bnt` added it, is not told either.
- A config that cannot be read is not compared, and both records stay. This is new for `[[delegate]]`: before, a broken
  config was told as a removal of every element.
- `bnt go off` and `bnt go on` do not change the config and are not told here.

## Options not chosen

- The table as globs over the text of the command: they hit quoted words.
- One list for the table and `src/exceptions/cost.rs`: that one has Terraform kinds, and no rule maps them to operations
  of a CLI.
- A hit for deleting a tag (it can be pushed again) or for POST of a ruleset (it only adds a rule).
- Judging at the merge whether the repository has a check: a second rule that could differ from the ledger's value.
- `GET …/branches/<branch>/protection`: it needs admin rights. The branch itself shows its required checks to every
  reader.
- Counting required workflows (rulesets of the type `workflows`) as a check: only `required_status_checks` counts.
- A sha256 of the `[ask]` table as the record: it cannot name the items, and a new order or another `channel` would be told.
- A record of the asked items only: an item that a newer `bnt` adds would be told as asked again.
- Holding a change of the config back until the user confirms it: it needs a checked copy of the config, a later stage.

## Unverified

Known limits of the table. It guards against slips, not against an attacker:

- Not seen: what a script file runs, words built with variables, a command behind a wrapper it does not know
  (`bnt slot --`, `mise exec --`, `find -exec`), GraphQL mutations, and a tag pushed by its bare name.
- Of the MCP tools only `call_aws` is read. The script tools (`run_script`) and all others are not seen.
- `rm` and other deletes of local files are not in the table, nor are commands such as `aws cloudformation deploy`, `cdk`
  and `gcloud storage rm`.
- `billing` goes by the kind of the command. How much it costs is not known, neither before nor after.
- With an approval the answer `allow` is for the whole line, so another command in the same line gets no permission prompt
  of Claude Code.

Known limits of the review and the notice:

- A task whose review was turned off before this change keeps it, and a check that is removed later changes nothing for a
  task already written.
- The notice comes after the change: until the banto's next Stop, and after it, `bnt` goes by the new config. A change
  that is taken back before that Stop is not told. Whether the banto wrote the line to the user is not checked.

Not tried:

- The commands of the table were not run for real, and the field name of the managed AWS MCP tool is not confirmed in the
  AWS documentation.
- A private repository on a plan without rulesets, and GitHub Enterprise (only github.com origins are read; others count as
  "could not be read").
- The three changes in a real job, and the notice in a real conversation of the banto.
