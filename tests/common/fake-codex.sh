#!/bin/sh
# A fake codex. Each call appends its arguments to codex-calls.log. It never calls a model and never opens a real
# ~/.codex (tests point CODEX_HOME under the throwaway HOME). The directory comes from the script's own path, as in
# fake-gh.sh. The answers come from the environment:
#   FAKE_CODEX_LOGIN_EXIT  exit of `login status` (default 0; it prints an account line, which bnt must not show)
#   FAKE_CODEX_HOOKS       the effective state of the hooks line of `features list` (default true)
#   FAKE_CODEX_PLUGIN_ENABLED  the `enabled` of the installed plugins in `plugin list` (default true)
#   FAKE_CODEX_BNT         at a session start, play the SessionStart hook with this bnt (`bnt hook session-start`, as
#                          the trusted plugin hook would); without it the hook does not run (an untrusted hook)
# `plugin list --marketplace banto --json` prints the plugin ids in codex-plugins (one per line) as installed (and
# enabled unless FAKE_CODEX_PLUGIN_ENABLED says false); a list of all marketplaces is not faked (the real one fetches
# the remote catalog first). `plugin add <id>` adds one there after a `plugin marketplace add <root>` of a root with
# .agents/plugins/marketplace.json (a second add leaves one line, like the real one). Any other call is a session start:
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
    [ "$3 $4 $5" = "--marketplace banto --json" ] || { echo "fake codex: not faked: $*" >&2; exit 1; }
    sep=
    printf '{"installed":['
    [ -f "$D/codex-plugins" ] && while read -r id; do
      printf '%s{"pluginId":"%s","name":"%s","installed":true,"enabled":%s}' "${sep}" "${id}" "${id%@*}" \
        "${FAKE_CODEX_PLUGIN_ENABLED:-true}"
      sep=,
    done <"$D/codex-plugins"
    printf '],"available":[]}\n' ;;
  "plugin marketplace")
    [ "$3" = add ] || { echo "fake codex: not faked: $*" >&2; exit 1; }
    [ -f "$4/.agents/plugins/marketplace.json" ] || { echo "no marketplace at $4" >&2; exit 1; }
    echo "$4" >"$D/codex-marketplace" ;;
  "plugin add")
    [ -f "$D/codex-marketplace" ] || { echo "plugin $3 not found in any marketplace" >&2; exit 1; }
    # only builtins: the PATH of a test may have no grep
    [ -f "$D/codex-plugins" ] && while read -r id; do [ "${id}" = "$3" ] && exit 0; done <"$D/codex-plugins"
    echo "$3" >>"$D/codex-plugins" ;;
  *)
    for a in "$@"; do printf '%s\n' "$a"; done >"$D/codex-run.args"
    env >"$D/codex-run.env"
    if [ -n "${FAKE_CODEX_BNT:-}" ]; then
      printf '%s' '{"session_id":"codex-session-1","source":"startup"}' | "${FAKE_CODEX_BNT}" hook session-start >/dev/null 2>&1
    fi ;;
esac
