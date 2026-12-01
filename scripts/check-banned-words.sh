#!/bin/sh
# The banned words check. The tracked files (their content and their paths) must not hold the words that must not
# appear in the repository, in any case. The words are built from parts here, so that this script does not hold them
# itself (docs/decisions/20261125-banned-words.md). The short word is matched as a whole word only, so that words
# such as "cosine" or "cost" pass.
# Runs with macOS /bin/sh (bash 3.2) and ubuntu's sh (dash).
set -eu

name="banned words check"
a="pad""dock"
b="p""dk"
pattern="${a}|${b}"
word="c""os"

bad=0
if git grep -n -i -E "$pattern" >&2; then
  bad=1
fi
if git grep -n -i -w "$word" >&2; then
  bad=1
fi
if git ls-files | grep -i -E "$pattern" >&2; then
  bad=1
fi
if git ls-files | grep -i -w "$word" >&2; then
  bad=1
fi
if [ "$bad" -ne 0 ]; then
  echo "${name}: the lines and paths above hold a banned word; write it another way (docs/contributing/i18n-glossary.md)" >&2
  exit 1
fi
echo "${name}: passed"
