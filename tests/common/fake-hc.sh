#!/bin/sh
# The directory (the Sandbox) comes from the script's own path, following symlinks. Embedding the path would change
# the text with every test, and macOS checks a new executable by its content on the first exec (about 0.2 s each).
#
# A terminal's status is one word in hc-status/<terminal> (no file = not_found): idle, working, blocked, finished, or
# racy (get says idle, send gets status_mismatch), hang (get never returns), slow (get says idle, send is accepted
# after 1 s), idledone (get says idle, send finds the turn already done: exit 10), trustblocked (blocked on the
# trust screen), nostatus and starting (live with a null status), unreported (reported false), reportedidle
# (reported true, idle). get's labels come from hc-labels/<terminal> (JSON, default {}; run writes its --label
# values there), and its foreground (the program in front) from hc-foreground/<terminal> (JSON, default null). As the
# real hc, get gives the time of the state: finished_ms of a finished terminal and status_ms of a live one with a plain
# status word (idle, working, blocked, done) are when hc-status/<terminal> was written. Every call goes to hc-calls.log and every accepted send to hc-sent.log (terminal<TAB>text).
# read shows hc-screen/<terminal>, else Claude Code with a suggestion or a typed text, else (a live terminal) Claude
# Code with an empty input box.
# A trust screen (one with "Yes, I trust this folder") has a selection, in hc-trust-sel/<terminal> (no file = "No,
# exit", where the real one starts): read marks the selected choice with "❯ ", down moves it (wrapping), and enter
# on "Yes" trusts while enter on "No, exit" quits to the shell with Claude Code's words (status null).
# While hc-send-hold exists, send writes hc-send-hold.ready and waits until the file goes (up to 60 s) before it types.
# events prints an empty snapshot, then hc-events.jsonl, then a heartbeat each second (30 of them); while
# hc-events.live exists, it also prints the lines of hc-events.push as soon as they are there, and kill and rm put
# there the lines the real hc (0.1.23) gives for them: finished and removed, with only the address (hc-address/<terminal>,
# else the name) and no state or name in data.
p=$0
while [ -L "$p" ]; do l=$(readlink "$p"); case $l in /*) p=$l ;; *) p=${p%/*}/$l ;; esac; done
D=${p%/*}
echo "$*" >> "$D/hc-calls.log"
cmd=$1; shift
st() { cat "$D/hc-status/$1" 2>/dev/null || echo none; }
lb() { cat "$D/hc-labels/$1" 2>/dev/null || echo '{}'; }
fg() { cat "$D/hc-foreground/$1" 2>/dev/null || echo null; }
# hc's own time of the state (status_ms, finished_ms): when the status word was written, the mtime of hc-status/<terminal> in ms
at() { perl -MTime::HiRes=stat -e 'printf "%d", (stat $ARGV[0])[9] * 1000' "$D/hc-status/$1"; }
# write the state file ($1) under another name (.<name>.<pid>.tmp, which ls's * does not match) and mv it in, so a
# reader never sees a half-written file
put() { tmp="${1%/*}/.${1##*/}.$$.tmp"; printf '%s' "$2" > "${tmp}" && mv -f "${tmp}" "$1"; }
# an event line of type $2 with data $3 about terminal $1 into hc-events.push (live mode only), as the real hc gives it
event() {
  [ -f "$D/hc-events.live" ] || return 0
  a=$(cat "$D/hc-address/$1" 2>/dev/null || echo "$1")
  printf '{"jsonrpc":"2.0","method":"event","params":{"data":%s,"seq":2,"terminal":"%s","type":"%s"}}\n' "$3" "$a" "$2" \
    >> "$D/hc-events.push"
}
# whether to drop a key: the count file $1 is there (one less, removed at 0)
drop() {
  [ -f "$1" ] || return 1
  n=$(cat "$1"); n=${n:-1}
  if [ "${n}" -gt 1 ]; then put "$1" "$((n - 1))"; else rm -f "$1"; fi
}
case $cmd in
  --version) echo 'hc 0.1.21' ;;
  schema) echo '{"openrpc":"1.2.6","methods":[{"name":"events.subscribe"},{"name":"terminal.send"}]}' ;;
  get)
    t=$1; s=$(st "$t")
    case $s in
      none) echo '{"error":{"kind":"not_found","message":"no terminal"}}' >&2; exit 3 ;;
      finished) printf '{"name":"%s","state":"finished","finished_ms":%s,"status":null}\n' "$t" "$(at "$t")" ;;
      hang) sleep 5 ;;
      # nostatus: a live terminal that does not report to hc
      # unreported: a claude that settled not to report its status
      unreported) printf '{"name":"%s","state":"live","finished_ms":null,"reported":false,"status":null,"labels":%s}\n' "$t" "$(lb "$t")" ;;
      # reportedidle: a claude that reports its status itself
      reportedidle) printf '{"name":"%s","state":"live","finished_ms":null,"reported":true,"status":{"app":"claude-code","state":"idle"},"labels":%s}\n' "$t" "$(lb "$t")" ;;
      starting|nostatus) printf '{"name":"%s","state":"live","finished_ms":null,"status":null,"foreground":%s,"labels":%s}\n' "$t" "$(fg "$t")" "$(lb "$t")" ;;
      # Claude Code 2.1.326 reports blocked (kind permission, msg "trust this folder") while the trust screen is up
      trustblocked) printf '{"name":"%s","state":"live","finished_ms":null,"status":{"app":"claude-code","kind":"permission","msg":"trust this folder","state":"blocked"},"labels":%s}\n' "$t" "$(lb "$t")" ;;
      # question: blocked on a question of the agent, not on a permission
      question) printf '{"name":"%s","state":"live","finished_ms":null,"status":{"app":"claude-code","kind":"question","state":"blocked"},"labels":%s}\n' "$t" "$(lb "$t")" ;;
      racy|slow|idledone) printf '{"name":"%s","state":"live","finished_ms":null,"status":{"state":"idle"},"labels":%s}\n' "$t" "$(lb "$t")" ;;
      *) printf '{"name":"%s","state":"live","finished_ms":null,"status":{"state":"%s"},"status_ms":%s,"foreground":%s,"labels":%s}\n' "$t" "$s" "$(at "$t")" "$(fg "$t")" "$(lb "$t")" ;;
    esac ;;
  send)
    want=
    while [ $# -gt 0 ]; do
      case $1 in --if) want=$2; shift 2 ;; --json|--force) shift ;; *) break ;; esac
    done
    t=$1; text=$2
    if [ -f "$D/hc-send-hold" ]; then
      : > "$D/hc-send-hold.ready"
      i=0
      while [ -f "$D/hc-send-hold" ] && [ $i -lt 1200 ]; do sleep 0.05; i=$((i + 1)); done
    fi
    s=$(st "$t")
    [ "$s" = slow ] && { sleep 1; s=idle; }
    case $s in
      none) echo '{"error":{"kind":"not_found"}}' >&2; exit 3 ;;
      finished) echo '{"error":{"kind":"finished"}}' >&2; exit 11 ;;
      blocked) echo '{"error":{"kind":"blocked"}}' >&2; exit 9 ;;
    esac
    if [ -n "$want" ] && [ "$s" != "$want" ]; then
      # the same form as the real hc 0.1.21 (one line on stderr, exit 10)
      [ "$s" = racy ] && s=working
      # get said idle, but by the time of send the turn had ended (done from now on)
      [ "$s" = idledone ] && { s="done"; put "$D/hc-status/$t" "done"; }
      printf '{"error":{"hint":"nothing was typed","kind":"status_mismatch","message":"%s is %s, not %s"}}\n' "$t" "$s" "$want" >&2
      exit 10
    fi
    # like the real hc: paste after the text left in the input box (hc-input/<terminal>) and press Enter, so the
    # joined text is sent
    pre=$(cat "$D/hc-input/$t" 2>/dev/null)
    rm -f "$D/hc-input/$t"
    # a suggestion is replaced by the pasted text (it is not sent)
    rm -f "$D/hc-suggest/$t"
    printf '%s	%s%s
' "$t" "$pre" "$text" >> "$D/hc-sent.log"
    printf '{"turn":1,"status":"%s","started":true}\n' "$s" ;;
  ls)
    # live terminals (an hc-status that is not finished) that match one --label k=v. With --all, finished terminals
    # are listed too, with hidden_finished as the real hc does (0, since none is left out)
    want=; all=
    while [ $# -gt 0 ]; do
      case $1 in --label) want=$2; shift 2 ;; --all) all=1; shift ;; *) shift ;; esac
    done
    k=${want%%=*}; v=${want#*=}
    out=
    for f in "$D"/hc-status/*; do
      [ -f "$f" ] || continue
      t=$(basename "$f"); s=$(cat "$f")
      if [ -n "$want" ]; then
        grep -q "\"$k\":\"$v\"" "$D/hc-labels/$t" 2>/dev/null || continue
      fi
      if [ "$s" = finished ]; then
        [ -n "$all" ] || continue
        out="$out${out:+,}{\"address\":\"$t\",\"name\":\"$t\",\"state\":\"finished\",\"exit_code\":0,\"reason\":\"exited\"}"
      else
        out="$out${out:+,}{\"address\":\"$t\",\"name\":\"$t\",\"state\":\"live\"}"
      fi
    done
    if [ -n "$all" ]; then
      printf '{"hidden_finished":0,"terminals":[%s]}\n' "$out"
    else
      printf '{"terminals":[%s]}\n' "$out"
    fi ;;
  run)
    # write the arguments one per line to hc-run.<n>.args and make the --name terminal idle; put writes the file whole,
    # so a test that sees hc-run.<n>.args never reads it half written
    n=0
    for f in "$D"/hc-run.*.args; do [ -f "$f" ] && n=$((n + 1)); done
    put "$D/hc-run.$n.args" "$(printf '%s\n' "$@")"
    name=; htab=; hspace=; labels=
    while [ $# -gt 0 ]; do
      case $1 in
        --name) name=$2; shift 2 ;;
        --label)
          case $2 in __HERDR_TAB__=*) htab=${2#*=} ;; __HERDR_SPACE__=*) hspace=${2#*=} ;; esac
          labels="$labels${labels:+,}\"${2%%=*}\":\"${2#*=}\""
          shift 2 ;;
        --) break ;;
        *) shift ;;
      esac
    done
    # like the Herdr app, make the tab when both the space and the tab labels are there (not with herdr-no-tab)
    [ -n "$htab" ] && [ -n "$hspace" ] && [ ! -f "$D/herdr-no-tab" ] && echo "$htab" >> "$D/herdr-tabs"
    [ -f "$D/hc-run-fail" ] && { echo '{"error":{"kind":"spawn_failed"}}' >&2; exit 5; }
    rs=$(cat "$D/hc-run-status" 2>/dev/null || echo idle)
    [ -n "$name" ] && put "$D/hc-status/$name" "$rs"
    # a new terminal: the program in front is the started one (no hc-foreground)
    [ -n "$name" ] && rm -f "$D/hc-foreground/$name"
    # like the real hc, get shows the labels the terminal was started with
    [ -n "$name" ] && { mkdir -p "$D/hc-labels"; put "$D/hc-labels/$name" "{$labels}"; }
    [ -n "$name" ] && [ -f "$D/hc-run-screen" ] && { mkdir -p "$D/hc-screen"; cp "$D/hc-run-screen" "$D/hc-screen/$name"; }
    # the next screen after answering one (the trust screen, then the added-folder screen)
    [ -n "$name" ] && [ -f "$D/hc-run-screen2" ] && { mkdir -p "$D/hc-screen2"; cp "$D/hc-run-screen2" "$D/hc-screen2/$name"; }
    # call hc-on-run with the started command (the arguments after --), for tests that play the SessionStart hook
    [ -n "$name" ] && [ -x "$D/hc-on-run" ] && "$D/hc-on-run" "$@"
    printf '{"address":"t9","name":"%s"}\n' "$name" ;;
  kill)
    [ "$1" = --json ] && shift
    t=$1
    [ -x "$D/hc-on-kill" ] && "$D/hc-on-kill" "$t"
    [ -f "$D/hc-status/$t" ] || { echo '{"error":{"kind":"not_found"}}' >&2; exit 3; }
    put "$D/hc-status/$t" finished
    event "$t" finished "{\"exit_code\":null,\"finished_ms\":$(perl -MTime::HiRes=time -e 'printf "%d", time * 1000'),\"reason\":\"killed\",\"signal\":1}"
    echo '{}' ;;
  read)
    [ "$1" = --json ] && shift
    if [ -f "$D/hc-screen/$1" ]; then
      # mark the selected choice of a trust screen ("❯ " in place of the two spaces before it)
      if ! grep -q 'Yes, I trust this folder' "$D/hc-screen/$1"; then
        cat "$D/hc-screen/$1"
      elif [ "$(cat "$D/hc-trust-sel/$1" 2>/dev/null)" = yes ]; then
        sed -e 's/❯ No, exit/  No, exit/' -e 's/  Yes, I trust this folder/❯ Yes, I trust this folder/' "$D/hc-screen/$1"
      else
        sed -e 's/❯ Yes, I trust this folder/  Yes, I trust this folder/' -e 's/  No, exit/❯ No, exit/' "$D/hc-screen/$1"
      fi
    elif [ -f "$D/hc-suggest/$1" ]; then
      # a Claude Code suggestion (dim text); hc read shows it after ❯ like typed text
      printf '⏺ ok\n\n─────────────\n❯ %s\n─────────────\n  ⏵⏵ auto mode on (shift+tab to cycle)\n' "$(cat "$D/hc-suggest/$1")"
    elif [ -f "$D/hc-input/$1" ]; then
      # the bottom of the Claude Code screen (the input box is the ❯ line between two rules)
      printf '⏺ ok\n\n─────────────\n❯ %s\n─────────────\n  ⏵⏵ auto mode on (shift+tab to cycle)\n' "$(cat "$D/hc-input/$1")"
    elif [ -f "$D/hc-status/$1" ] && [ "$(st "$1")" != finished ]; then
      # a live terminal shows Claude Code with an empty input box (hc-screen/<terminal> replaces it: a shell, a prompt)
      printf '⏺ ok\n\n─────────────\n❯ \n─────────────\n  ⏵⏵ auto mode on (shift+tab to cycle)\n'
    fi
    echo '' ;;
  keys)
    [ "$1" = --json ] && shift
    t=$1; shift
    # ctrl+u clears the input box and keeps the status, like the real one
    [ "$*" = ctrl+u ] && [ -f "$D/hc-input/$t" ] && put "$D/hc-input/$t" ""
    # The keys one by one, on a confirmation screen (trust, added folder). Enter on the answer ("Yes" on the trust
    # screen; any on the added-folder screen, whose down is not modeled) shows the next screen (hc-screen2/<terminal>)
    # with a null status (starting) when there is one, else clears the screen and goes idle. hc-keys-ignore holds a
    # count of enters to drop first (keys that arrived before the screen took input), hc-down-ignore the same for the
    # downs on the trust screen (Claude Code 2.1.335 loses either right after the prompt shows); one less each time,
    # removed at 0
    for k in "$@"; do
      scr="$D/hc-screen/$t"
      if grep -q 'Adding a new directory:' "$scr" 2>/dev/null; then kind=add
      elif grep -q 'Yes, I trust this folder' "$scr" 2>/dev/null; then kind=trust
      else continue; fi
      sel=$(cat "$D/hc-trust-sel/$t" 2>/dev/null || echo no)
      case $k in
        down)
          [ "${kind}" = trust ] || continue
          drop "$D/hc-down-ignore" && continue
          mkdir -p "$D/hc-trust-sel"
          if [ "${sel}" = yes ]; then put "$D/hc-trust-sel/$t" no; else put "$D/hc-trust-sel/$t" yes; fi ;;
        enter)
          drop "$D/hc-keys-ignore" && continue
          rm -f "$D/hc-trust-sel/$t"
          if [ "${kind}" = trust ] && [ "${sel}" != yes ]; then
            put "${scr}" "Claude Code didn't start because this folder isn't trusted.
% "
            put "$D/hc-status/$t" nostatus
          elif [ -f "$D/hc-screen2/$t" ]; then
            mv -f "$D/hc-screen2/$t" "${scr}"; put "$D/hc-status/$t" starting
          else
            rm -f "${scr}"; put "$D/hc-status/$t" idle
          fi ;;
      esac
    done
    echo '{}' ;;
  rm)
    [ "$1" = --json ] && shift
    rm -f "$D/hc-status/$1"
    event "$1" removed '{}'
    echo '{}' ;;
  events)
    # keep the pid of the caller (the watcher), which subscribes only after its first check, and its own (a test
    # checks that it is gone after the caller returned)
    echo "$PPID" >> "$D/hc-events.pids"
    echo "$$" >> "$D/hc-events.self"
    echo '{"channel":null,"seq":1,"terminals":[]}'
    [ -f "$D/hc-events.jsonl" ] && cat "$D/hc-events.jsonl"
    i=0
    while [ $i -lt 30 ]; do
      if [ -f "$D/hc-events.live" ]; then
        # live mode: the lines a test puts in hc-events.push go out within about 20 ms (taken by a rename, so once)
        j=0
        while [ $j -lt 50 ]; do
          if mv "$D/hc-events.push" "$D/hc-events.push.$$" 2>/dev/null; then
            cat "$D/hc-events.push.$$" || exit 0
            rm -f "$D/hc-events.push.$$"
          fi
          sleep 0.02
          j=$((j + 1))
        done
      else
        sleep 1
      fi
      echo '{"jsonrpc":"2.0","method":"heartbeat","params":{"seq":1}}' || exit 0
      i=$((i + 1))
    done ;;
  *) exit 9 ;;
esac
