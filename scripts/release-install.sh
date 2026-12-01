#!/bin/sh
# The template of install.sh, the one-line install of a GitHub Release (docs/how-to/install.md):
#   curl -fsSL https://github.com/<owner>/<repo>/releases/latest/download/install.sh | sh
# scripts/release-render writes the installer URL of one tag and the sha256 of that installer into it (the @...@ marks
# below) as install.sh next to the dist artifacts; the release workflow and mise run release-check run it.
# The rendered install.sh:
#   1. picks the approval before it downloads anything: with BANTO_INSTALL_APPROVED and BANTO_INSTALL_JOB (both),
#      `bnt self install --approved <ID> --job <job>`; with neither, in a HOME with no ledger and no installed bnt
#      (the same check as scripts/install.sh), `bnt self install --first-install`; otherwise it stops (exit 2)
#   2. downloads the dist installer of the tag into a throwaway folder and checks its sha256 (stops before running it if
#      it differs)
#   3. runs it with BANTO_CLI_UNMANAGED_INSTALL=<the throwaway folder> (it does not touch PATH or the shell files), then
#      `<the throwaway folder>/bnt self install` with the approval. bnt self install copies bnt and bnt-stats into
#      $HOME, so the throwaway folder is removed on exit.
# For release-smoke and the tests only: BANTO_INSTALL_BASE=<URL of a folder> (such as file:///path/to/target/distrib)
# takes the installer from that folder instead, and the installer the archive (INSTALLER_DOWNLOAD_URL); the embedded
# sha256 is still checked.
# The whole script is in main, so a download cut off halfway runs nothing.
set -eu

installer_url='@INSTALLER_URL@'
installer_sha256='@INSTALLER_SHA256@'

die() { # exit code, message
  echo "install: $2" >&2
  exit "$1"
}

main() {
  [ -n "${HOME:-}" ] || die 1 "no HOME"
  approved=${BANTO_INSTALL_APPROVED:-}
  job=${BANTO_INSTALL_JOB:-}
  update='curl -fsSL '"${installer_url%/download/*}"'/latest/download/install.sh | BANTO_INSTALL_APPROVED=<message ID> BANTO_INSTALL_JOB=<job> sh'
  if [ -n "${approved}" ] && [ -n "${job}" ]; then
    set -- --approved "${approved}" --job "${job}"
  elif [ -n "${approved}" ] || [ -n "${job}" ]; then
    echo "install: BANTO_INSTALL_APPROVED and BANTO_INSTALL_JOB go together; only one is set" >&2
    echo "Fix: ${update} (the banto's answer with --approve install)" >&2
    exit 2
  else
    for f in "$HOME/.local/state/banto/banto.db" "$HOME/.local/share/banto/bin/bnt" \
      "$HOME/.claude/banto/bin/bnt"; do
      if [ -e "$f" ] || [ -L "$f" ]; then
        echo "install: no install approval (found ${f})" >&2
        echo "Fix: ${update} (the banto's answer with --approve install)" >&2
        exit 2
      fi
    done
    set -- --first-install
    echo "install: no ledger and no installed bnt in this HOME, so this is a first install (--first-install)" >&2
  fi

  url=${installer_url}
  if [ -n "${BANTO_INSTALL_BASE:-}" ]; then
    url="${BANTO_INSTALL_BASE}/${installer_url##*/}"
    INSTALLER_DOWNLOAD_URL=${BANTO_INSTALL_BASE}
    export INSTALLER_DOWNLOAD_URL
  fi

  tmp=$(mktemp -d "${TMPDIR:-/tmp}/banto-install.XXXXXX") || die 1 "mktemp failed"
  trap 'rm -rf "${tmp:?}"' EXIT
  trap 'exit 130' INT
  trap 'exit 143' TERM HUP

  curl -fsSL "${url}" -o "${tmp}/installer.sh" </dev/null || die 1 "cannot download ${url}"
  sum=$(shasum -a 256 "${tmp}/installer.sh" </dev/null) || die 1 "shasum failed"
  sum=${sum%% *}
  [ "${sum}" = "${installer_sha256}" ] ||
    die 1 "the sha256 of ${url} is ${sum}, not ${installer_sha256}; nothing was run"

  BANTO_CLI_UNMANAGED_INSTALL="${tmp}/bin" sh "${tmp}/installer.sh" </dev/null ||
    die 1 "the installer failed"
  [ -x "${tmp}/bin/bnt" ] || die 1 "the installer did not put bnt in ${tmp}/bin"
  rc=0
  "${tmp}/bin/bnt" self install "$@" </dev/null || rc=$?
  exit "${rc}"
}

main "$@"
