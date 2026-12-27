# A merge whose content hits an exception needs the user

Date: 2026-12-27. PR: #<n>

## Context

Today the user approves every merge. The project moves to "go on without asking; ask only for exceptions", and the user
will take main-merge off the always-ask list. Then nothing would ask about a workflow that gains a write right or a
migration that drops a table. What such a change does can be read from its files, so a command can find it and no agent
has to remember it.

This record covers three changes: the rules for the content of a change (`src/exceptions`), the file of a repository
(`bnt.toml`, `src/repofile.rs`), and the merge that asks (`src/mergeask.rs`).

## Decision

The merge:

- One function, `mergeask::judge`, says whether a merge needs the approval: when the config asks for main-merge, or when
  the change from the merge base to the head that is merged hits a content exception, an `[[ask]]` of the default
  branch's `bnt.toml`, or changes `bnt.toml` in another way than adding an `[[ask]]`. A diff or a file that cannot be read
  is a hit too.
- `bnt automerge enable`, `bnt merge --to-base` and the turning on again in `bnt sync` call it. Without the approval they
  exit 5 and name each hit. Auto-merge that is on at such a head is turned off, with a disable event (why `exception`).
  With the approval they go on as when the config asks: bound to the approved head, and carried over a take-in.
- A change without a hit goes on as the config says and waits for nobody. With main-merge on the list and an approval of
  the user, the merge commands do the same as before and do not judge the content.
- The user sees what they approve. The final draft of `bnt land` lists the hits, and `bnt post final` and `bnt post
  question` refuse (exit 2) a decision that asks for the merge approval and does not name each hit.
- The reasons name secrets and resources and hold the text of hooks. They go to the lead and into the final or question
  only, never into a pull request, a commit or a comment on GitHub.
- The rules are those of the installed `bnt`, not those of the change, so a change cannot loosen its own judge.
- GitHub Actions are asked about before the merge, not before the PR. A workflow on a branch can already run with the
  rights it asks for, so this guards what stays on the default branch, not the run of the PR itself. Asking before the
  PR would stop every such change twice.
- Delegation: a delegated approval never passes a hit, like a change of the approval core. The answer is refused (exit
  15), and so is the merge when the hit appears later or after a carry. `src/mergeask.rs`, `src/exceptions.rs` with its
  folder and `src/repofile.rs` are part of the approval core.
- Whether the repository is a private one of the user (some rights do not matter there) comes from the `gh api
  repos/<repo>` answer that turning auto-merge on already reads: private, owned by a user, and the login has admin
  rights. The enable event keeps it for the places that call no gh. Unknown counts as not private.
- The home settings repository is the git repository at `~/.claude`; a `settings.json` at its root counts as settings.

`bnt.toml`:

- It counts from the head of the default branch only, fetched right before a merge. When it cannot be read there, the last
  readable version on the first-parent history counts, so a version that was only inside a merged branch never does.
- `[check] run` goes before `verify_full` of the personal config: the repository knows its own tests. One of them runs.
- The diff for an `[[ask]]` has no rename detection and uses `--text`: a file moved into a path counts with all its
  lines, and an attribute in the change cannot hide added lines.
- A change of the file is compared by whole values, with unknown keys and empty tables. Only added `[[ask]]` pass.

The parsers:

- YAML: `yaml-rust2`. It gives one event at a time without recursion, so deep nesting cannot overflow the stack, `bnt`
  can limit the aliases, and `on` stays text.
- HCL: `hcl-rs`. It gives typed expressions and refuses ones that are nested too deep. It brings `ryu`, so `deny.toml`
  allows Apache-2.0.

`spec/Approval.qnt`: `EXCEPTIONS` (a head may hit), the property `HitMergeHasUserApproval`, the instances
`ApprovalHitNoAsk` and `ApprovalHitAsk`, and the broken variant `ApprovalHitUnasked` (the code before this change).

### Known limits

Not seen, so merged without a question:

- An `[[ask]]` that reaches the default branch while auto-merge is on counts at the next merge command. GitHub may merge
  before that.
- An approval of the user that was given before a rule was there passes the hit of that rule at the same change.
- Rights inside a module, `count` set to 0, and a change that makes a resource anew: these need a plan.
- Who holds a right. The whole tree is compared as one set, so moving a right to another role is not a hit, nor is a new
  Allow beside a wider one, nor a removed Deny beside a wider one. The same address in two folders is counted together.
- `*.tf.json`, `*.tofu` and `*.tfvars`; policy JSON whose path does not have `polic` in it; rules in another key beside
  `Statement` in the same object; a key in brackets (`("Statement") = ...`).
- A condition that is only loosened (apart from trusted principals), a `Service` principal, a `for_each` that is filled
  while the block stays the same, `role_policy_arns` given to a module, and `data "aws_iam_policy"` found by
  `path_prefix` or `tags`.
- A new workflow without `permissions`, `disableAllHooks`, and a removed hook.
- File names that are not UTF-8, for an `[[ask]]` with `added`.

Asked about without need: a policy that is only looked up, `write-all` made smaller, `secrets: inherit` replaced by one
secret, and cloud files over the size limits of the parser. In a private repository, a question before the first
`bnt automerge enable` does not know yet that it is private and may list more.

An `[[ask]]` with `added` runs one `git diff` for each path that matches; a change of hundreds of paths may take seconds.

## Options not chosen

- Ask by the kind of command (delete, publish, cost) at this step: it needs other inputs than the diff.
- Judge with the rules in the change or the work tree: the change would choose its own judge.
- A second approval name for exceptions: the merge approval is already bound to a head and carried.
- Another gh call to learn whether the repository is private: slower, and unknown is safe.
- Let a delegation cover an exception: an exception is what the user wants to see.
- Watch the default branch for new rules while auto-merge is on: it needs polling.
- `saphyr` (one day old at its version), `serde_yml` (RUSTSEC-2025-0068), `serde_yaml_ng` (last version in 2024),
  `hcl-edit` directly (it is for editing that keeps the format; `hcl-rs` uses it inside).
- Fail the integration verify for a fault of `bnt.toml` that was already on the base: every job would stop.

## Unverified

- The answer of `gh api repos/<repo>` for a private repository was tried with a fake only.
- The time of an `[[ask]]` with `added` on a change of hundreds of paths was not measured.
