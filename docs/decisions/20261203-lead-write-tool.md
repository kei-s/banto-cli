# A lead writes files with the Write tool, not a shell redirection

Date: 2026-12-03. PR: #31

## Context

Issue #30: a lead wrote files with a shell heredoc and a redirection in the Bash tool, and Claude Code stopped the
command on a permission prompt until the user pressed Yes. It happened twice in one job:

- a brief written with `cat > "$VAR/…" <<'EOF' … EOF` and `bnt next 2>&1 | tail -5` in the same command. The prompt
  was:

  ```
  Redirect target concatenation contains $/` — unanalyzable gap or substitution
  Do you want to proceed?
  ```

- a question written to `reports/question-<name>.md` with a heredoc and `cat … | bnt post question 2>&1 | tail -3`
  in the same command. The prompt was `This command requires approval`.

While the lead waits on the prompt, the job does not move. The issue suggests a line in the lead guides.

## Decision

`bnt hook pre-tool` denies a lead's Bash command that writes a file with an output redirection (`>`, `>>`, `&>`,
`>|`, in any simple command of the line), and the deny reason says the fix: write the file with the Write tool, then
run the `bnt` command with its path (`pretool::lead_file_write`, next to `lead_bg_wait`). Destinations under `/dev/`
and duplications such as `2>&1` and `>&2` pass, and so does a heredoc fed to a command with no redirection to a file.
The lead is found the same way as for `lead_bg_wait`. Workers, reviewers and the banto are not changed.

This follows "Deterministic first" in AGENTS.md: the deny comes back at once, before Claude Code asks, and carries
the rule, so no guide line is added.

## Options not chosen

- Only a guide line, as the issue suggests: an agent can forget prose, and the cost of forgetting is a stopped job.
- Deny for workers and reviewers too: their stops were not reported, and they have their own write checks.

## Unverified

- Whether Claude Code would also prompt on a plain redirection to a literal path (the hook denies those too).
- That the deny reason is enough for the lead to switch to the Write tool in a real run.
