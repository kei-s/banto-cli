# Your first job

In this tutorial you start the banto, give it one small job, answer its question and read the result. You need an
installed `bnt` ([install](../how-to/install.md)) and a repository on GitHub that you can change.

## 1. Check the install

```sh
~/.local/share/banto/bin/bnt doctor
```

It shows what it found: the config, the always-ask kinds, the limits. Follow the fix on any `NG:` line before you go
on.

## 2. Start the banto

Open an `hc` terminal (run `hc` and choose new…) and start the banto's agent:

```sh
~/.local/share/banto/bin/bnt banto start
```

It runs Claude Code in this terminal, in permission mode auto and in the banto home (the folder
`~/.local/share/banto/bin/bnt banto home` prints), with `CLAUDE_CODE_SILENT_TURN_REMINDER=0` for that claude only.

Ask it to run `~/.local/share/banto/bin/bnt banto register` (from its Bash tool, so that the registration has the pid of
the agent). It prints:

```text
Registered as the banto: terminal <name>. Unanswered: 0
```

## 3. Give it a job

Tell the banto what you want in a sentence or two, and which repository: for example, "In my example repository, fix
the typo in the README." The banto starts the job, and a lead starts in a new terminal. You do not talk to the lead.

## 4. Answer the question

When the lead needs a decision, the banto asks you, with the options and a recommendation. For a merge, the banto asks
for an approval; choose the option that approves it. Only that is read as an approval
([answer and approve](../how-to/approve.md)).

## 5. Read the result

When the job is done, the banto tells you the result in one sentence. `~/.local/share/banto/bin/bnt status --brief` shows
the jobs and their state.

## Next

- If something does not work: `bnt help stuck`.
- What the roles do and how a job flows: [banto at a glance](../explanation/overview.md).
- To be asked less: [answer and approve](../how-to/approve.md).
