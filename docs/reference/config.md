# Config

The personal config is one TOML file. `bnt` reads only one of: `BANTO_CONFIG`, else
`$XDG_CONFIG_HOME/banto/config.toml`, else `~/.config/banto/config.toml`. Without the file every default applies.

A value comes from the environment first, then the config, then the default.

The keys, their meaning and their defaults are not copied here:

- `bnt help config` (the source of truth; `--json` for programs)
- `share/config.example.toml` (the template with comments; `bnt help config` prints a short version)
- `bnt help ask-rules` (the always-ask kinds that `[ask]` can remove)
- `bnt doctor` (the values it read, and NG with a line number for an unknown key)

The settings of one repository are in its own file: [the repository's file](repo-file.md).

## What is asked

`[ask] remove` takes kinds off the always-ask list, and `add` puts them back. When the list that the config gives changes,
the banto tells the user once which kinds are no longer asked and which are asked again.

Some commands need the user's approval of their kind with no setting at all. A lead, worker or reviewer is refused until
the job has the approval (`--approve <kind>`), and the banto's own call asks each time. A kind that is not on the list
stops nothing, except after `bnt go off`.

| kind | commands |
|---|---|
| `data-delete` | `gh repo delete`, `gh release delete` and `delete-asset`; `aws` operations that start with `delete-`, `terminate-`, `purge-` or `deregister-`, `schedule-key-deletion`, `aws s3 rm`, `rb` and `sync --delete`; `gcloud … delete`; `terraform` or `tofu` `destroy` and `apply -destroy` |
| `external-publish` | `gh release create`, `edit` and `upload`; `gh repo create --public` and `gh repo edit --visibility`; `gh gist create`; publishing with npm, pnpm, yarn, bun, cargo, uv, gem or twine; `docker push`; a push of a tag (`--tags`, `--follow-tags`, `refs/tags/…`); sends of `aws ses`, `sesv2` and `sns` |
| `billing` | `aws` operations that start with `purchase-`, all of `aws ce`, and the ones that make what costs money while it only exists (instances, databases, clusters, load balancers, …); `terraform` or `tofu` `apply`; `gh codespace create` |
| `secrets-perms` | writes of `gh secret` and `gh variable`; `gh api` PUT, PATCH and DELETE of a branch protection or a ruleset |

The `gh api` calls that do the same count too. `--help` and the dry runs do not. A command behind a common wrapper
(`mise exec --`, `npx`, `uv run`, `find -exec`, …) counts like one written directly. The full table is `src/optable.rs`.
It guards against slips and does not see everything: decision records of
[the table](../decisions/20261227-operation-table-and-forced-review.md) and
[the wrappers](../decisions/20261227-commands-behind-wrappers.md).

## Permission prompts

`[permission] ui` (`BANTO_PERMISSION_UI`; true or false, default false) says whether the user may answer the permission
prompts of leads, workers and reviewers on the screen (the `ui` role) too. With false they are answered only in the
terminal. With true the terminal still shows the prompt, and the first answer counts. It works for roles on Claude Code in
a terminal.

To turn it on, write `ui = true` under `[permission]` in the config file. No agent has to be started again: the hook reads
the key at each prompt (an agent that ran before a `bnt` with this hook was installed has to be). To turn it off, write `ui = false`. The prompts that wait then leave the screen (`open_perms`) within
about a second and stay in their terminals; the banto is told once of each one that it was not told of.

While a prompt can be answered on the screen, the banto is told of it only when nobody looks or answers: after 6 seconds
when the screen has not read status for 30 seconds, else after 5 minutes (30 seconds when the prompt has a countdown). The
lead's `bnt wait` and `bnt land` do not return for it. Why:
[decision record](../decisions/20261213-answer-permission-from-screen.md).

## The agent

`[agent]` says what the roles run on:

- `kind` (`BANTO_AGENT_KIND`): `claude` (Claude Code; the default) or `codex` (the Codex CLI, for leads, workers and
  reviewers in terminals). The banto runs on Claude Code either way.
- `codex_model` (`BANTO_CODEX_MODEL`): the model of the roles on codex, passed as `--model`. Without it (or empty),
  codex's own default. `[models]` is for Claude Code only.

Setting up codex: [run the roles on Codex CLI](../how-to/codex.md).
