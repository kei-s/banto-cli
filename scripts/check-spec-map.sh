#!/bin/sh
# The spec map check. In the CI of a pull request only: when the diff from the merge base with origin/<base> changes a
# file that spec/map.txt maps to a Quint model, the same diff must change that model, or the PR body must have a line
# "Spec-unchanged: <why>". A change to an interaction that leaves its model behind makes the model check code that
# is no longer there; the line makes the PR say why the model does not change.
# Anywhere else (a push to main, a local run) it prints one "skipped" line and exits 0.
# Runs with macOS /bin/sh (bash 3.2) and ubuntu's sh (dash).
set -eu

name="spec map check"
map="spec/map.txt"
escape="Spec-unchanged:"
show_max=10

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

changed=$(git -c core.quotepath=false diff --no-color --name-only -M "${base}" HEAD)

# "<file> <model>" for each changed file of a line of the map whose model the diff does not change
missing=""
while read -r glob model; do
  case "${glob}" in '' | '#'*) continue ;; esac
  if printf '%s\n' "${changed}" | grep -qxF -e "${model}"; then
    continue
  fi
  while IFS= read -r f; do
    [ -n "${f}" ] || continue
    # shellcheck disable=SC2254 # the glob of the map is a pattern
    case "${f}" in
      ${glob}) missing="${missing}${f} ${model}
" ;;
    esac
  done <<EOF
${changed}
EOF
done <"${map}"

if [ -z "${missing}" ]; then
  echo "${name}: passed (every mapped file in the diff comes with its model; compared with ${base_ref} ${base})"
  exit 0
fi

# the PR body, from the event of the pull request
body=""
if [ -n "${GITHUB_EVENT_PATH:-}" ] && [ -f "${GITHUB_EVENT_PATH}" ]; then
  body=$(node -e 'const e = JSON.parse(require("fs").readFileSync(process.argv[1], "utf8")); process.stdout.write((e.pull_request && e.pull_request.body) || "")' "${GITHUB_EVENT_PATH}")
fi
why=$(printf '%s\n' "${body}" | tr -d '\r' | sed -n "s/^${escape}[[:space:]]*//p" | head -n 1)
if [ -n "${why}" ]; then
  echo "${name}: passed (mapped files changed without their models; the PR body says \"${escape} ${why}\"; compared with ${base_ref} ${base})"
  exit 0
fi

count=$(printf '%s' "${missing}" | wc -l | tr -d ' ')
{
  echo "${name}: ${count} changed files are mapped to a model that this diff does not change (${map}; compared with ${base_ref} ${base})"
  echo "The files and their models (the first ${show_max}):"
  printf '%s' "${missing}" | head -n "${show_max}" | while read -r f model; do
    if [ -f "${model}" ]; then
      echo "  ${f} -> ${model}"
    else
      echo "  ${f} -> ${model} (not written yet; ${map} says which stage makes it)"
    fi
  done
  echo "Fix: change the model with the code (and run mise run spec and mise run spec-verify), or, when the model really does not change, add a line \"${escape} <why>\" to the PR body"
} >&2
exit 1
