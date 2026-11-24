#!/bin/sh
# The directory (the Sandbox) comes from the script's own path, following symlinks. Embedding the path would change
# the text with every test, and macOS checks a new executable by its content on the first exec (about 0.2 s each).
p=$0
while [ -L "$p" ]; do l=$(readlink "$p"); case $l in /*) p=$l ;; *) p=${p%/*}/$l ;; esac; done
D=${p%/*}
if [ "$1" = get ] && [ -f "$D/hc-meta/$2" ]; then
  s=$(cat "$D/hc-status/$2" 2>/dev/null || echo none)
  if [ "$s" != none ] && [ "$s" != finished ]; then echo "$*" >> "$D/hc-calls.log"; cat "$D/hc-meta/$2"; exit 0; fi
fi
if [ "$1" = run ]; then
  name=; np=0; prev=
  for a in "$@"; do
    [ "$a" = -- ] && break
    [ "$prev" = --name ] && name=$a
    [ "$a" = --no-parent ] && np=1
    prev=$a
  done
  mkdir -p "$D/hc-meta"
  if [ $np = 1 ] && [ ! -f "$D/hc-parent-bad" ]; then
    printf '{"name":"%s","state":"live","status":{"state":"idle"},"parent":null,"die_with_parent":false}\n' "$name" > "$D/hc-meta/$name"
  else
    printf '{"name":"%s","state":"live","status":{"state":"idle"},"parent":"t1","die_with_parent":true}\n' "$name" > "$D/hc-meta/$name"
  fi
fi
exec "$D/hc" "$@"
