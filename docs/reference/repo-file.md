# The repository's file

A repository can hold `bnt.toml` at its root. It says how `bnt` checks a change of this repository, and which changes the
user is asked about in addition to the common always-ask kinds. It can only add exceptions: no key removes a common one.

```toml
schema = 1

[check]
run = "make test"

[[ask]]
name = "stored data"
why = "a wrong migration loses data"
paths = ["db/**", "*.sql"]
added = ["DROP TABLE", "TRUNCATE"]
```

| key | needed | what it is |
|---|---|---|
| `schema` | yes | the version of this format: `1` |
| `[check] run` | no | one command that runs all tests |
| `[[ask]] name` | yes | a short name of the exception |
| `[[ask]] why` | yes | why the user is asked |
| `[[ask]] paths` | yes | one or more globs from the root of the repository, in the forms of the `Paths:` line of a brief (`*` stays in one folder, `**` crosses folders, `docs` is all under `docs`) |
| `[[ask]] added` | no | one or more texts |

## Which version counts

`bnt` reads the file from the head of the default branch: `origin/HEAD`, else the base of the job on `origin`, else the
local base. The file in the change or in a work tree does not count, so a change cannot loosen the rules it is judged by.
`bnt` uses the refs that are there and does not fetch for this.

When `bnt` cannot read the version there (broken TOML, another `schema`, a wrong type), it uses the last version that it
can read among those the default branch had, and warns with both commits. Keys that it does not know are ignored with a
warning: the file may be newer than the installed `bnt`.

## The check

The integration verify (`bnt verify --integration` and `bnt sync`) runs `[check] run` once before the VERIFY of the tasks.
Without it, `verify_full` of the [personal config](config.md) runs, and without that only the VERIFY of the tasks. When
no version of the file can be read, it is as without `[check] run`, with a warning.

The VERIFY of the tasks gets `BANTO_VERIFY_FULL_DONE=1` after it. After the integration verify passed, a `bnt sync` that
takes in the base runs only the VERIFY of the tasks.

A change that touches the file and leaves it broken, or with a key that `bnt` does not know, fails the integration verify
with exit 5 before any command runs. The message has the line and the key. Fix it in a worker task.

## The exceptions

An `[[ask]]` is hit when a path that the change adds, changes or removes matches one of `paths`. A rename counts as both
paths. With `added`, one of the added lines of such a path must also contain one of the texts (as written, upper and lower
case differ). All lines of a file that is moved to a new path count as added.

A change of the file itself needs no question when it only adds `[[ask]]`. Every other change is a reason to ask: placing
the file for the first time, removing it, removing or changing an `[[ask]]`, any other key, and a version that cannot be
read.

These two are not asked about yet: the code that decides them is there (`src/repofile.rs`), and the merge does not call
it so far.
