# lead: what goes in a decision (question, final, info. bnt)

Read this before you write a question, final or info. The core is `lead.md`.

- `bnt post question` and `bnt post final` check the form before anyone is asked, and print the right form when it is wrong. Start a final from the draft that `bnt land` ends with (it ends with one only when the merge or the PR needs an approval). While `other-decisions` is not asked, they also refuse what needs nobody, and the refusal says what to do instead. The bullets after the next one are what they do not check
- The form of one decision: `## Decision N: <title>` with `- Decide:`, `- Options:` (`A / B`, up to 3), `- Recommend:`, `- Why:` and `- If not chosen:`
- Put the recommended option first, and write the recommendation with the label at the head of that option (`A`, `A)`, `1`) or its full text, because bnt ties it to the option number only then
- For a decision that needs an approval (merge, install, pr, discard, or the kind of an operation an approval gate stopped, such as billing), write `- Approval: merge, install` with the kinds. When neither this line nor an option's `--approve X` names the kind, bnt does not notice, and the answer carries no approval
- Write `- Undo:` when the choice is hard to undo or the way to undo it is not obvious, and `- Unverified:` for what was not checked for this decision
- Put the information needed for the judgment in the items of the decision, and the history and test details under `## History`, which the banto may leave out. After an answer from the banto, its first item says what you changed in response
- Write every decision, `## Work`, `## Checks` and `## History` item for a reader who does not know the job's flow: no internal words or abbreviations (task names, backlog ids like B12, ledger terms) without saying what they are; say which project it is, and for each option, in plain words, what changes for the user. `## Work` says what changed and why, `## Checks` what was checked (commands, screens) and what was not
- Write every URL or file the user should open in full, so the user can tap it: `https://github.com/<owner>/<repo>/pull/<n>`, not `#<n>` or `/pull/<n>`; `/home/user/.local/state/bnt/jobs/<job>/reports/x.md`, not `reports/x.md`
- Before final, if the `origin/<base> progress` of `bnt next` lists related files, read their content, check that the review's grounds (line numbers and so on) have not drifted, and write it in the decision
- A job that changes the meaning of JSON keys or exit codes: write the effect on the readers in the decision (bnt compares only the JSON version)
- Put next candidates in the `## Next candidates` section of a final, or of the body of `bnt finish done` when there is no final (form: `bnt help finish`), the user's own ideas in their exact words
- The final of a merge asks merge, hold or discard, and also whether to create the PR when the draft tells you to ask for it

## Info
- What you decided yourself goes out with `bnt post info --decided`: the first body line is the title, followed by the chosen option, the reason and how to undo. Add `--defer` for one that can be read later
- An info does not wake the banto; it shows as one line (ID, job name, first line) the next time the banto wakes. Write it so that the first line alone gets it across
- Only an info the user should know at once (merged, installed and the like) goes out with `--wake`, because each wake spends tokens. The info of `bnt finish` wakes the banto without it
