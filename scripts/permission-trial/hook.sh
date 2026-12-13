#!/bin/bash
# The hook of the permission trial (docs/contributing/permission-trial.md). It keeps the JSON it gets and gives the
# answer its scene asks for.
# Usage: hook.sh <record dir> <tag> <action> <seconds> <expect file>
#   tag          the start of the record names: pre, perm, perm2, post, postfail, denied, notif
#   action       none     wait, then answer nothing
#                allow    wait, then allow
#                deny     wait, then deny
#                pair     allow after 60 s when the target is first.txt, else after 20 s
#                session  allow, with an allow rule for this session
#                fail     exit 1
#                pre-ask  (PreToolUse) ask for a permission
#   expect file  the commands and paths of the scene, one a line. Only these are allowed or denied. When the scene is
#                over, a file with .over after the same name is there: a hook that still waits ends without a word.
# One line of hook.log: <time> TAB <hook id> TAB <what> TAB <time in ms>
set -u
dir=$1 tag=$2 act=$3 sec=$4 expect=$5
id="$tag-$(date +%H%M%S)-$$"

say() {
  printf '%s\t%s\t%s\t%s\n' "$(date +%H:%M:%S)" "$id" "$*" "$(jq -n 'now*1000|floor')" >> "$dir/hook.log"
}

for s in TERM INT HUP PIPE; do
  # shellcheck disable=SC2064 # $s must be the signal of this round
  trap "say signal $s; exit 143" "$s"
done

input="$dir/$id.input.json"
cat > "$input"
tool=$(jq -r '.tool_name // "-"' "$input")
command=$(jq -r '.tool_input.command? // .tool_input.file_path? // ""' "$input")
case $command in
  *first.txt*) target=first ;;
  *second.txt*) target=second ;;
  *) target=- ;;
esac
if [ "$act" = pair ]; then
  # two subagents may start some 10 s apart: both hooks must still wait at once, and the second must answer first
  case $target in first) sec=60 ;; *) sec=20 ;; esac
fi
say "start act=$act sec=$sec tool=$tool target=$target"
# the names (never the values) of variables that run.sh should have removed
env | cut -d= -f1 | grep -E '^(BANTO_|HC_TERMINAL_ID$)' | sort > "$dir/$id.env-names.txt"

# one tick a second: the last one shows how long the hook lived, also when it was killed without a word
SECONDS=0
while [ "$SECONDS" -lt "$sec" ]; do
  sleep 1
  if [ ! -e "$expect" ] || [ -e "$expect.over" ]; then exit 0; fi
  echo "$SECONDS" >> "$dir/$id.ticks"
done

case $act in
  allow|pair|deny|session)
    if [ -z "$command" ] || ! grep -qxF -- "$command" "$expect"; then
      say "end no answer (not a command of this scene)"
      exit 0
    fi ;;
esac
case $act in
  allow|pair)
    act=allow
    out='{"hookSpecificOutput":{"hookEventName":"PermissionRequest","decision":{"behavior":"allow"}}}' ;;
  deny)
    out='{"hookSpecificOutput":{"hookEventName":"PermissionRequest","decision":{"behavior":"deny","message":"TRIAL-DENY the trial hook said no"}}}' ;;
  session)
    out='{"hookSpecificOutput":{"hookEventName":"PermissionRequest","decision":{"behavior":"allow","updatedPermissions":[{"type":"addRules","rules":[{"toolName":"Bash","ruleContent":"touch sess-*"}],"behavior":"allow","destination":"session"}]}}}' ;;
  pre-ask)
    out='{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"ask","permissionDecisionReason":"TRIAL-REASON the trial hook asks for a permission"}}' ;;
  fail)
    say "end exit=1"
    echo "the trial hook fails on purpose" >&2
    exit 1 ;;
  *)
    say "end no answer"
    exit 0 ;;
esac
printf '%s\n' "$out"
say "end answered=$act"
