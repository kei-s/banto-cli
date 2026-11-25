#!/bin/sh
# A fake codex. Each call appends its arguments to codex-calls.log. It never calls a model and never opens a real
# ~/.codex (tests point CODEX_HOME under the throwaway HOME). The directory comes from the script's own path, as in
# fake-gh.sh. The answers come from the environment:
#   FAKE_CODEX_LOGIN_EXIT  exit of `login status` (default 0; it prints an account line, which bnt must not show)
#   FAKE_CODEX_HOOKS       the effective state of the hooks line of `features list` (default true)
#   FAKE_CODEX_BNT         at a session start, play the SessionStart hook with this bnt (`bnt hook session-start`, as
#                          the trusted plugin hook would); without it the hook does not run (an untrusted hook)
# `plugin list` prints the plugin ids in codex-plugins (one per line); `plugin add <id>` adds one there after a
# `plugin marketplace add <root>` of a root with .agents/plugins/marketplace.json. Any other call is a session start:
# it writes its arguments one per line to codex-run.args and its environment to codex-run.env, then exits 0.
p=$0
while [ -L "$p" ]; do l=$(readlink "$p"); case $l in /*) p=$l ;; *) p=${p%/*}/$l ;; esac; done
D=${p%/*}
echo "$*" >>"$D/codex-calls.log"
case "$1 $2" in
  "login status")
    echo "Logged in as someone@example.invalid"
    exit "${FAKE_CODEX_LOGIN_EXIT:-0}" ;;
  "features list")
    printf 'apps                stable  true\n'
    printf 'hooks               stable  %s\n' "${FAKE_CODEX_HOOKS:-true}" ;;
  "plugin list")
    [ -f "$D/codex-plugins" ] && while read -r id; do printf '%s  installed\n' "${id}"; done <"$D/codex-plugins"
    : ;;
  "plugin marketplace")
    [ "$3" = add ] || { echo "fake codex: not faked: $*" >&2; exit 1; }
    [ -f "$4/.agents/plugins/marketplace.json" ] || { echo "no marketplace at $4" >&2; exit 1; }
    echo "$4" >"$D/codex-marketplace" ;;
  "plugin add")
    [ -f "$D/codex-marketplace" ] || { echo "plugin $3 not found in any marketplace" >&2; exit 1; }
    echo "$3" >>"$D/codex-plugins" ;;
  *)
    for a in "$@"; do printf '%s\n' "$a"; done >"$D/codex-run.args"
    env >"$D/codex-run.env"
    if [ -n "${FAKE_CODEX_BNT:-}" ]; then
      printf '%s' '{"session_id":"codex-session-1","source":"startup"}' | "${FAKE_CODEX_BNT}" hook session-start >/dev/null 2>&1
    fi ;;
esac
