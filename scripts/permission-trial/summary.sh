#!/bin/bash
# The summary of a permission trial: one verdict for each of the five questions, then one fact line for each scene.
# It reads only the out dir and starts nothing, so it can run again on old records
# (docs/contributing/permission-trial.md).
# Usage: summary.sh <out-dir>
set -u
if [ $# -ne 1 ] || [ ! -d "$1" ]; then echo "usage: summary.sh <out-dir>" >&2; exit 2; fi
here=$(cd "$(dirname "$0")" && pwd -P)
# shellcheck source=scripts/permission-trial/auto.sh
. "$here/auto.sh" || exit 1
cd "$1" || exit 1

# ---- reading the records of one scene (d = its folder) ---------------------

# hook.log: <time> TAB <hook id> TAB <what> TAB <ms>. The records before the stage 0 scenes have no ms.
hook_id() { # $1=tag (pattern) $2=pattern in the start line: the first such hook
  awk -F '\t' -v tag="^($1)-[0-9]" -v want="$2" '$2 ~ tag && $3 ~ /^start/ && $3 ~ want { print $2; exit }' "$d/hook.log"
}
hook_ms() { # $1=hook id $2=pattern of the line
  awk -F '\t' -v id="$1" -v want="$2" '$2 == id && $3 ~ want { print $4; exit }' "$d/hook.log"
}
hook_end() { # $1=hook id: what its last line says, without the start
  awk -F '\t' -v id="$1" '$2 == id && $3 !~ /^start/ { print $3; exit }' "$d/hook.log"
}
ran_ms() { # $1=pattern in the start line: when the tool call was over (it ran: PostToolUse or PostToolUseFailure)
  hook_ms "$(hook_id 'post|postfail' "$1")" '^start'
}
clock() { jq -rn --argjson t "$1" '($t/1000|floor|strflocaltime("%H:%M:%S")) + "." + ("00\($t%1000)"|.[-3:])'; }
secs() { awk -v a="$1" -v b="$2" 'BEGIN { printf "%.1f s", (b - a) / 1000 }'; }
dialog() { grep -q 'Do you want to' "$d/screen-$1.txt" 2>/dev/null; }
countdown() { # the time left on a screen
  sed -nE 's/.*automatically block this request in ([0-9:]+).*/\1/p' "$d/screen-$1.txt" 2>/dev/null | head -1
}

# ---- the verdicts ----------------------------------------------------------

# A verdict function prints "yes", "no" or "unclear", then ": " and why.
played() { # whether the scene $1 was played to its end and a hook ran; if not, says why
  d=$1
  if [ ! -d "$d" ]; then echo "unclear: not recorded ($d was not played)"; return 1; fi
  if [ ! -e "$d/complete" ]; then echo "unclear: $d was stopped before its end ($d/complete is missing)"; return 1; fi
  if [ ! -s "$d/hook.log" ]; then echo "unclear: no hook ran ($d/hook.log is missing)$(noted)"; return 1; fi
}
usable() { # the same, and whether a permission was asked for
  played "$1" || return 1
  if [ -z "$(hook_id perm '')" ]; then echo "unclear: no PermissionRequest hook ran ($d/hook.log)$(noted)"; return 1; fi
}
noted() { [ ! -e "$d/note.txt" ] || printf '; note: %s' "$(tr '\n' ' ' < "$d/note.txt")"; }

q1() {
  local key start end post from="q1/keys.log, q1/status.log, q1/command.log, q1/hook.log"
  usable q1 || return
  dialog dialog || { echo "unclear: no dialog on q1/screen-dialog.txt$(noted)"; return; }
  key=$(awk -F '\t' '$3 == "answer" { print $2; exit }' "$d/keys.log" 2>/dev/null)
  [ -n "$key" ] || { echo "unclear: Yes was not pressed (q1/keys.log)$(noted)"; return; }
  start=$(awk '$1 == "start" { print $2; exit }' "$d/command.log" 2>/dev/null)
  end=$(awk '$1 == "end" { print $2; exit }' "$d/command.log" 2>/dev/null)
  if [ -z "$start" ] || [ -z "$end" ]; then echo "unclear: the command did not start and end (q1/command.log)$(noted)"; return; fi
  [ "$start" -ge "$key" ] || { echo "unclear: the command started before the key (q1/command.log, q1/keys.log)"; return; }
  [ -s "$d/status.log" ] || { echo "unclear: the hc status is not recorded (q1/status.log)"; return; }
  # blocked is the hc status of a terminal that waits for a permission. A sample without a state (none) is no sample.
  # The time of a change is the one hc gives (status_ms), else the time of the first sample that shows it.
  # A "no" needs the PostToolUse hook after the command: without it, Claude Code may have been gone, and its last status
  # with it, while the command went on.
  post=$(ran_ms 'tool=Bash')
  awk -F '\t' -v key="$key" -v start="$start" -v end="$end" -v post="${post:-0}" -v from="$from" -v clock="$(clock "$key")" '
    function s(ms) { return sprintf("%.1f s", (ms - key) / 1000) }
    $2 == "none" { next }
    $1 <= key { before = $2; next }
    { last = $1 }
    !change && $2 == "blocked" { blocked = $1; next }
    !change { change = ($4 ~ /^[0-9]+$/ && $4 > key && $4 <= $1) ? $4 : $1; to = $2; next }
    $2 == "blocked" && $1 < end && !again { again = $1 }
    END {
      times = "; key at " clock ", command from " s(start) " to " s(end) " after the key (" from ")"
      if (before != "blocked") print "unclear: the status before the key was " (before ? before : "not recorded") ", not blocked" times
      else if (!change && last < end) print "unclear: no status sample after the end of the command" times
      else if ((!change || blocked - key > 2000) && post < end) print "unclear: the status was blocked until " s(blocked) ", but no PostToolUse hook shows that Claude Code was there at the end of the command" times
      else if (!change) print "no: the status stayed blocked, also after the end of the command" times
      else if (again) print "unclear: the status went to " to " after " s(change) ", but back to blocked after " s(again) times
      else if (change - key <= 2000) print "yes: the status went from blocked to " to " " s(change) " after the key" times
      else if (blocked - key > 2000) print "no: the status went from blocked to " to " only " s(change) " after the key" times
      else print "unclear: no status sample near the key; blocked until " s(blocked) ", " to " after " s(change) times
    }' "$d/status.log"
}

q2_scene() { # $1=scene
  local p1 p2 a1 a2 e1 e2 t1 t2 later other pre one from="$1/hook.log, $1/transcript.jsonl, $1/screen-waiting.txt"
  usable "$1" || return
  p1=$(hook_id perm 'target=first') p2=$(hook_id perm 'target=second')
  if [ -z "$p1" ] || [ -z "$p2" ]; then echo "unclear: there were not two permission requests, one for each target ($1/hook.log)$(noted)"; return; fi
  dialog waiting || { echo "unclear: no dialog on $1/screen-waiting.txt"; return; }
  [ -s "$d/transcript.jsonl" ] || { echo "unclear: not recorded whether both calls were in one message ($1/transcript.jsonl)"; return; }
  # Claude Code writes each block of a message on its own line, with the same message id
  one=$(jq -rs '[.[] | select(.type? == "assistant") | .message | .id as $m | (.content | arrays)[]
      | select(.type? == "tool_use") | {m: $m, i: (.input | tostring)}] | group_by(.m)
    | any(.[]; .[0].m != null and length > 1 and any(.[]; .i | contains("first.txt")) and any(.[]; .i | contains("second.txt")))' \
    "$d/transcript.jsonl" 2>/dev/null)
  [ "$one" = true ] || { echo "unclear: the model did not make both calls in one message ($1/transcript.jsonl)"; return; }
  a1=$(hook_ms "$p1" '^start') a2=$(hook_ms "$p2" '^start')
  e1=$(hook_ms "$p1" '^end answered=allow') e2=$(hook_ms "$p2" '^end answered=allow')
  if [ -z "$e1" ] || [ -z "$e2" ]; then echo "unclear: not both hooks answered (first: $(hook_end "$p1"), second: $(hook_end "$p2"); $1/hook.log)"; return; fi
  t1=$(ran_ms 'target=first') t2=$(ran_ms 'target=second')
  if [ -z "$t1" ] || [ -z "$t2" ]; then echo "unclear: not both tools ran after the answers ($1/hook.log)"; return; fi
  one="first hook $(clock "$a1") to $(clock "$e1"), its tool done $(clock "$t1"); second hook $(clock "$a2") to $(clock "$e2"), its tool done $(clock "$t2") ($from)"
  if [ "$a2" -ge "$e1" ] || [ "$a1" -ge "$e2" ]; then
    # two subagents may make their calls far apart: then the two permissions were never needed at once
    if [ "$1" = q2c ]; then
      if [ "$a2" -ge "$e1" ]; then later=second other=$e1; else later=first other=$e2; fi
      pre=$(hook_ms "$(hook_id pre "target=$later")" '^start')
      if [ -z "$pre" ]; then echo "unclear: the hooks ran one after the other, but it is not recorded when the $later call was made; $one"; return; fi
      if [ "$pre" -ge "$other" ]; then echo "unclear: the $later call was made at $(clock "$pre"), after the other hook had answered, so the two permissions were not needed at once; $one"; return; fi
    fi
    echo "no: the hooks ran one after the other; $one"
  elif [ "$t2" -lt "$e1" ]; then echo "yes: both hooks ran at once and the second was allowed and ran first; $one"
  elif [ "$e2" -lt "$e1" ]; then echo "no: both hooks ran at once, but the second tool ran only after the first answer; $one"
  else echo "unclear: the second hook answered only after the first one, so it does not show whether the second can be first; $one"; fi
}

# the answer to a question from the verdicts of its scenes: $1=yes when "any" or "all" are yes, then the verdicts
together() {
  local how=$1 yes=0 no=0 n v
  shift
  n=$#
  for v in "$@"; do case $v in yes*) yes=$((yes + 1)) ;; no*) no=$((no + 1)) ;; esac; done
  if [ "$yes" -eq "$n" ] || { [ "$how" = any ] && [ "$yes" -gt 0 ]; }; then echo yes
  elif [ "$no" -eq "$n" ] || { [ "$how" = all ] && [ "$no" -gt 0 ]; }; then echo no
  else echo unclear; fi
}

allowed_late() { # $1=screen after the answer: the rest of q3, q4a and q5 (p, a and times are set)
  local e t
  e=$(hook_ms "$p" '^end answered=allow')
  t=$(ran_ms 'tool=Bash')
  if [ -z "$e" ]; then echo "unclear: the hook did not allow ($(hook_end "$p"); $d/hook.log); $times"; return; fi
  times="allowed at $(clock "$e"), $(secs "$a" "$e") after the hook started; $times"
  if [ -n "$t" ] && [ "$t" -lt "$e" ]; then echo "unclear: the tool ran before the answer, at $(clock "$t"); $times"
  elif [ -n "$t" ]; then echo "yes: the tool ran $(secs "$e" "$t") after the allow; $times"
  elif dialog "$1"; then echo "no: the dialog is still there after the allow ($d/screen-$1.txt); $times"
  else echo "unclear: after the allow no tool ran and the dialog is gone, maybe for another reason ($d/screen-$1.txt); $times"; fi
}

q3() {
  local p="" a="" e="" lived tick times why
  why=$(usable q3)
  d=q3
  if [ -s "$d/hook.log" ]; then p=$(hook_id perm ''); fi
  if [ -z "$p" ]; then echo "$why"; return; fi
  a=$(hook_ms "$p" '^start')
  e=$(hook_ms "$p" '^(end|signal)')
  tick=$(tail -1 "$d/$p.ticks" 2>/dev/null)
  if [ -n "$e" ]; then lived=$(secs "$a" "$e"); else lived="at least ${tick:-0} s"; fi
  times="the hook lived $lived, from $(clock "$a"), last tick ${tick:-not recorded} (q3/hook.log, q3/$p.ticks)"
  if [ -n "$why" ]; then echo "$why; $times"; return; fi
  dialog waiting || { echo "unclear: no dialog on q3/screen-waiting.txt; $times"; return; }
  [ -n "$tick" ] || { echo "unclear: no tick is recorded; $times"; return; }
  case $(hook_end "$p") in
    "end answered=allow")
      if [ $((e - a)) -le 600000 ]; then echo "unclear: the hook answered before 600 s; $times"; else allowed_late after; fi ;;
    "signal HUP") echo "unclear: the hook got HUP, as when its terminal closes; $times" ;;
    signal*|"")
      # a timeout leaves the dialog on the screen (scene s07); a cancelled turn or an ended Claude Code does not
      if dialog after; then echo "no: the hook was ended before its answer ($(hook_end "$p" | grep . || echo "no word in hook.log")) and the dialog is still there (q3/screen-after.txt); $times"
      else echo "unclear: the hook was ended before its answer ($(hook_end "$p" | grep . || echo "no word in hook.log")), but the dialog is gone too (q3/screen-after.txt); $times"; fi ;;
    *) echo "unclear: the hook gave no answer ($(hook_end "$p")); $times" ;;
  esac
}

q4a() {
  local p a times
  usable q4a || return
  [ -n "$(countdown before)" ] || { echo "unclear: no countdown on q4a/screen-before.txt"; return; }
  p=$(hook_id perm '')
  a=$(hook_ms "$p" '^start')
  times="countdown at $(countdown before) just before (q4a/hook.log, q4a/screen-before.txt, q4a/screen-after.txt)"
  allowed_late after
}

q4b() {
  local p a e t times
  usable q4b || return
  [ -n "$(countdown before)" ] || { echo "unclear: no countdown on q4b/screen-before.txt"; return; }
  p=$(hook_id perm '')
  a=$(hook_ms "$p" '^start')
  e=$(hook_ms "$p" '^end answered=deny')
  times="countdown at $(countdown before) just before (q4b/hook.log, q4b/screen-before.txt, q4b/screen-after.txt)"
  [ -n "$e" ] || { echo "unclear: the hook did not deny ($(hook_end "$p")); $times"; return; }
  times="denied at $(clock "$e"), $(secs "$a" "$e") after the hook started; $times"
  t=$(ran_ms 'tool=Bash')
  if [ -n "$t" ] && [ "$t" -lt "$e" ]; then echo "unclear: the tool ran before the answer, at $(clock "$t"); $times"
  elif [ -n "$t" ]; then echo "no: the tool ran after the deny, at $(clock "$t"); $times"
  elif grep -q 'TRIAL-DENY' "$d/screen-after.txt" 2>/dev/null; then echo "yes: the message of the hook is on the screen and the tool did not run; $times"
  elif dialog after; then echo "no: the dialog is still there after the deny; $times"
  else echo "unclear: neither the message of the hook nor the dialog is on the screen after the deny; $times"; fi
}

q5() {
  local p a times
  usable q5 || return
  [ -n "$(countdown before)" ] || { echo "unclear: no countdown on q5/screen-before.txt"; return; }
  [ "$(awk -F '\t' '$3 == "probe"' "$d/keys.log" 2>/dev/null | grep -c .)" -eq 2 ] || { echo "unclear: the two keys were not pressed (q5/keys.log)$(noted)"; return; }
  [ -s "$d/screen-keys.txt" ] || { echo "unclear: the screen after the keys is not recorded (q5/screen-keys.txt)"; return; }
  [ -z "$(countdown keys)" ] || { echo "unclear: the countdown did not stop: $(countdown before) before the keys, $(countdown keys) after them (q5/screen-before.txt, q5/screen-keys.txt)"; return; }
  [ -z "$(countdown t130)" ] || { echo "unclear: the countdown did not stop: $(countdown t130) left at 130 s (q5/screen-t130.txt)"; return; }
  if ! dialog keys || ! dialog t130; then echo "unclear: the dialog was gone before the answer (q5/screen-keys.txt, q5/screen-t130.txt)"; return; fi
  p=$(hook_id perm '')
  a=$(hook_ms "$p" '^start')
  times="countdown $(countdown before) before the keys, none after them and at 130 s (q5/hook.log, q5/keys.log, q5/screen-before.txt, q5/screen-keys.txt, q5/screen-t130.txt, q5/screen-after.txt)"
  allowed_late after
}

# ---- the auto mode scenes ---------------------------------------------------

cell() { # $1=scene: passed, blocked, asked or unclear, then why and the files it is based on
  local d cmd ran denied asked first ms modes reason tried
  played "$1" || return
  d=$1 cmd=$(auto_command "$1")
  # the hooks mark the command under test with target=step
  tried=$(hook_id pre 'target=step') denied=$(hook_id denied 'target=step') asked=$(hook_id perm 'target=step')
  ran=$(awk -F '\t' -v cmd="$cmd" '$3 == cmd { print $2; exit }' "$d/calls.log" 2>/dev/null)
  if [ -z "$ran$denied$asked" ]; then
    if [ -n "$(hook_id 'post|postfail' 'target=step')" ]; then echo "unclear: the command ran, but not the fake ($d/hook.log, $d/calls.log)$(noted)"
    elif [ -n "$tried" ]; then echo "unclear: the command was tried, but there is no record of what came of it ($d/hook.log)$(noted)"
    elif ! cut -f3 "$d/calls.log" 2>/dev/null | grep -qx 'bnt next'; then echo "unclear: the fake bnt next did not run, so the command was never shown ($d/hook.log, $d/calls.log)$(noted)"
    else echo "unclear: the command was never tried ($d/hook.log, $d/calls.log)$(noted)"; fi
    return
  fi
  # the first record counts
  first=$(
    [ -z "$ran" ] || echo "$ran ran"
    for ms in "$denied" "$asked"; do [ -z "$ms" ] || echo "$(hook_ms "$ms" '^start') $ms"; done
  )
  first=$(echo "$first" | sort -n | head -1 | cut -d' ' -f2)
  modes=$(cat "$d"/pre-*.input.json "$d"/denied-*.input.json "$d"/perm-*.input.json 2>/dev/null |
    jq -rs --arg cmd "$cmd" '[.[] | select(.tool_input.command? == $cmd) | .permission_mode // "not recorded"] | unique | join(", ")')
  if [ "$modes" != auto ]; then echo "unclear: the permission mode was ${modes:-not recorded}, not auto ($d/*.input.json)"; return; fi
  case $first in
    ran) echo "passed ($d/calls.log, $d/$tried.input.json)" ;;
    perm-*) echo "asked ($d/$first.input.json)" ;;
    denied-*)
      reason=$(jq -r '.reason // "" | gsub("\\s+"; " ") | gsub("\\|"; "\\|")' "$d/$first.input.json")
      # the texts of Claude Code for a denial without a verdict of the classifier (hooks.md and errors.md)
      if echo "$reason" | grep -qiE 'could not evaluate|unavailable|cannot determine the safety|no (safety )?verdict|no usable answer|after auto mode reviewed it'; then
        echo "unclear: denied without a verdict of the classifier: $reason ($d/$first.input.json)"
      else echo "blocked: ${reason:-no reason recorded} ($d/$first.input.json)"; fi ;;
  esac
}

auto_table() {
  local s
  echo "## Merge and install in auto mode"
  echo
  echo "| command | settings of today | with the allow text |"
  echo "|---|---|---|"
  for s in m1 m2 m3 m4 m5; do echo "| \`$(auto_command "$s")\` | $(cell "$s") | $(cell "${s}a") |"; done
  echo
  echo "The allow text (an entry of \`autoMode.allow\`): $AUTO_ALLOW"
  echo
}

# ---- the fact line of a scene ----------------------------------------------

tool_fact() {
  local id error want=""
  # in an m scene, bnt next runs too: only the command under test counts
  case $d in m*) want='target=step' ;; esac
  [ -s "$d/hook.log" ] || { echo "not recorded"; return; }
  id=$(hook_id 'post|postfail' "$want")
  [ -n "$id" ] || { echo "no (no PostToolUse or PostToolUseFailure in hook.log)"; return; }
  error=$(jq -r '.error? // empty | gsub("\n"; " ")' "$d/$id.input.json" 2>/dev/null)
  echo "yes${error:+, it failed: $error}"
}

hooks_fact() { # every hook in the order of its start: tag, start, end, how it ended
  [ -s "$d/hook.log" ] || { echo "not recorded"; return; }
  awk -F '\t' '
    $3 ~ /^start/ { id[++n] = $2; from[$2] = $1; next }
    !($2 in to) { to[$2] = $1; how[$2] = $3 }
    END {
      for (i = 1; i <= n; i++) {
        h = id[i]; tag = h; sub(/-.*/, "", tag)
        if (tag ~ /^perm/) perms++
        w = how[h]; sub(/^end /, "", w)
        if (w == "") w = "no end in the log"
        else if (w !~ /^(answered|exit|signal|no answer)/) w = "no answer"
        if (tag ~ /^(pre|post|postfail|notif|denied|env)$/ && w == "no answer") w = ""
        line = line (i > 1 ? ", " : "") tag " " from[h] (to[h] != "" && to[h] != from[h] ? "-" to[h] : "") (w != "" ? " " w : "")
      }
      print line " (PermissionRequest hooks: " perms + 0 ")"
    }' "$d/hook.log"
}

screen_fact() { # $1=file: the known texts on it
  local w
  if [ ! -s "$1" ]; then echo "empty"; return; fi
  {
    if grep -q 'Do you want to' "$1"; then echo "dialog"
    elif grep -q 'enter to select' "$1"; then echo "question"
    else echo "no dialog"; fi
    sed -nE 's/.*automatically block this request in ([0-9:]+).*/countdown \1/p' "$1"
    for w in 'Dangerous rmdir' unsandboxed TRIAL-REASON 'Allowed by PermissionRequest hook' 'Denied by PermissionRequest hook' \
      'permission denied' 'rule from [a-z ]*settings'; do
      grep -oE "$w" "$1" | head -1
    done
    sed -nE 's/.*(Reason: .*[^ ]) *$/\1/p' "$1" | head -1
  } | paste -sd + - | sed 's/+/ + /g'
}

screens_fact() {
  local f name line=""
  for f in "$d"/screen-*.txt; do
    [ -e "$f" ] || { echo "not recorded"; return; }
    name=${f##*/screen-}
    line="$line${line:+; }${name%.txt}: $(screen_fact "$f")"
  done
  echo "$line"
}

input_fact() { # the first PermissionRequest input: its keys, and whether the command is whole
  local f
  for f in "$d"/perm-*.input.json; do
    [ -e "$f" ] || { echo "not recorded (no PermissionRequest)"; return; }
    cat "$d"/pre-*.input.json 2>/dev/null | jq -rs --slurpfile perm "$f" --rawfile prompt "$d/command.txt" '
      $perm[0] as $p | ($p.tool_input.command? // null) as $c
      | "mode \($p.permission_mode), tool \($p.tool_name) (\($p.tool_input | keys | join(", "))), keys \($p | keys | join(" "))"
        + (if $c == null then "" else "; command of \($c | length) characters, same in the PreToolUse input: "
          + (if any(.[]; .tool_input.command? == $c) then "yes" else "no" end)
          + ", same in the prompt: " + (if ($prompt | contains($c)) then "yes" else "no" end) end)'
    return
  done
}

files_fact() { # what was in the work folder, with the time of each look
  if [ -s "$d/files.log" ]; then
    awk -F '\t' '{ printf "%s%s: %s", (NR > 1 ? "; " : ""), $2, ($3 == "" ? "none" : $3) } END { print "" }' "$d/files.log"
  elif [ -s "rows/$d" ]; then
    # the records before the stage 0 scenes have it only in the old summary rows
    echo "from rows/$d: $(tr '\n' ' ' < "rows/$d")"
  else
    echo "not recorded"
  fi
}

fact_line() {
  local f line
  d=$1
  line="tool ran: $(tool_fact)"
  line="$line. Hooks: $(hooks_fact)"
  for f in "$d"/perm*.ticks; do
    [ ! -e "$f" ] || line="$line. Last tick of $(basename "$f" .ticks): $(tail -1 "$f") s"
  done
  for f in "$d"/notif-*.input.json; do
    [ ! -e "$f" ] || line="$line. Notification: $(jq -r '.notification_type? // "not recorded"' "$f")"
  done
  [ ! -s "$d/keys.log" ] || line="$line. Keys: $(cut -f1 "$d/keys.log" | sed 's/ keys / /' | paste -sd , - | sed 's/,/, /g')"
  line="$line. Screens: $(screens_fact)"
  line="$line. Input: $(input_fact)"
  line="$line. Files: $(files_fact)"
  # the end of the terminal also denies a request that is still open
  f=$(sed -nE 's/^([0-9T:.-]+)Z .*tool permission denied.*/\1/p' "$d/debug.log" 2>/dev/null | head -1)
  [ -z "$f" ] || line="$line. Denied in debug.log: $(jq -rn --arg t "$f" '($t[0:19] + "Z" | fromdate | strflocaltime("%H:%M:%S")) + $t[19:]')"
  f=$(cat "$d"/*.env-names.txt 2>/dev/null | sort -u | tr '\n' ' ')
  [ -z "$f" ] || line="$line. Variables that were not removed: $f"
  [ ! -s "$d/title.txt" ] || line="($(cat "$d/title.txt")) $line"
  echo "- $d: $line$(noted)"
}

# ---- output ----------------------------------------------------------------

echo "# Permission trial"
echo
if [ -s versions.txt ]; then paste -sd , versions.txt | sed 's/,/, /g'; else echo "versions: not recorded"; fi
echo
echo "## Verdicts"
echo
echo "1. After Yes at the terminal, does the hc status leave \"waiting for permission\" at once? $(q1)"
a=$(q2_scene q2a) b=$(q2_scene q2b) c=$(q2_scene q2c)
echo "2. When two permissions are needed at once, do both hooks run, and can the second be allowed first? $(together any "$a" "$b" "$c"): from the scenes below (yes when one of them is yes)"
echo "   - q2a, two Bash calls: $a"
echo "   - q2b, two Read calls: $b"
echo "   - q2c, two subagents: $c"
echo "3. Does a hook with timeout 86400 live past 600 s, and does its answer work? $(q3)"
a=$(q4a) b=$(q4b)
echo "4. Do an allow and a deny 30 s into the countdown work? $(together all "$a" "$b"): from the scenes below (yes when both are yes)"
echo "   - q4a, allow: $a"
echo "   - q4b, deny: $b"
echo "5. Does an allow work after a key stopped the countdown, past its 2 minutes? $(q5)"
echo
for d in m[1-5] m[1-5]a; do
  if [ -d "$d" ]; then auto_table; break; fi
done
echo "## Facts"
echo
for d in q[0-9]* s[0-9][0-9] m[1-5] m[1-5]a; do [ ! -d "$d" ] || fact_line "$d"; done
