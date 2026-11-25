#!/bin/sh
# A fake claude that knows only the plugin commands. Each call appends its arguments to claude-calls.log; the
# installed plugin id is kept in claude-plugin-installed and the added marketplace root in claude-marketplace.
# The directory comes from the script's own path, as in fake-gh.sh.
p=$0
while [ -L "$p" ]; do l=$(readlink "$p"); case $l in /*) p=$l ;; *) p=${p%/*}/$l ;; esac; done
D=${p%/*}
echo "$*" >>"$D/claude-calls.log"
st="$D/claude-plugin-installed"
case "$1 $2 $3" in
  "plugin list --json")
    # only the builtin read: the PATH of a test may have no cat
    if [ -f "$st" ]; then
      read -r id <"$st"; read -r mk <"$D/claude-marketplace"
      printf '[{"id":"%s","version":"0","scope":"user","enabled":true,"installPath":"%s"}]\n' "${id}" "${mk}"
    else
      echo '[]'
    fi ;;
  "plugin marketplace add")
    [ -f "$4/.claude-plugin/marketplace.json" ] || { echo "Invalid marketplace source format" >&2; exit 1; }
    echo "$4" >"$D/claude-marketplace"
    echo "Successfully added marketplace: banto" ;;
  "plugin marketplace remove")
    # like Claude Code, removing the marketplace also removes the plugin installed from it
    [ -f "$D/claude-marketplace" ] || { echo "Marketplace '$4' not found" >&2; exit 1; }
    rm -f "$D/claude-marketplace" "$st"
    echo "Successfully removed marketplace: $4" ;;
  "plugin install "*)
    [ -f "$D/claude-marketplace" ] || { echo "Plugin $3 not found in any marketplace" >&2; exit 1; }
    echo "$3" >"$st"
    echo "Successfully installed plugin: $3 (scope: user)" ;;
  "plugin uninstall "*)
    [ -f "$st" ] || { echo "Failed to uninstall plugin \"$3\": not installed" >&2; exit 1; }
    rm -f "$st"
    echo "Successfully uninstalled plugin: $3 (scope: user)" ;;
  *) echo "fake claude: not faked: $*" >&2; exit 1 ;;
esac
