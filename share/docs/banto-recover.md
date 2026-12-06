# Banto: when bnt does not work (bnt)

Read this file with cat (`cat ~/.local/share/banto/banto-recover.md`). No step needs bnt to run, except the check after a rollback (step 4).

When bnt exits non-zero and shows no fix text, panics, or every command gives the same error:
1. See the situation: cat ~/.local/state/banto/status.txt
   or copy the ledger to a temporary directory and read it (do not open the real ledger with sqlite3: -readonly cannot open it without -wal and -shm,
   failing with "unable to open database file (14)", and a normal open rewrites the ledger at the checkpoint on close.
   Copy banto.db and banto.db-wal together, so that what a crashed watcher left in the WAL is visible too):
   d=$(mktemp -d) && cp ~/.local/state/banto/banto.db* "$d"/ && sqlite3 "$d/banto.db" "select name,state,note from jobs where state<>'done'"
   Unread: d=$(mktemp -d) && cp ~/.local/state/banto/banto.db* "$d"/ && sqlite3 "$d/banto.db" "select id,job,kind,recipient from messages where read_at is null"
2. Tell the user the situation and ask whether you may roll back (after getting approval)
3. See where to roll back to: sh ~/.local/share/banto/bin/bnt-rollback --list
   The first line is the current version, then releases/history (records of installs and rollbacks. Tab-separated: time, kind, version, previous version, result, SHA, note, job (install lines only)).
   Lines of kind install or seed with result ok are versions that passed the smoke test and went in (candidates to roll back to). ng-build, ng-smoke and ng-ledger are versions that did not go in
4. Roll back to the previous version: sh ~/.local/share/banto/bin/bnt-rollback
   - With no argument, it goes back one step, to the version in history installed before the current one that passed the smoke test (one still in releases)
   - Running it again goes back one more (it does not go back and forth between two versions). If there is nothing to go back to, it refuses
   - To choose a version: sh ~/.local/share/banto/bin/bnt-rollback <hash> (the version column of --list)
   - Along with the symlink, the guides installed with that version (~/.local/share/banto/*.md) and hooks.json are restored too. For an old version with no saved copy, only the symlink is restored (stderr says so)
   - After rolling back, check with ~/.local/share/banto/bin/bnt version
5. The ledger is broken (d=$(mktemp -d) && cp ~/.local/state/banto/banto.db* "$d"/ && sqlite3 "$d/banto.db" "pragma integrity_check" is not ok.
   A copy taken in the middle of a write can be off, so if it is not ok, copy again and check):
   sh ~/.local/share/banto/bin/bnt-rollback --restore <backup file name> (choose with ls ~/.local/state/banto/backup)
   (It goes back to that backup. The messages and transitions of up to the last 10 minutes after it are lost. Do not use cp)
Leads and workers do nothing and stop even if they notice bnt is broken. Only the banto rolls back with bnt-rollback.
