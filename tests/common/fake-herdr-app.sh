#!/bin/sh
# The directory (the Sandbox) comes from the script's own path, following symlinks. Embedding the path would change
# the text with every test, and macOS checks a new executable by its content on the first exec (about 0.2 s each).
p=$0
while [ -L "$p" ]; do l=$(readlink "$p"); case $l in /*) p=$l ;; *) p=${p%/*}/$l ;; esac; done
D=${p%/*}
case $1 in
  ls)
    out=
    if [ -f "$D/herdr-tabs" ]; then
      while IFS= read -r t; do
        [ -n "$t" ] && out="$out${out:+,}{\"id\":\"$t\",\"name\":\"$t\",\"terminals\":[]}"
      done < "$D/herdr-tabs"
    fi
    printf '{"spaces":[{"id":"sp1","tabs":[%s]}]}\n' "$out" ;;
  do)
    echo "$*" >> "$D/herdr-calls.log"
    echo '{}' ;;
  *) exit 2 ;;
esac
