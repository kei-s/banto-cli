#!/bin/sh
# The guide changes check. In the CI of a pull request only: when the diff from the merge base with origin/<base> adds
# lines to share/docs/, one of the decision records added in the same diff (docs/decisions/*.md) must have a line that
# starts with "### Guide changes". A rule written only in a guide is forgotten; the heading makes the PR say why it
# could not be a command, a hook or a check.
# Anywhere else (a push to main, a local run) it prints one "skipped" line and exits 0.
# Runs with macOS /bin/sh (bash 3.2) and ubuntu's sh (dash).
set -eu

name="guide changes check"
heading="### Guide changes"
guide_dir="share/docs/"
decision_spec="docs/decisions/*.md"
show_max=5

event="${GITHUB_EVENT_NAME:-}"
if [ "${event}" != "pull_request" ]; then
  echo "${name}: skipped (not the CI of a pull request; GITHUB_EVENT_NAME=${event:-empty})"
  exit 0
fi

base_ref="origin/${GITHUB_BASE_REF:-main}"
if ! git rev-parse --verify --quiet "${base_ref}^{commit}" >/dev/null; then
  echo "${name}: no ${base_ref} to compare with" >&2
  echo "Fix: give actions/checkout of the job fetch-depth: 0" >&2
  exit 1
fi
if ! base=$(git merge-base "${base_ref}" HEAD); then
  echo "${name}: no merge base of ${base_ref} and HEAD" >&2
  echo "Fix: give actions/checkout of the job fetch-depth: 0" >&2
  exit 1
fi

# The lines added under share/docs/ as "file:line: text" (not the +++ header, not blank lines)
added=$(git -c core.quotepath=false diff --no-color --no-ext-diff -M -U0 "${base}" HEAD -- "${guide_dir}" | awk '
  /^diff --git / { hdr = 1; next }
  hdr && /^\+\+\+ / { file = substr($0, 7); next }
  /^@@/ {
    hdr = 0
    split($0, p, " ")
    s = p[3]
    sub(/^\+/, "", s)
    sub(/,.*/, "", s)
    ln = s + 0
    next
  }
  hdr { next }
  /^\+/ {
    body = substr($0, 2)
    if (body !~ /^[ \t]*$/) print file ":" ln ": " body
    ln++
  }
')

if [ -z "${added}" ]; then
  echo "${name}: passed (no lines added under ${guide_dir}; compared with ${base_ref} ${base})"
  exit 0
fi

# The decision records added in the same diff
new_files=$(git -c core.quotepath=false diff --no-color --name-only -M --diff-filter=A "${base}" HEAD -- "${decision_spec}")
if [ -n "${new_files}" ]; then
  found=""
  while IFS= read -r f; do
    [ -n "${f}" ] || continue
    if git show "HEAD:${f}" | grep -q -e "^${heading}"; then
      found="${f}"
      break
    fi
  done <<EOF
${new_files}
EOF
  if [ -n "${found}" ]; then
    echo "${name}: passed (lines added under ${guide_dir}, and the new decision ${found} has \"${heading}\"; compared with ${base_ref} ${base})"
    exit 0
  fi
fi

count=$(printf '%s\n' "${added}" | wc -l | tr -d ' ')
{
  echo "${name}: ${count} lines added under ${guide_dir}, but no decision record added in the same diff (docs/decisions/*.md) has a \"${heading}\" heading (compared with ${base_ref} ${base})"
  echo "Added lines (the first ${show_max}):"
  printf '%s\n' "${added}" | head -n "${show_max}" | sed 's/^/  /'
  echo "Fix: in the Decision section of this diff's new decision record, add the \"${heading}\" heading and say which guide gets what, and why it cannot be a command, a hook or a check"
} >&2
exit 1
