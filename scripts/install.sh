#!/bin/sh
# Install bnt into $HOME (`mise run install`). This script only picks the version; scripts/bnt-install does the work.
#   With a clean work tree it passes the SHA of HEAD (bnt-install builds it in a throwaway worktree, runs the smoke
#   test and the ledger copy check, and switches only when they pass). With --dirty and uncommitted changes, it installs
#   the work tree as it is, named <hash>-dirty.
#   The approval (--approved and --job) cannot be passed as arguments here: set BANTO_INSTALL_APPROVED and
#   BANTO_INSTALL_JOB (bnt help install).
# Usage: sh scripts/install.sh [--first-install] [--dirty] [--force] [--bin <built bnt>]
#   --first-install  the first install, with no ledger yet (passed to bnt-install)
#   --force  install even an ancestor of the current version (passed to bnt-install)
#   --dirty  install even with uncommitted changes in tracked files
#   --bin    install this binary instead of running cargo build --release (for tests)
set -eu

die() { echo "install: $*" >&2; exit 1; }

dirty=0
force=0
first=0
bin=
while [ $# -gt 0 ]; do
  case $1 in
    --dirty) dirty=1 ;;
    --force) force=1 ;;
    --first-install) first=1 ;;
    --bin) [ $# -ge 2 ] || die "--bin needs a path"; bin=$2; shift ;;
    *) echo "Usage: sh scripts/install.sh [--first-install] [--dirty] [--force] [--bin <path>]" >&2; exit 2 ;;
  esac
  shift
done

[ -n "${HOME:-}" ] || die "no HOME"
repo=$(cd "$(dirname "$0")/.." && pwd)
cd "${repo}"

set --
if [ -n "${bin}" ]; then
  case $bin in /*) ;; *) bin="$(pwd)/${bin}" ;; esac
  set -- --bin "${bin}"
fi
if [ "${force}" = 1 ]; then
  set -- "$@" --force
fi
if [ "${first}" = 1 ]; then
  set -- "$@" --first-install
fi

head=$(git rev-parse HEAD) || die "cannot get the git hash"
if [ -n "$(git status --porcelain --untracked-files=no)" ]; then
  [ "${dirty}" = 1 ] || die "the work tree has uncommitted changes (use --dirty to install anyway)"
  exec sh "${repo}/scripts/bnt-install" --tree "${repo}" --name "$(git rev-parse --short HEAD)-dirty" "$@"
fi
exec sh "${repo}/scripts/bnt-install" "${repo}" "${head}" "$@"
