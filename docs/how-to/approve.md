# Answer and approve

How you answer the questions of a job, how you give an approval, and how to be asked less. Which kinds are asked is in
`bnt help ask-rules`; this page does not repeat the list.

## Answer a question

1. A lead posts a question when a decision is needed. The banto brings it to you: the job, the options and the
   recommendation, one decision at a time.
2. Choose an option, or answer in words.
3. The banto returns your answer to the lead with `bnt post answer`, and the lead goes on.

The UI app can answer too, but it cannot give an approval.

## Give an approval

A merge, an install, a PR or a discard needs an approval. Only an answer with `--approve` is read as one, for example
`bnt post answer <ID> --approve merge,install --no-wait`; "yes, merge it" in words is not. When `bnt` cannot tie the
answer to the job, it refuses with exit 15 and a reason word ([machine codes](../reference/machine-codes.md)), and the
banto asks again. An answer to a final also says whether the lead may wait for a next request: `--wait-ok` or
`--no-wait` (without one, exit 5).

## Be asked less

- Remove the always-ask kinds you do not want to be asked with `remove` in `[ask]` of the personal config. The kinds
  and what happens when one is removed: `bnt help ask-rules`.
- Delegate approvals for some repositories, jobs and days with `[[delegate]]` in the config. Even then, `bnt` refuses
  when the change touches the approval core ([banto at a glance](../explanation/overview.md)).

The keys are in `bnt help config` and `share/config.example.toml`. After a change, `bnt doctor` shows the values it
read.
