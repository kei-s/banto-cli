#!/bin/sh
# The spec jobs check: the verify jobs of .github/workflows/spec.yml together run every line of spec/expect.txt, each
# line in one job only. Each job runs scripts/spec-verify with the names of its "args:" line of the matrix; this check
# lists the lines of each with scripts/spec-verify --list and compares them with spec/expect.txt. A new line of
# expect.txt that no job names, or a line two jobs name, fails here instead of being left out or run twice in CI.
# (docs/decisions/20261201-stage-30-spec-matrix.md)
# Runs with macOS /bin/sh (bash 3.2) and ubuntu's sh (dash). Needs no quint and no Java.
set -eu

name="spec jobs check"
workflow=".github/workflows/spec.yml"
expect="spec/expect.txt"

work=$(mktemp -d "${TMPDIR:-/tmp}/check-spec-jobs.XXXXXX")
trap 'rm -rf "${work}"' EXIT INT TERM

# the "args:" lines of the matrix, one job each
sed -n 's/^[ -]*args: *//p' "${workflow}" >"${work}/args"
if [ ! -s "${work}/args" ]; then
  echo "${name}: no \"args:\" line in ${workflow}" >&2
  exit 1
fi
: >"${work}/ran"
while read -r args; do
  # shellcheck disable=SC2086 # the names of a job are words
  if ! sh scripts/spec-verify --list ${args} >>"${work}/ran"; then
    echo "${name}: the job with args \"${args}\" names no line of ${expect}" >&2
    exit 1
  fi
done <"${work}/args"
grep -v -e '^#' -e '^$' "${expect}" | sort >"${work}/want"
sort "${work}/ran" >"${work}/got"

bad=0
twice=$(uniq -d "${work}/got")
if [ -n "${twice}" ]; then
  printf '%s: lines of %s that more than one job runs:\n%s\n' "${name}" "${expect}" "${twice}" >&2
  bad=1
fi
missing=$(sort -u "${work}/got" | comm -13 - "${work}/want")
if [ -n "${missing}" ]; then
  printf '%s: lines of %s that no job runs:\n%s\n' "${name}" "${expect}" "${missing}" >&2
  bad=1
fi
if [ "${bad}" -ne 0 ]; then
  echo "Fix: in the matrix of ${workflow}, add each missing line's instance (or module) to the \"args:\" of one job, and leave a line run twice out of all jobs but one (-<instance>)" >&2
  exit 1
fi
echo "${name}: $(wc -l <"${work}/args" | tr -d ' ') jobs run the $(wc -l <"${work}/want" | tr -d ' ') lines of ${expect}, each once"
