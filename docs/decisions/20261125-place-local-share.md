# bnt's place moves to ~/.local/share/banto

Date: 2026-11-25. PR: none (stage 16 of the staged build, committed to main)

This changes the place kept in `docs/decisions/20261125-agent-adapter.md` ("Kept as they are: `~/.claude/banto/`")
and its option not chosen "Moving bnt's place out of `~/.claude/banto/`".

## Context

`bnt` kept its binary links, `bnt-rollback`, the role guides, the plugin and the sdk-host entry in `~/.claude/banto/`,
inside the settings folder of Claude Code, while `releases/` was already in `~/.local/share/banto/`. The owner asked
that banto not assume Claude Code, and chose to move the place and to leave no compatibility symlink at the old path.
Without a symlink, everything that names the old path breaks: the running sessions (their guides and hooks name it),
the plugin's marketplace (Claude Code keeps the root it was added from), the `bnt` hooks in `~/.claude/settings.json`,
and a rollback to a version from before the move (it looks for its parts there).

## Decision

- The place is `~/.local/share/banto/`: `bin/bnt`, `bin/bnt-stats`, `bin/bnt-rollback`, the guides (`*.md`),
  `plugin/`, `sdk-host/bin/bnt-sdk-host` and `releases/`. `names::DOCS_DIR_REL`, `BIN_LINK_REL`, `ROLLBACK_REL`,
  `SDK_HOST_REL`, the plugin root of the Claude adapter, `share/plugin/hooks/hooks.json`, the scripts, the sdk-host
  and the guides name it. `names::OLD_PLACE_REL` (`.claude/banto`) is read only by the move and doctor.
- `bnt self install` moves it when `~/.claude/banto` still holds something `bnt` made there (when only the user's
  files are left, it moves nothing again: it only lists them, and doctor reports NG):
  - the plugin step runs `bnt hook install-plugin --moved`: Claude Code's `claude plugin marketplace remove banto`
    (which also removes the plugin installed from it), then `marketplace add` from the new root and `plugin install`;
  - after the switch it removes from the old place only what `bnt` made there (the parts above, the plugin file by
    file, the guide names that some version shipped, and the `.tmp.`, `.new.` and `.old.` leftovers of a stopped
    install), then the folders that became empty by it. Anything else stays; the install prints the list and a fix line, and `bnt doctor` reports NG while
    `~/.claude/banto` is there (so the post-install doctor makes the install exit 5). A symlink or a file at the old
    path is left as it is;
  - the current version for the version checks and history comes from the old link when the new one is missing;
  - `bnt hook sync-settings` (and doctor) take the `bnt` hooks of both heads out of settings.json;
  - the last line of the install says to restart the running banto, leads and workers.
  The next install finds nothing at the old path and moves nothing.
- `bnt-rollback` refuses a version from before the move: when the saved `plugin/hooks/hooks.json` of the version does
  not run `$HOME/.local/share/banto/bin/bnt hook`, it exits 1 before it switches anything, and points at the steps in
  `docs/how-to/update-and-rollback.md`. Those steps go back by hand: remove the marketplace, run that version's own
  `bnt self install` (with an install approval), and remove the parts of the new place.
- `scripts/install.sh` reads the current version from the old link too when the new one is missing.

### Guide changes

| guide | what changed | why it is not a command, a hook or a check |
|---|---|---|
| every guide in `share/docs/` | the absolute path of `bnt` and of the guides is `~/.local/share/banto/…` | only the path; the rules do not change. The guides name the absolute path so that another `bnt` on PATH does not run, and that path moved |

## Options not chosen

- A compatibility symlink `~/.claude/banto` → `~/.local/share/banto`: the running sessions and an old rollback would
  go on working, but the owner chose not to keep a `bnt` place inside Claude Code's folder.
- Leave the place in `~/.claude/banto/`: the place of `bnt` would still assume Claude Code.
- Make `bnt-rollback` rebuild the old place for an old version: a version in `releases/` does not keep its
  `bnt-rollback`, and its own `bnt self install` already knows its layout and runs the approval gate, so the rollback
  stops with a clear message instead of rebuilding half of it.
- Move only what `bnt` knows and leave the old folder: a session or a script that names the old path would run an old
  `bnt` without anyone seeing it; doctor's NG makes it seen.

## Unverified

- `claude plugin marketplace remove` of a real Claude Code: only the fake claude of the tests was run. Third-party
  guides say it removes the plugins installed from that marketplace; if a real one keeps the plugin, the
  `plugin install` after `marketplace add` is what the step relies on.
- A real move of an author's install. It was run by hand once in a throwaway HOME with a real stage 15 build, the fake
  claude and a fake node: the stage 15 install, the move by this version, the refused rollback, the way back by hand
  (with the old version's own `bnt self install`) and the move again, each with the expected folders and marketplace
  root.
- Running sessions across the move were not tried: they are told to restart.
