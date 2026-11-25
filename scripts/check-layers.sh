#!/bin/sh
# The layers check (a ratchet). The lower layer (every .rs under src/ except the entry layer src/cli.rs, src/cli/**,
# src/hook.rs, src/hook/**, src/guide.rs, src/guide/** and src/main.rs, src/lib.rs) should not use the entry layer, so
# that the core can be used and tested without the command line. The number of uses is compared with the baseline file
# for each (file, target) pair.
# Counted, on lines that are not comments (// after any indent, /// and //! too):
#   - `crate::cli`, `crate::hook`, `crate::guide` not followed by an identifier character (`use crate::cli::{self, Args}`
#     counts once)
#   - in the grouped form `use crate::{cli, hook::x, ...}`, the first name of each element at the first level (also
#     across lines)
# Not counted: calls like `cli::x` after `use crate::cli::{self}` (only where the use starts), doc links, and paths of
#   the other bin that start with `banto_cli::`.
# More than the baseline, or a new pair, fails and prints the lines; fewer also fails and says to lower the baseline
# (so that the ratchet does not loosen when someone forgets). It reads the whole current files (no git).
# It also checks the agent boundary (docs/decisions/20261125-hc-core-only.md): no file under src/ outside src/agent/
# names an adapter, `agent::claude` or `agent::codex` (or `claude` or `codex` inside `agent::{...}`, also in a use that
# spans lines), on a line that is not a comment. The rest of the crate goes through the functions of src/agent/mod.rs. Tests may name it (they hold the
# fakes of the agent).
# Runs with macOS /bin/sh (bash 3.2) and ubuntu's sh (dash).
set -eu

name="layers check"
baseline="docs/contributing/layers-baseline.txt"

# The files of the lower layer, in byte order
files=$(find src -type f -name '*.rs' | LC_ALL=C sort | awk '
  $0 == "src/main.rs" || $0 == "src/lib.rs" { next }
  $0 == "src/cli.rs" || $0 == "src/hook.rs" || $0 == "src/guide.rs" { next }
  index($0, "src/cli/") == 1 || index($0, "src/hook/") == 1 || index($0, "src/guide/") == 1 { next }
  { print }
')

# The current counts as "file target count", in byte order
now=""
if [ -n "${files}" ]; then
  # shellcheck disable=SC2086 # the src paths have no spaces
  now=$(LC_ALL=C awk '
    function target(s) { return s == "cli" || s == "hook" || s == "guide" }
    function ident(c) { return c ~ /[A-Za-z0-9_]/ }
    FNR == 1 { group = 0 }
    /^[ \t]*\/\// { next }
    {
      line = $0
      # a grouped form that goes on from the line before
      if (group) line = scan(line)
      while ((p = index(line, "crate::")) > 0) {
        rest = substr(line, p + 7)
        if (substr(rest, 1, 1) == "{") {
          group = 1
          depth = 1
          expect = 1
          line = scan(substr(rest, 2))
          continue
        }
        w = ""
        i = 1
        while (i <= length(rest) && ident(substr(rest, i, 1))) { w = w substr(rest, i, 1); i++ }
        if (target(w)) count[FILENAME " " w]++
        line = substr(rest, i)
      }
    }
    # Reads inside a grouped form. Returns the rest of the line after it closes (empty while it stays open)
    function scan(s,    j, c, w) {
      j = 1
      while (j <= length(s)) {
        c = substr(s, j, 1)
        if (c == "{") { depth++; expect = (depth == 1) }
        else if (c == "}") { depth--; if (depth == 0) { group = 0; return substr(s, j + 1) } }
        else if (c == ",") { if (depth == 1) expect = 1 }
        else if (ident(c)) {
          w = ""
          while (j <= length(s) && ident(substr(s, j, 1))) { w = w substr(s, j, 1); j++ }
          if (expect && depth == 1 && target(w)) count[FILENAME " " w]++
          expect = 0
          continue
        }
        j++
      }
      return ""
    }
    END { for (k in count) print k, count[k] }
  ' ${files} | LC_ALL=C sort)
fi

base=""
if [ -f "${baseline}" ]; then
  base=$(awk '!/^[ \t]*#/ && NF >= 3 { print $1, $2, $3 }' "${baseline}")
fi

# over: more than the baseline or a new pair; under: fewer, or a pair that is gone
diff=$(printf '%s\n--\n%s\n' "${base}" "${now}" | awk '
  $0 == "--" { cur = 1; next }
  NF < 3 { next }
  !cur { b[$1 " " $2] = $3; next }
  { n[$1 " " $2] = $3 }
  END {
    for (k in n) if (n[k] > b[k] + 0) print "over", k, n[k], b[k] + 0
    for (k in b) if (n[k] + 0 < b[k]) print "under", k, n[k] + 0, b[k]
  }
' | LC_ALL=C sort)

failed=0

while read -r kind f t c bc; do
  [ -n "${kind}" ] || continue
  failed=1
  if [ "${kind}" = "over" ]; then
    {
      echo "${name}: ${f} uses crate::${t} ${c} times (baseline ${bc})"
      grep -nE "crate::(${t}([^A-Za-z0-9_]|\$)|[{])" "${f}" | grep -v '^[0-9]*:[ 	]*//' | sed 's/^/  /' || true
      echo "Fix: do not use the entry layer (cli, hook, guide) from the lower layer (move what it needs down). Raise the baseline only with a decision record that says why"
    } >&2
  else
    {
      echo "${name}: ${f} uses crate::${t} ${c} times, fewer than the baseline ${bc}. Lower the baseline to ${c}"
      if [ "${c}" -eq 0 ]; then
        echo "Fix: remove the line \"${f} ${t} ${bc}\" from ${baseline} (in the same PR)"
      else
        echo "Fix: change the line in ${baseline} to \"${f} ${t} ${c}\" (in the same PR)"
      fi
    } >&2
  fi
done <<EOF
${diff}
EOF

# The agent boundary: "file:line: text" of each use of an adapter (agent::claude, agent::codex) outside src/agent/
leaks=$(find src -type f -name '*.rs' | LC_ALL=C sort | awk 'index($0, "src/agent/") != 1' | while read -r f; do
  # "line:text" of each line that is not a comment, with a use that spans lines (rustfmt's grouped form) joined into
  # the line where it starts
  awk '
    /^[ \t]*\/\// { next }
    buf != "" { buf = buf " " $0; if (index($0, ";")) { print start ":" buf; buf = "" } next }
    /^[ \t]*(pub(\([a-z]+\))? )?use / && !index($0, ";") { buf = $0; start = FNR; next }
    { print FNR ":" $0 }
  ' "${f}" | grep -E '^[0-9]+:.*agent::((claude|codex)([^A-Za-z0-9_]|$)|[{]([^}]*[^A-Za-z0-9_])?(claude|codex)([^A-Za-z0-9_]|$))' \
    | sed "s|^|${f}:|" || true
done)
if [ -n "${leaks}" ]; then
  failed=1
  {
    echo "${name}: these lines outside src/agent/ use an agent adapter (agent::claude, agent::codex) directly:"
    printf '%s\n' "${leaks}" | sed 's/^/  /'
    echo "Fix: add a function to src/agent/mod.rs that matches on the AgentKind, and call it instead"
  } >&2
fi

if [ "${failed}" -ne 0 ]; then
  exit 1
fi
total=$(printf '%s\n' "${now}" | awk 'NF >= 3 { s += $3 } END { print s + 0 }')
echo "${name}: passed (the lower layer uses the entry layer in ${total} places in all, the same as ${baseline}; no agent::claude or agent::codex outside src/agent/)"
