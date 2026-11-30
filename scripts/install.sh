#!/bin/sh
# Install bnt from this repository into $HOME (`mise run install`, and the lead's production install after a merge;
# bnt help install). This script picks the commit and builds it; `bnt self install` of the built bnt does the rest
# (the lock, the approval and major gates, the ancestor check, the smoke test, the ledger copy check, the switch and
# history; src/cli/selfinstall.rs).
#   1. The commit: <SHA> if given (fetched from origin first when it is not here yet, as right after a merge), else
#      HEAD. With uncommitted changes in tracked files and no <SHA>, --dirty installs the work tree as it is, named
#      <short hash>-dirty; without --dirty it is refused.
#   2. The build: <SHA> or HEAD goes into a throwaway worktree (the main checkout does not move) and is built there with
#      cargo build --release --locked; --dirty builds the work tree itself. The target folder is shared with the main
#      checkout (the dependencies are not built again), so one build at a time holds target/.install-build.lock while
#      it builds and copies bnt and bnt-stats out. --bin <built bnt> skips the build (for tests). A failed build adds an
#      ng-build line to releases/history (the format of src/cli/selfinstall.rs), so that bnt next tells it.
#   2'. A commit from before this script ran `bnt self install --repo` (its bnt has no --repo) is refused here (exit 1):
#      install.sh cannot install it. Such a commit is also from before bnt moved to ~/.local/share/banto: go back to it
#      as docs/how-to/update-and-rollback.md says ("Go back to a version from before the move").
#   3. `bnt self install --repo <this repository> --sha <full SHA> --tree <the built tree> --name <version name>` of the
#      built bnt, run in the built tree (so `mise which node` reads the mise.toml of that commit), with the approval
#      arguments. Its exit code is the exit code of this script.
#   The approval: --approved <message ID> --job <job>, or BANTO_INSTALL_APPROVED and BANTO_INSTALL_JOB; --first-install,
#   or BANTO_INSTALL_FIRST=1, only when there is no ledger yet. Arguments win over the variables. With none of them, a
#   HOME with no ledger and no installed bnt is a first install; otherwise it stops before the build (exit 2).
# Usage: sh scripts/install.sh [<SHA>] [--approved <message ID> --job <job> | --first-install] [--dirty] [--force |
#        --skip-contained] [--bin <built bnt>]
#   --force           install even an ancestor of the current version (passed to bnt self install)
#   --skip-contained  exit 0 without switching when the current version contains the commit (passed to bnt self install)
#   --dirty           install even with uncommitted changes in tracked files
#   --bin             install this binary instead of building (bnt-stats must be next to it)
set -eu

die() { echo "install: $*" >&2; exit 1; }

# One ng-build line in releases/history, as bnt self install writes its lines (without history, the header first, and
# the current version as a seed line so that it can be rolled back to)
record_ng_build() {
  rel="$HOME/.local/share/banto/releases"
  history="${rel}/history"
  cur=
  # the link of the old place when bnt has not moved from ~/.claude/banto yet (bnt self install moves it)
  for l in "$HOME/.local/share/banto/bin/bnt" "$HOME/.claude/banto/bin/bnt"; do
    if [ -z "${cur}" ] && [ -L "$l" ]; then
      cur=$(basename "$(dirname "$(readlink "$l")")")
    fi
  done
  mkdir -p "${rel}"
  if [ ! -f "${history}" ]; then
    {
      printf '# time\tkind\tversion\tprevious\tresult\tSHA\tnote\tjob\n'
      if [ -n "${cur}" ] && [ -x "${rel}/${cur}/bnt" ]; then
        printf '%s\tseed\t%s\t-\tok\t-\tcurrent version of an older install\n' "$(date '+%Y-%m-%dT%H:%M:%S%z')" "${cur}"
      fi
    } >"${history}.tmp.$$"
    mv -f "${history}.tmp.$$" "${history}"
  fi
  note="build failed"
  case " ${set_args} " in *" --force "*) note="${note}, force" ;; esac
  printf '%s\tinstall\t%s\t%s\tng-build\t%s\t%s\t-\n' "$(date '+%Y-%m-%dT%H:%M:%S%z')" "${name}" "${cur:--}" \
    "${full}" "${note}" >>"${history}"
  echo "install: build failed. Not switched (current version: ${cur:-none}). Wrote ng-build to history" >&2
  exit 1
}
usage() {
  echo "Usage: sh scripts/install.sh [<SHA>] [--approved <message ID> --job <job> | --first-install] [--dirty] [--force | --skip-contained] [--bin <path>]" >&2
  exit 2
}

approved=${BANTO_INSTALL_APPROVED:-}
job=${BANTO_INSTALL_JOB:-}
first=${BANTO_INSTALL_FIRST:-0}
sha=; dirty=0; bin=
set_args=
while [ $# -gt 0 ]; do
  case $1 in
    --dirty) dirty=1 ;;
    --force | --skip-contained) set_args="${set_args} $1" ;;
    --first-install) first=1 ;;
    --approved) [ $# -ge 2 ] || usage; approved=$2; shift ;;
    --job) [ $# -ge 2 ] || usage; job=$2; shift ;;
    --bin) [ $# -ge 2 ] || die "--bin needs a path"; bin=$2; shift ;;
    -*) usage ;;
    *) [ -z "${sha}" ] || usage; sha=$1 ;;
  esac
  shift
done
case $first in
  0 | '') first=0 ;;
  1) ;;
  *) die "BANTO_INSTALL_FIRST must be 1 or empty: ${first}" ;;
esac

[ -n "${HOME:-}" ] || die "no HOME"
# No approval inputs: a HOME with no ledger and no installed bnt (in the place now or the old one) is a first install;
# with either one, the inputs are needed, so stop before the build. bnt self install checks the approval as before
if [ "${first}" = 0 ] && [ -z "${approved}" ] && [ -z "${job}" ]; then
  for f in "$HOME/.local/state/banto/banto.db" "$HOME/.local/share/banto/bin/bnt" \
    "$HOME/.claude/banto/bin/bnt"; do
    if [ -e "$f" ] || [ -L "$f" ]; then
      echo "install: no install approval (found ${f})" >&2
      echo "Fix: a first install (no ledger yet): sh scripts/install.sh --first-install; after that: sh scripts/install.sh --approved <message ID> --job <job> (the banto's answer with --approve install)" >&2
      exit 2
    fi
  done
  first=1
  echo "install: no ledger and no installed bnt in this HOME, so this is a first install (--first-install)" >&2
fi
repo=$(cd "$(dirname "$0")/.." && pwd -P)
cd "${repo}"
if [ -n "${bin}" ]; then
  case $bin in /*) ;; *) bin="$(pwd)/${bin}" ;; esac
fi

# 1. The commit and the version name
if [ -n "${sha}" ]; then
  if ! full=$(git rev-parse --verify --quiet "${sha}^{commit}"); then
    echo "install: ${sha} is not in the repo; running git fetch origin, then looking again" >&2
    GIT_TERMINAL_PROMPT=0 git fetch --quiet origin >&2 </dev/null || echo "install: Warning: git fetch origin failed" >&2
    full=$(git rev-parse --verify --quiet "${sha}^{commit}") || die "no such commit (even after git fetch origin): ${sha}"
  fi
  [ "${dirty}" = 0 ] || usage
  dirty_tree=0
else
  full=$(git rev-parse HEAD) || die "cannot get the git hash"
  dirty_tree=0
  if [ -n "$(git status --porcelain --untracked-files=no)" ]; then
    [ "${dirty}" = 1 ] || die "the work tree has uncommitted changes (use --dirty to install anyway)"
    dirty_tree=1
  fi
fi
name=$(git rev-parse --short "${full}") || die "cannot get the short hash: ${full}"
[ "${dirty_tree}" = 0 ] || name="${name}-dirty"

# The throwaway places; the trap always removes them (the build lock only if taken)
tmp=$(mktemp -d "${TMPDIR:-/tmp}/install.XXXXXX") || die "mktemp failed"
wt=
build_lock=
# shellcheck disable=SC2329 # the EXIT trap below calls it
cleanup() {
  if [ -n "${build_lock}" ]; then rm -rf "${build_lock}"; fi
  if [ -n "${wt}" ]; then
    git worktree remove --force "${wt}" >/dev/null 2>&1 || :
    git worktree prune >/dev/null 2>&1 || :
  fi
  rm -rf "${tmp:?}"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM HUP

# 2. The tree and the build
if [ "${dirty_tree}" = 1 ]; then
  src=${repo}
else
  wt="${tmp}/src"
  git worktree add --quiet --detach "${wt}" "${full}" >/dev/null 2>&1 || die "cannot make a worktree: ${full}"
  src=${wt}
fi
mkdir -p "${tmp}/bin"
if [ -n "${bin}" ]; then
  [ -f "${bin}" ] || die "no binary: ${bin}"
  built=$(dirname "${bin}")
  cp "${bin}" "${tmp}/bin/bnt"
else
  command -v cargo >/dev/null 2>&1 || die "no cargo (install it with mise)"
  target=${CARGO_TARGET_DIR:-${repo}/target}
  mkdir -p "${target}"
  waited=0
  until mkdir "${target}/.install-build.lock" 2>/dev/null; do
    [ "${waited}" = 0 ] && echo "install: another install is building in ${target}; waiting until it is done" >&2
    [ "${waited}" -lt 3600 ] || die "another install held ${target}/.install-build.lock for an hour (if no install runs, remove it)"
    sleep 1
    waited=$((waited + 1))
  done
  build_lock="${target}/.install-build.lock"
  # If cargo is a mise shim, trust the mise.toml of the built tree for this build only (no mise trust)
  trusted="${src}${MISE_TRUSTED_CONFIG_PATHS:+:${MISE_TRUSTED_CONFIG_PATHS}}"
  (cd "${src}" && MISE_TRUSTED_CONFIG_PATHS="${trusted}" CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-2} \
    CARGO_TARGET_DIR="${target}" cargo build --release --locked) || record_ng_build
  built="${target}/release"
  cp "${built}/bnt" "${tmp}/bin/bnt"
fi
[ -f "${built}/bnt-stats" ] || die "no bnt-stats next to the bnt binary: ${built}/bnt-stats"
cp "${built}/bnt-stats" "${tmp}/bin/bnt-stats"
if [ -n "${build_lock}" ]; then
  rm -rf "${build_lock}"
  build_lock=
fi
# 2'. The built bnt must take the arguments below
if ! "${tmp}/bin/bnt" self install --help 2>/dev/null </dev/null | grep -q -e '--repo <dir>'; then
  die "${name} is a commit from before install.sh ran bnt self install --repo, so install.sh cannot install it (nothing was switched). To go back to an older version, use sh ~/.local/share/banto/bin/bnt-rollback (a version from before the move to ~/.local/share/banto: docs/how-to/update-and-rollback.md)"
fi

# 3. bnt self install of the built bnt
set -- --repo "${repo}" --sha "${full}" --tree "${src}" --name "${name}"
if [ "${dirty_tree}" = 1 ]; then
  set -- "$@" --dirty
fi
if [ "${first}" = 1 ]; then
  set -- "$@" --first-install
fi
if [ -n "${approved}" ]; then
  set -- "$@" --approved "${approved}"
fi
if [ -n "${job}" ]; then
  set -- "$@" --job "${job}"
fi
# shellcheck disable=SC2086 # the flags are single words
set -- "$@" ${set_args}
# In the background, so that a TERM, INT or HUP to this script reaches it: it then stops, removes its lock and exits
# 128 + the signal, and this script waits for that before it removes the worktree
(cd "${src}" && MISE_TRUSTED_CONFIG_PATHS="${src}${MISE_TRUSTED_CONFIG_PATHS:+:${MISE_TRUSTED_CONFIG_PATHS}}" \
  exec "${tmp}/bin/bnt" self install --bin "${tmp}/bin/bnt" "$@") </dev/null &
child=$!
trap 'kill -TERM "${child}" 2>/dev/null || :' INT TERM HUP
rc=0
wait "${child}" || rc=$?
while kill -0 "${child}" 2>/dev/null; do
  rc=0
  wait "${child}" || rc=$?
done
exit "${rc}"
