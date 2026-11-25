# Run the roles on Codex CLI

How to let leads, workers and reviewers run on the Codex CLI (`codex`) instead of Claude Code. The banto stays on
Claude Code. Only the terminal way is described: the roles run in `hc` terminals, as with Claude Code.

## What runs on codex

- Leads (in a terminal), workers and reviewers, also of scratch jobs.
- Not on codex: the banto, a lead on `--surface sdk` (exit 2), and `--mcp` and `--artifact` jobs (exit 13; `bnt` cannot
  read the MCP state of codex).

The gate is the same `bnt hook pre-tool` as for Claude Code. codex runs it only after you trust it once, so `bnt`
checks the gate before every start and stops when it is not alive.

## Set it up

1. Install codex so that `bnt` finds it: `BANTO_CODEX_BIN` (an absolute path), else `codex` on `PATH`, else
   `~/.local/bin/codex`. `bnt` starts it by that absolute path through your login shell.
2. Log in once: `codex login`. Check with `codex login status` (exit 0).
3. Run `bnt self install` (or install a newer version). When it finds codex, it adds the Codex plugin of `bnt` from
   `~/.local/share/banto/plugin` (`codex plugin marketplace add` and `codex plugin add banto@banto`). It does not touch
   your `~/.codex/hooks.json`; codex writes the plugin's own lines in its `config.toml`.
4. Start `codex` once in any folder, open `/hooks`, and trust the four `banto` hooks (SessionStart, PreToolUse,
   UserPromptSubmit and Stop). Then end codex. Do this again after an install that changed the hooks: the install
   says so in its last line.
5. Set the kind in the personal config, and the model if you want one other than codex's default:

   ```toml
   [agent]
   kind = "codex"
   # codex_model = "<a codex model>"
   ```

6. Run `bnt doctor`. It shows where codex is, the plugin for codex and the codex gate, and no NG. A warning
   reminds you that `bnt` cannot tell whether your trust is for the current hooks (step 4).

## When a start stops

`bnt start`, `bnt reopen`, `bnt worker` and `bnt reviewer` stop with exit 13 and name what is missing:

- `codex login`: step 2.
- the hooks feature is off with `--enable hooks`: update codex; it is not turned off in `requirements.toml`.
- the `bnt` hooks are not trusted: step 4. `bnt doctor` lists which events are missing.
- the SessionStart hook did not run in the new terminal: the terminal was stopped. Usually the trust is missing or
  out of date (step 4).

`bnt` never starts codex with `--dangerously-bypass-hook-trust`.
