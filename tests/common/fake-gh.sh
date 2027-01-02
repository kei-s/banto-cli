#!/bin/sh
# The directory (the Sandbox) comes from the script's own path, following symlinks. Embedding the path would change
# the text with every test, and macOS checks a new executable by its content on the first exec (about 0.2 s each).
p=$0
while [ -L "$p" ]; do l=$(readlink "$p"); case $l in /*) p=$l ;; *) p=${p%/*}/$l ;; esac; done
D=${p%/*}
echo "$*" >> "$D/gh-calls.log"
# api --method GET <path> answers like api <path>, without the query
if [ "$1 $2 $3" = "api --method GET" ]; then set -- api "${4%%\?*}"; fi
case "$1 $2" in
  "repo view") cat "$D/gh/repo-view.json" ;;
  "api graphql")
    # GraphQL (reviewThreads and others) answers gh/api-graphql.json, and fails without it
    if [ -f "$D/gh/api-graphql.json" ]; then cat "$D/gh/api-graphql.json"; else echo "graphql failed" >&2; exit 1; fi ;;
  "run view")
    # gh run view --job <JOB> --log-failed answers gh/job-<JOB>-log-failed.txt and gh run view <ID> --log-failed
    # answers gh/run-<ID>-log-failed.txt; both fail without the file
    if [ "$3" = "--job" ]; then f="$D/gh/job-$4-log-failed.txt"; last=$5; else f="$D/gh/run-$3-log-failed.txt"; last=$4; fi
    if [ "${last}" = "--log-failed" ] && [ -f "$f" ]; then cat "$f"; else echo "run $3 $4: not found" >&2; exit 1; fi ;;
  "api "*)
    # like the real gh, {owner} and {repo} are the repo of the cwd (o/r of repo view here)
    p=$(echo "$2" | sed -e 's/{owner}/o/g' -e 's/{repo}/r/g' | tr '/' '_'); f="$D/gh/api_$p.json"
    if [ -f "$f" ]; then cat "$f"
    else
      case "$2" in
        # compare answers gh/compare.json; without it the branch is not behind
        repos/*/compare/*)
          if [ -f "$D/gh/compare.json" ]; then cat "$D/gh/compare.json"
          else echo '{"status":"ahead","ahead_by":1,"behind_by":0}'; fi ;;
        *) echo "gh: Not Found (HTTP 404)" >&2; exit 1 ;;
      esac
    fi ;;
  "pr view")
    # while gh/view-hold exists, the call writes view-held and waits first
    i=0; while [ -f "$D/gh/view-hold" ] && [ $i -lt 1200 ]; do : > "$D/view-held"; sleep 0.05; i=$((i + 1)); done
    # a numbered PR answers gh/pr-<number>.json when it exists (the PR of another job)
    if [ -n "$3" ] && [ -f "$D/gh/pr-$3.json" ]; then cat "$D/gh/pr-$3.json"
    elif [ -f "$D/gh/pr.json" ]; then
      cat "$D/gh/pr.json"
      # the PR changes right after this view: gh/pr-next.json is what the next one shows
      if [ -f "$D/gh/pr-next.json" ]; then mv "$D/gh/pr-next.json" "$D/gh/pr.json"; fi
    else echo "no pull requests found" >&2; exit 1; fi ;;
  "pr checks")
    # gh pr checks <n> --required --json name,bucket answers gh/pr-checks.json with the exit of the real gh (1 with a
    # fail bucket, else 8 with a pending one, else 0; cancel does not count); without it, gh's error for a PR with no
    # checks (exit 1, no JSON); with gh/pr-checks-none-required, gh's error for a PR whose checks are all not required
    # yet (exit 1, no JSON)
    f="$D/gh/pr-checks.json"
    if [ -f "$D/gh/pr-checks-none-required" ]; then
      echo "no required checks reported on the 'bnt/x' branch" >&2; exit 1
    elif [ -f "$f" ]; then
      cat "$f"
      if grep -q '"bucket":"fail"' "$f"; then exit 1; elif grep -q '"bucket":"pending"' "$f"; then exit 8; fi
    else echo "no checks reported on the 'bnt/x' branch" >&2; exit 1; fi ;;
  "pr create")
    # like the real gh, --body-file is opened from gh's cwd (fails when it cannot be read)
    prev=""; for a in "$@"; do
      if [ "${prev}" = "--body-file" ] && ! [ -r "${a}" ]; then
        echo "open ${a}: no such file or directory" >&2; exit 1
      fi
      prev="${a}"
    done
    head=$(git rev-parse HEAD)
    printf '{"url":"https://github.com/o/r/pull/7","number":7,"state":"OPEN","headRefOid":"%s"}\n' "$head" > "$D/gh/pr.json"
    echo "https://github.com/o/r/pull/7" ;;
  "pr list")
    if [ -f "$D/gh/pr-list.json" ]; then cat "$D/gh/pr-list.json"; else echo "pr list failed" >&2; exit 1; fi ;;
  "pr merge")
    [ -f "$D/gh/merge-fail" ] && { echo "merge failed" >&2; exit 1; }
    # while gh/merge-auto-hold exists, an --auto call writes merge-auto-held (its pid) and waits first (what happens meanwhile is
    # up to the test). Each one takes the first line of gh/merge-auto-fail and fails with it, until no line is left
    if [ "$4" = "--auto" ]; then
      i=0; while [ -f "$D/gh/merge-auto-hold" ] && [ $i -lt 1200 ]; do echo $$ > "$D/merge-auto-held"; sleep 0.05; i=$((i + 1)); done
    fi
    # GitHub shows auto-merge off after --disable-auto
    if [ "$4" = "--disable-auto" ]; then
      for f in "$D/gh/pr-$3.json" "$D/gh/pr.json"; do
        [ -f "$f" ] || continue
        sed 's/"autoMergeRequest":{[^}]*}/"autoMergeRequest":null/' "$f" > "$f.off"; mv "$f.off" "$f"; break
      done
    fi
    f="$D/gh/merge-auto-fail"
    if [ -s "$f" ] && [ "$4" = "--auto" ]; then
      text=$(sed -n 1p "$f"); sed 1d "$f" > "$f.rest"; mv "$f.rest" "$f"
      echo "${text}" >&2; exit 1
    fi
    # GitHub takes the request but gh fails: the PR has auto-merge on at the --match-head-commit head
    if [ -f "$D/gh/merge-fail-after-on" ] && [ "$4" = "--auto" ]; then
      prev=""; head=""; for a in "$@"; do [ "${prev}" = "--match-head-commit" ] && head="${a}"; prev="${a}"; done
      printf '{"url":"https://github.com/o/r/pull/%s","number":%s,"state":"OPEN","autoMergeRequest":{"enabledAt":"2026-11-16T00:00:00Z"},"mergeCommit":null,"headRefOid":"%s"}\n' "$3" "$3" "${head}" > "$D/gh/pr.json"
      echo "merge failed" >&2; exit 1
    fi
    # with gh/merge-auto-on, GitHub shows auto-merge on at the --match-head-commit head (BLOCKED: waiting for checks)
    if [ -f "$D/gh/merge-auto-on" ] && [ "$4" = "--auto" ]; then
      prev=""; head=""; for a in "$@"; do [ "${prev}" = "--match-head-commit" ] && head="${a}"; prev="${a}"; done
      printf '{"url":"https://github.com/o/r/pull/%s","number":%s,"state":"OPEN","mergeStateStatus":"BLOCKED","autoMergeRequest":{"enabledAt":"2026-11-16T00:00:00Z"},"mergeCommit":null,"headRefOid":"%s"}\n' "$3" "$3" "${head}" > "$D/gh/pr.json"
    fi
    echo ok ;;
  *) echo "unknown: $*" >&2; exit 9 ;;
esac
