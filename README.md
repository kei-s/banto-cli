# banto-cli

A chief of staff for your coding agents: you talk to one agent, the banto, and the agents pass work to each other
through `bnt` commands instead of conversations, which keeps the token overhead small.

Supported agents: Claude Code, and Codex CLI for leads, workers and reviewers in terminals
([run the roles on Codex CLI](docs/how-to/codex.md)); the banto runs on Claude Code. The terminals come from `hc`
(herdr-core); the Herdr app is not needed.

## Highlights

- **The chief of staff model.** You talk only to the banto, which plays the chief of staff. It hands each job to a
  lead, and the lead splits the job into tasks for workers and reviewers.
  - Only judgments that are hard to undo (a merge, an install, publishing, deletion, billing) come to you, as a
    question with options and a recommendation.
  - An approval is only an answer with `--approve`; an answer in words is not read as one.
  - An install can be undone: `bnt-rollback` puts back the previous version or a ledger backup.
- **Small token overhead.** The agents pass work through `bnt` commands and the ledger, not through transcripts or
  screens, so no agent's context fills up with the other roles' conversations.
  - A message is a row in the ledger. The agent it is for gets one short line,
    `bnt new message: question 12. Read it with bnt inbox`, and reads only the messages sent to it.
  - A worker starts with its brief and its next step in the start text. It answers with a report of fixed sections
    (STATUS, VERIFY, ASSUMED, CONCERNS, QUESTION), and `bnt` writes the VERIFY result into it.
  - `bnt next` answers with a `Phase:` line, a few lines of grounds and one `Next:` line. A lead reads the guide of a
    phase only when `bnt next` names it.
  - One Rust binary and one SQLite ledger. A step that an agent could forget is a command, a hook or a check.

## Getting started

1. Check that you have `hc` (herdr-core), a supported coding agent (Claude Code), `gh` and `node`
   ([what you need first](docs/how-to/install.md#what-you-need-first)).
2. Install the latest release with one line of `sh` ([install](docs/how-to/install.md#install-the-first-time)).
3. Run `~/.local/share/banto/bin/bnt doctor` and follow the fix on any `NG:` line.
4. In an `hc` terminal, run `~/.local/share/banto/bin/bnt banto start` (it starts Claude Code in auto mode in the banto
   home), have the agent run `~/.local/share/banto/bin/bnt banto register` to become the banto, and give it a job
   ([your first job](docs/tutorial/first-job.md)).

An install changes a few folders in your home; the list and how to undo each is in
[what an install changes](docs/how-to/install.md#what-an-install-changes).

## How it works

```mermaid
flowchart LR
  user((user)) <-->|"talks, answers, --approve"| banto
  banto -->|start a job| lead
  lead -->|brief| worker
  worker -->|report| lead
  lead -->|"REVIEW: yes"| reviewer
  reviewer -->|VERDICT| lead
  lead -->|"question, final"| banto
  ledger[("ledger (banto.db)")] -.- banto & lead & worker & reviewer
```

- Every message between the roles goes through the ledger; only `bnt` writes to it.
- A judgment that is hard to undo goes up from the lead to the banto as a question, and the banto asks you.
- A merge or an install goes on only after an answer with `--approve`.

More: [banto at a glance](docs/explanation/overview.md).

## When not to use banto

- Your machine is not macOS on Apple silicon: the release is built only for it, and Linux is not checked.
- You cannot run `hc` (herdr-core): the banto, leads, workers and reviewers run in `hc` terminals.
- Your agent is not one of the supported agents above.
- The work is small enough for one agent session: a job adds a lead, a worktree and a ledger around it.
- You need it checked on machines like yours: it has been run only on the author's machine so far.

## Documentation

The list of docs is [docs/README.md](docs/README.md):

- Tutorial: [your first job](docs/tutorial/first-job.md)
- How-to: [install](docs/how-to/install.md), [update and roll back](docs/how-to/update-and-rollback.md),
  [answer and approve](docs/how-to/approve.md), [run the roles on Codex CLI](docs/how-to/codex.md)
- Reference: `bnt help`, [config](docs/reference/config.md), [machine codes](docs/reference/machine-codes.md),
  [where the commands live](docs/reference/commands.md)
- Explanation: [banto at a glance](docs/explanation/overview.md), [decision records](docs/decisions/)

## Development

The rules and commands are in [AGENTS.md](AGENTS.md). Run `mise trust && mise install` once and `mise run ci` before
every commit. See [CONTRIBUTING.md](CONTRIBUTING.md) to send a change.

## License

Licensed under the MIT license ([LICENSE](LICENSE) or <https://opensource.org/licenses/MIT>).

## Third-party terms

banto-cli is MIT-licensed, but `sdk-host` depends on `@anthropic-ai/claude-agent-sdk`, which is not open source: it is
© Anthropic PBC and its use is governed by Anthropic's
[Commercial Terms of Service](https://www.anthropic.com/legal/commercial-terms) and the
[Claude Code legal agreements](https://code.claude.com/docs/en/legal-and-compliance). This repository does not include
the SDK; it is downloaded from npm when you install `sdk-host`, and you must use your own Anthropic API key or
supported credentials.

## Contribution

Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in the work by you shall be licensed under the MIT license,
without any additional terms or conditions.

See [CONTRIBUTING.md](CONTRIBUTING.md).
