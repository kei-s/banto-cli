#!/bin/sh
# The "Don't" reasons check (a ratchet). In each share/docs/*.md, the bullets (lines starting with "- ", indented too)
# of the ## sections whose title has "don't" or "do not" (any case) need a reason: one of the reason words below, or a
# reference. A rule with no reason gets broken or worked around. Per guide, the number of bullets without one is
# compared with the baseline file: more fails and prints the lines; fewer also fails and says to lower the baseline
# (so that the ratchet does not loosen when someone forgets).
# It reads the whole current files every time (no git).
# Runs with macOS /bin/sh (bash 3.2) and ubuntu's sh (dash).
set -eu

name="Don't reasons check"
guide_dir="share/docs"
baseline="docs/contributing/guide-reasons-baseline.txt"
# The reason words, separated by |, compared with the lower-cased line
reasons="because|otherwise|so that|since|breaks|broken|lost|lose|mixed|stuck|stops|fails|hides|overwrites|docs/decisions/|bnt help"
# The section title words, compared with the lower-cased title
section="don't|do not"

files=""
for f in "${guide_dir}"/*.md; do
  [ -e "${f}" ] || continue
  files="${files}${f}
"
done

# The bullets without a reason, as "file:line: text"
bad=""
if [ -n "${files}" ]; then
  # shellcheck disable=SC2086 # the guide paths have no spaces (share/docs/*.md)
  bad=$(awk -v reasons="${reasons}" -v section="${section}" '
    BEGIN {
      n = split(reasons, r, "|")
      ns = split(section, se, "|")
    }
    FNR == 1 { inside = 0 }
    /^#/ {
      inside = 0
      if ($0 ~ /^## /) {
        low = tolower($0)
        for (i = 1; i <= ns; i++) if (index(low, se[i]) > 0) inside = 1
      }
      next
    }
    inside && /^[ \t]*- / {
      ok = 0
      low = tolower($0)
      for (i = 1; !ok && i <= n; i++) if (index(low, r[i]) > 0) ok = 1
      if (!ok) print FILENAME ":" FNR ": " $0
    }
  ' ${files})
fi

# The baseline of a guide (0 when it has no line)
base_of() {
  if [ -f "${baseline}" ]; then
    awk -v f="$1" '!/^[ \t]*#/ && $1 == f { print $2; found = 1; exit } END { if (!found) print 0 }' "${baseline}"
  else
    echo 0
  fi
}

# The guides to check: the current files and the names in the baseline (so that a removed guide lowers its line too)
names="${files}"
if [ -f "${baseline}" ]; then
  names="${names}$(awk '!/^[ \t]*#/ && NF >= 2 { print $1 }' "${baseline}")
"
fi
names=$(printf '%s' "${names}" | awk 'NF && !seen[$0]++')

failed=0
total=0
while IFS= read -r f; do
  [ -n "${f}" ] || continue
  now=$(printf '%s\n' "${bad}" | awk -v p="${f}:" 'index($0, p) == 1 { c++ } END { print c + 0 }')
  base=$(base_of "${f}")
  total=$((total + now))
  if [ "${now}" -gt "${base}" ]; then
    failed=1
    {
      echo "${name}: ${f} has ${now} bullets without a reason in its Don't sections (baseline ${base})"
      printf '%s\n' "${bad}" | awk -v p="${f}:" 'index($0, p) == 1' | sed 's/^/  /'
      echo "Fix: add to each line, briefly, what breaks if it is not kept (because, otherwise, so that and the other words in reasons of $0, or a bnt help reference). Raise the baseline only with a decision record that says why"
    } >&2
  elif [ "${now}" -lt "${base}" ]; then
    failed=1
    {
      echo "${name}: ${f} has ${now} bullets without a reason, fewer than the baseline ${base}. Lower the baseline to ${now}"
      echo "Fix: change the line of ${f} in ${baseline} to \"${f} ${now}\" (in the same PR)"
    } >&2
  fi
done <<EOF
${names}
EOF

if [ "${failed}" -ne 0 ]; then
  exit 1
fi
echo "${name}: passed (${total} bullets without a reason in all, the same as ${baseline})"
