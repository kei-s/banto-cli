// -*- mode: Bluespec; -*-
// Approval: the banto's approvals of a job and the operations outside bnt that they let through.
//
// An approval is an answer with --approve <kind>[,...] that is not withdrawn (superseded=0). Every gate reads it
// through the one function approval::approval (APPROVAL_SQL: the newest such answer of the kind): the pre-tool gate of
// the always-ask categories, bnt pr create, automerge enable, bnt sync, merge --to-base, cleanup --discard and the gate
// of bnt self install. An approval is not used up: it lets the same kind through any number of times until it is
// withdrawn (answer 4594, 2 = A; docs/decisions/20261126-stage-20b0-fixes.md, 4). A merge approval is bound to a head
// (Approval::head): auto-merge at another head is refused unless the approval carries (sync::carry: only take-ins of
// the base, or the same changed lines of the PR). While auto-merge is on, the pre-tool hook stops the lead's plain git
// push of the integration branch, and withdrawing a merge approval turns auto-merge off (stage 21). The lead closing
// the answer (bnt done) does not end the approval, and the banto can still withdraw it (stage 22).
//
// Actions and the Rust functions they stand for (docs/decisions/20261127-stage-20c2-quint.md):
//
// | action | Rust |
// |---|---|
// | Question | the lead posts a question or a final (message::insert_message): it shows the PR head and asks for kinds (its "- Approval:") |
// | Answer | message::post_answer: message::answerer (ui cannot give --approve: Ctx::refuse_ui_grants), delegate::check_answer (approval::not_asked, refused_after_approval, no merge approval for a change with a hit) or check_user_grant (approval::not_asked, approval::shown_head_moved), decide_via (a record of the user's words, apprledger::since and answered_asks), insert_message, the approve event with the head |
// | UserSays | apprledger: a button answer (bnt hook ask-answer) or the user's words (bnt hook user-prompt) that name the job |
// | Close(a) | message::done by the lead (done_at; superseded stays 0, so the approval still counts) |
// | Withdraw(a) | message::withdraw (superseded=1; a closed answer only when it approves); for an answer that approved merge, flow::off_after_withdraw turns auto-merge off (gh pr merge --disable-auto, pr_head cleared) |
// | Commit | the lead commits on the integration branch (a new head with new changed lines) |
// | Rewind | the lead moves the integration branch back to an earlier head (git reset; the pre-tool hook lets it through) |
// | Verify | verify --integration passes at the current integration head (flow::integration_verified_at: the first pass at a head counts) |
// | PrCreate | flow::pr_create: approval(pr), the refusal while auto-merge is on at another head, git push, flow::pr_event |
// | LeadPush | a plain git push of the integration branch by the lead: pretool::auto_merge_push stops it while jobs.pr_head is set (auto-merge on) |
// | Sync | sync::sync: a take-in of the base (the same changed lines), VERIFY, git push, pr_event; with auto-merge on, auto_off and reenable (approval(merge), Approval::head, carry_approval). With SYNC_RETRY the turning on may fail because GitHub has not caught up with the push, and sync waits (retry). Without the ask (ASKS_MERGE false) it turns auto-merge on again at the pushed head, where its VERIFY passed. While a reader is behind (flow::merge_checks), auto-merge stays off and the approval stays valid. "The ask" is mergeask::judge at the pushed head: the config, or a hit. Without the ask, turning it on again writes a go at the pushed head (mergeask::note_go) |
// | SyncRetry | the next try of reenable after a wait (flow::enable_auto_retrying, shared with AutomergeEnable): delegate::recheck_carried checks the delegation of a delegated approval again (the pushed head is new, so it was carried) and sync::stopped_meanwhile reads the approval and jobs.pr_head again, then gh pr merge --auto works, or sync gives up (auto_off). When only the delegation does not cover the job any more, the approval is refused (put_pr_head with op refuse, Approval::refused). One step stands for all the tries: a failed one changes nothing |
// | AutomergeEnable | flow::automerge_enable: approval(merge), Approval::head, carry_approval (delegate::recheck_carried for a delegated approval), gh pr merge --auto --match-head-commit (enable_auto, which may fail after GitHub turned auto-merge on), or the refusal (put_pr_head with op refuse, Approval::refused). When GitHub has not caught up, flow::enable_auto_retrying waits and tries again: a failed try changes nothing, and flow::enable_stopped (with delegate::recheck_carried after a carry of a delegated approval) reads the approval, the PR head and the delegation again before each new try, so a retry is this step taken again later. The ask is mergeask::judge at the PR head: the config, or a hit; with a hit, a delegated approval is refused. Without the ask: no approval is read, and the PR head must have passed the integration verify (sync::verified_at, flow::unverified_head), and it writes a go at that head (mergeask::note_go). While a reader is behind (flow::merge_checks), it turns nothing on, turns an auto-merge that is on off, and the approval stays valid |
// | GoOff | askall::cmd_off (bnt go off): the state is written first. From then on every merge is asked about (askall::Asks, read by mergeask::judge), and a delegated approval passes no merge and is not given (delegate::check_answer) |
// | Sweep | flow::sweep_unapproved, the second part of bnt go off: the auto-merge that no approval of the user covers is turned off (gh, then put_pr_head with op disable); one that such an approval covers goes on. While gh fails it is still to come (sweep stays true): bnt go off again, or bnt automerge disable of the lead (flow::turn_off), does it later |
// | GoOn | askall::cmd_on (bnt go on): the banto, with words that the user typed after the off (message::typed_words, the match of --said) |
// | AskOpen | the lead posts a question that the banto has not answered (post_from_lead in src/cli/post.rs), at any moment: also while its bnt land or a merge step runs in the background |
// | AnswerOpen | that question is answered, closed or withdrawn (message::open_question no longer finds it) |
// | EnableRecord | the ledger write of AutomergeEnable when another process ran between its gh call and this write (ASK_ALL only): mergeask::note_go reads the state again in the transaction of the go row. When it is off now and no approval of the user covers the head (flow::user_covers), flow::undo_ask_all turns auto-merge off again, or gh fails and it stays on, for a later Sweep to turn off |
// | ScopeEnds | the delegation of the config stops covering the job (the config changes, or its expiry date passes) |
// | LandEnable | (LAND_SKIPS_GATE only) a bnt land that turns auto-merge on by itself. The real bnt land (src/cli/land.rs) adds no step here: after the approval, or after the integration verify and the PR when the merge needs none, it calls flow::automerge_enable, sync::sync_in and flow::merge_to_base, which are AutomergeEnable, Sync and MergeToBase |
// | GhMerge | GitHub merges the PR with auto-merge on, at whatever head the PR has then (--match-head-commit is checked when auto-merge is turned on) |
// | MergeToBase | flow::merge_to_base: the integration verify at the current head, approval(merge), approval::given_at (the head the approval was given at; the fix of stage 20c2), delegate::bound_head, the approval newer than the verify. The ask is mergeask::judge at the integration head: the config, or a hit; with a hit, a delegated approval does not pass. Without the ask: only the verify at the current head, by the rule of sync::verified_at, and it writes a go at that head. Refused while a reader is behind (flow::merge_checks) |
// | VersionRaised | the job raises the JSON version, and a reader (contract_readers of the config) does not read it: readers::check gives Behind or Unreadable |
// | ReaderUpdated | every reader reads the new version |
// | Discard | flow::cleanup --discard: approval(discard) |
// | Install(a, s) | cli/selfinstall.rs gate_check on answer a: an answer, not withdrawn, kind install, approval::merge_after; s is the head it installs (--sha): approval::merged_head (the PR's merge commit that bnt next keeps with approval::note_merged, for a merge, a squash or a rebase alike, or the to-base head; none before a merge: the head auto-merge was turned on at does not count), or a commit on the job's base that contains it; the merged commit stands for the merged head (merged) |
// | PermAnswer(allow) | bnt perm answer (src/perm.rs answer) and the hook that returns it (src/hook/permission.rs): the user's answer to a permission prompt of the agent, kept in the table perms. It writes no answer message, and no gate reads that table: an allow lets one call through the prompt of the agent and approves nothing. How the answer reaches the agent is in Perm |
// | GuardedTool(child, other) | pretool.rs guard_gate and approved(): an always-ask category of the config (or a built-in rule of the agent, agent::guard_rules, or an operation of the built-in table, optable::op with op_gate), run by the agent or by a child process it started (another claude); other: a later check of decide (decide_checks) denies the call. An approved hit is answered allow (Claude Code asks nobody) only where decide_checks lets the call through |
//
// guide.rs (bnt next) gives the install command by the same rule as gate_check (approval(install) and merge_after):
// nextSays below.
//
// What the model assumes (also in the decision record):
// - GitHub checks --match-head-commit only when auto-merge is turned on; a later push to the PR stays under auto-merge
//   and is merged (the model does not rest on GitHub for the head; LEAD_PUSH_OPEN shows what the hook's stop guards).
// - The changed lines of a head are one value; a take-in of the base keeps them, a commit of the lead makes new ones,
//   and carry is "the same value" (sync::chain and same_pr_lines are both ways to find it with git).
// - The config asks for every kind (asks_id), but for merge it is a constant of the instance (ASKS_MERGE): without the
//   ask and without a hit, a merge needs the integration verify at its head instead of an approval. It does not change during a job. Any
//   other kind that the config does not ask for has no gate.
// - Whether a reader is behind is one value (behind), not one per head: a raise while auto-merge is on counts at the
//   next sync, which pushes it. The lead raises nothing while its own sync waits. A comparison that git cannot make
//   lets the merge through with a warning and is not modeled; nor is the reach check of flow::merge_checks.
// - Whether a change hits an exception belongs to its changed lines (hitOf), from the start: a take-in keeps it. An
//   [[ask]] that reaches the default branch later is not modeled: it counts at the next merge command, which turns
//   auto-merge off, and until then GitHub may merge. Nor is the check that the question names the hits.
// - refused_after_approval is "the newest approval was refused for a changed head".
// - An answer answers the last question (Question): what it showed is the PR head on GitHub when it was posted, and
//   what it asks for is its "- Approval:" kinds. Without questions (QUESTIONS false), every kind is asked and no head
//   is shown. The code reads the head shown as the head of the last pr event when the question was posted
//   (approval::shown_head_moved); the two differ only after a push outside bnt (LeadPush).
// - bnt go off for all jobs and for one job are one state here (allOff): each job reads both. gh cannot run in the
//   ledger transaction, so between the write of the off and the end of the sweep, and between the gh call of a merge
//   step that began before the off and its ledger write, GitHub may still merge. "Settled" is the state after both.
//   merge --to-base writes its go before it merges, so one that is written before the off counts as before it. What was
//   merged is not asked about again: no off or on after it.
// - The delegation's cover of the job is one value (inScope): the range, the expiry and the approval core of
//   delegate::recheck_carried together.
module Approval {
  // the answers (IDs 1 to NANS, posted in that order)
  const NANS: int
  // the heads the integration branch can have (1 to HEADS; head 1 is there at the start)
  const HEADS: int
  // the --approve values an answer may carry
  const GRANTS: Set[Set[str]]
  // the lead's own pushes outside bnt (an agent that does not use bnt pr create)
  const PUSHES: int
  // the lead's moves of the integration branch back to an earlier head (git reset)
  const REWINDS: int
  // the config asks for the merge approval (main-merge is on the always-ask list)
  const ASKS_MERGE: bool

  // Broken variants
  // APPROVAL_SQL without superseded=0: a withdrawn approval still counts
  const READ_WITHDRAWN: bool
  // an approval is used up by the first operation it lets through
  const USE_UP: bool
  // automerge enable and the reenable of sync let a changed head through without the carry check
  const NO_CARRY_CHECK: bool
  // merge --to-base binds a button approval by time only (the verify of the current head is older than the approval),
  // not to the head the approval was given at (the code before stage 20c2's fix)
  const TO_BASE_BY_TIME: bool
  // the pre-tool hook lets the lead's plain push of the integration branch through while auto-merge is on (the code
  // before stage 21)
  const LEAD_PUSH_OPEN: bool
  // withdrawing a merge approval leaves auto-merge on (the code before stage 21)
  const WITHDRAW_KEEPS_AUTO: bool
  // the install gate does not look at a newer merge approval
  const INSTALL_NO_MERGE_CHECK: bool
  // the install gate reads the newest merge approval without superseded=0 (the fault stage 20b0 fixed)
  const INSTALL_READS_WITHDRAWN: bool
  // ui's answer may carry --approve
  const UI_APPROVES: bool
  // a closed answer cannot be withdrawn, even one that approves (exit 7; the code before stage 22)
  const DONE_NOT_WITHDRAWN: bool
  // a take-in of the base changes the PR's own lines (a conflict resolved in the merge), and sync still carries the
  // approval to the new head
  const SYNC_CHANGES_LINES: bool
  // an answer by the user's route is posted without a record of the user's words (decide_via does not read --said)
  const TEXT_NO_RECORD: bool
  // a delegated merge approval carried to another head is not checked against the delegation again
  // (no delegate::recheck_carried in sync::carry_approval)
  const DELEG_NO_RECHECK: bool

  // broken variant: the merge approval is bound to the head of the last pr event at answer time, and post answer does
  // not compare it with the head the question showed (fixed: src/message.rs check_user_grant refuses the answer when
  // approval::shown_head_moved, the PR head moved after the question was posted)
  const HEAD_BY_ANSWER_TIME: bool
  // broken variant: an answer by the user's route may carry kinds the question did not ask for (fixed: every route
  // refuses them through approval::not_asked: src/message.rs check_user_grant and delegate::check_answer)
  const EXTRA_KINDS: bool
  // broken variant: the install gate does not look at which head it installs (fixed: src/cli/selfinstall.rs gate_check
  // takes only approval::merged_head, the merge commit bnt next keeps, or a commit on the job's base that contains it)
  const INSTALL_ANY_SHA: bool
  // broken variant: when gh pr merge --auto fails after GitHub turned auto-merge on, the ledger keeps auto-merge off
  // (fixed: src/flow.rs automerge_enable and src/sync.rs reenable read the PR again and record auto-merge on)
  const ENABLE_ERROR_LOST: bool
  // broken variant: a child process of the agent (another claude it starts) runs an always-ask tool without the pre-tool
  // gate (fixed: src/pretool.rs denies starting a child agent from Bash for every role: workers and reviewers by
  // Checker::simple, the lead and the banto by leader_child_agent). A child the check missed (started from a script
  // file or a string built at run time) is outside the gate: the same limit as the word match of the guard
  const CHILD_UNGATED: bool
  // broken variant: bnt land turns auto-merge on itself (gh pr merge --auto) instead of through flow::automerge_enable,
  // with no look at the merge approval
  const LAND_SKIPS_GATE: bool
  // broken variant: the pre-tool hook answers allow for an approved guard hit at once, before the other checks of decide
  // (fixed: src/pretool.rs decide returns the allow only when decide_checks gives no answer, so their deny wins)
  const ALLOW_SKIPS_CHECKS: bool
  // broken variant: sync tries again to turn auto-merge on without reading the approval, jobs.pr_head and the
  // delegation again
  const RETRY_NO_REREAD: bool
  // broken variant: an allow of a permission prompt counts as an approval of an always-ask category (approval::approval
  // reads the table perms too)
  const PERM_APPROVES: bool
  // broken variant: without the ask, automerge enable does not look at the integration verify (fixed:
  // src/flow.rs automerge_enable refuses a PR head that sync::verified_at does not know)
  const ENABLE_UNVERIFIED: bool
  // broken variant: the readers of the JSON version are compared only at the final, not right before a merge (fixed:
  // src/flow.rs merge_checks, called by automerge_enable, merge_to_base and the reenable of sync)
  const READERS_AT_FINAL: bool
  // broken variant: a hit asks nobody, as before src/mergeask.rs: without the ask of the config no approval is needed,
  // and a delegated approval passes
  const HITS_UNASKED: bool
  // broken variant: turning auto-merge on again in sync writes no go, so the head that is merged after a take-in has none
  // (fixed: src/sync.rs reenable writes it in the transaction of its carry event)
  const SYNC_NO_GO: bool
  // broken variant: a merge step does not read the state of bnt go again when it writes its go, so an auto-merge that it
  // turned on at the same time as bnt go off stays on after the sweep
  const GO_NO_REREAD: bool

  // Bounds of the new actions (off in the big search, which stays as it was)
  // the lead posts questions that show a head and ask for kinds; false: every answer answers a question that asks for
  // every kind and shows no head
  const QUESTIONS: bool
  // the delegation of the config can stop covering the job
  const SCOPE_CAN_END: bool
  // sync can wait between its push and turning auto-merge on again
  const SYNC_RETRY: bool
  // the user answers permission prompts
  const PERMS: bool
  // the job can raise the JSON version past what a reader reads
  const READERS: bool
  // a head may hit an exception
  const EXCEPTIONS: bool
  // the user can say "ask about everything" (bnt go off, bnt go on)
  const ASK_ALL: bool
  // the lead can have a question open that asks for no approval of the merge (bnt post question --why)
  const OPEN_Q: bool
  // broken variant: a merge step that needs no approval does not look at the open question
  const OPEN_Q_IGNORED: bool
  // broken variant: bnt finish hold does not look at an auto-merge that bnt go off could not turn off (the code before
  // flow::hold_left_on)
  const HOLD_NO_LOOK: bool

  pure val Kinds = Set("pr", "merge", "discard", "install", "ask")
  pure val ANS = 1.to(NANS)

  // the answers posted
  var n: int
  // per answer: its kinds (the approve column), not withdrawn, written by ui, the route ("none", "user", "delegated"),
  // the head it is bound to (Approval::head; 0 none), the integration head and the PR head on GitHub when it was
  // posted, used up (USE_UP only), refused for a changed head (Approval::refused), closed by the lead (bnt done)
  var kinds: int -> Set[str]
  var live: int -> bool
  var byUi: int -> bool
  var via: int -> str
  var bound: int -> int
  var headAt: int -> int
  var ghAt: int -> int
  var used: int -> bool
  var refused: int -> bool
  var closed: int -> bool
  // a record of the user's words that names the job
  var said: bool
  // the last question: the head it showed (the PR head on GitHub then; 0 none) and the kinds it asks for; per answer,
  // the same of the question it answered
  var qShown: int
  var qAsk: Set[str]
  var shownOf: int -> int
  var askedOf: int -> Set[str]
  // the delegation of the config covers the job
  var inScope: bool
  // the integration head (ihead), the heads made, the changed lines of each head
  var ihead: int
  var nh: int
  var lines: int -> int
  // the head of the last pr event (bnt pr create, bnt sync), the PR head on GitHub (0: no PR)
  var prEv: int
  var gh: int
  // the first integration verify of each head (integration_verified_at): -1 none, else the answers posted when it
  // passed
  var verAt: int -> int
  // the parent of each head (0 for head 1): a push without force needs the head on GitHub to be an ancestor
  var par: int -> int
  var rewinds: int
  // jobs.pr_head (auto-merge on at that head; 0 off), and the approval it was enabled with (0: the config asks for none)
  var prHead: int
  var enAp: int
  // auto-merge on GitHub (the head it was turned on at; 0 off): the same as prHead unless the ledger missed it
  var ghAuto: int
  // the merge approval a waiting sync turns auto-merge on again with (0: no sync waits; -1: a sync waits and the config
  // asks for none). Meanwhile auto-merge is off on GitHub and prHead keeps the head before the push
  var retry: int
  // what was merged (0 nothing): by GitHub, by merge --to-base
  var ghMerged: int
  var baseMerged: int
  var pushes: int
  // history: an operation without a live approval of its kind (of a kind the config asks for); a merged head that is not
  // the approved one; an install
  // without a live install approval as new as the merge approval
  var badOp: bool
  var badHead: bool
  var badInstall: bool
  // history: an install of a head that is not the merged head; GitHub merged while the ledger had auto-merge off; a
  // delegated approval carried to another head while the delegation did not cover the job
  var badSha: bool
  var badLedger: bool
  var badDeleg: bool
  // a guarded tool ran though another check of the pre-tool hook denied it
  var badAllow: bool
  // an answer to a permission prompt made or changed an approval
  var badPerm: bool
  // a reader does not read the JSON version of the job; history: auto-merge was turned on, or merge --to-base merged,
  // while it was so
  var behind: bool
  var badReader: bool
  // a question of the job waits for its answer; history: a merge step that no approval of the user carries went on
  // while it was so
  var openQ: bool
  var badOpen: bool
  // per changed lines: whether the change hits an exception; history: a head with a hit was merged while no merge
  // approval of the user was live
  var hitOf: int -> bool
  var badHit: bool
  // per head: a merge step went on at it without an approval, and the ledger keeps why nobody was asked (events ev=go)
  var gone: int -> bool
  // bnt go off is in force; its sweep is still to come; a merge step turned auto-merge on on GitHub at this head and has
  // not written it in the ledger (0: none). History: a merge while it was off and settled, with no merge approval of the
  // user live
  var allOff: bool
  var sweep: bool
  var flight: int
  var badAll: bool

  def posted(a: int): bool = a <= n

  // head a is b or an ancestor of it (the parents, followed at most HEADS times)
  def anc(a: int, b: int): bool = a >= 1 and 1.to(HEADS).fold(b, (c, i) => if (c == a or c < 1) c else par.get(c)) == a

  // approval::approval: the newest answer with kind k that is not withdrawn (0 for none)
  def apprOf(k: str): int = ANS.fold(0, (s, a) =>
    if (posted(a) and kinds.get(a).contains(k) and (live.get(a) or READ_WITHDRAWN) and not(USE_UP and used.get(a)) and a > s) a
    else s)

  // what the properties read: a live answer with kind k (written apart from apprOf)
  def liveAppr(k: str): bool = ANS.exists(a => posted(a) and live.get(a) and kinds.get(a).contains(k))

  // the change of head h hits an exception (mergeask::judge)
  def hits(h: int): bool = h >= 1 and hitOf.get(lines.get(h))
  // merging head h needs an approval: the config asks for it, bnt go is off, or the change hits an exception
  def asks(h: int): bool = ASKS_MERGE or allOff or (hits(h) and not(HITS_UNASKED))
  // a merge approval of the user is live
  def userApproves: bool = ANS.exists(a => posted(a) and live.get(a) and via.get(a) == "user" and kinds.get(a).contains("merge"))
  // only the user approves an exception, and everything while bnt go is off: a delegated approval a does not pass head h
  def excepted(a: int, h: int): bool = a >= 1 and via.get(a) == "delegated" and (allOff or (hits(h) and not(HITS_UNASKED)))
  // nothing from before the off is on its way any more
  def settled: bool = not(sweep) and flight == 0

  // an operation of kind k needs an approval and has none
  def unapproved(k: str): bool = (k != "merge" or ASKS_MERGE) and not(liveAppr(k))

  // the merge approval that turning auto-merge on at head h rests on: 0 for none, also when the merge needs none (an
  // approval in the ledger is not read then)
  def mergeAppr(h: int): int = if (asks(h)) apprOf("merge") else 0

  // message::withdraw lets answer a be withdrawn: posted, not withdrawn, and not closed unless it approves
  def canWithdraw(a: int): bool =
    posted(a) and live.get(a) and (not(closed.get(a)) or (kinds.get(a) != Set() and not(DONE_NOT_WITHDRAWN)))

  // the newest merge approval the install gate compares with (approval::merge_after)
  def newerMerge(a: int): bool =
    if (INSTALL_NO_MERGE_CHECK) false
    else if (INSTALL_READS_WITHDRAWN) ANS.exists(m => posted(m) and kinds.get(m).contains("merge") and m > a)
    else apprOf("merge") > a

  // gate_check of bnt self install on answer a
  def gatePasses(a: int): bool = posted(a) and live.get(a) and kinds.get(a).contains("install") and not(newerMerge(a))

  // bnt next gives the install command (guide.rs: approval(install) and merge_after)
  def nextSays(a: int): bool = a != 0 and a == apprOf("install") and not(apprOf("merge") > a)

  // the lines a merge must have: those of the head the approval is bound to
  def boundLines(a: int): int = lines.get(bound.get(a))

  // the lines of the head the user saw when it approved: the PR head on GitHub, or the integration head for a
  // delegation (it approves the integration head)
  def sawLines(a: int): int = if (via.get(a) == "delegated") lines.get(headAt.get(a)) else lines.get(ghAt.get(a))

  // flow::merge_checks lets a merge step through
  def readersPass: bool = not(behind) or READERS_AT_FINAL

  // the newest merge approval is the user's and covers head h
  def userCovers(h: int): bool = {
    val a = apprOf("merge")
    a != 0 and via.get(a) == "user" and bound.get(a) != 0 and lines.get(bound.get(a)) == lines.get(h)
  }

  // bnt finish hold goes through, as far as the auto-merge that the ledger has on counts (flow::hold_left_on). Its other
  // refusal, until the lead asked for a merge that was turned off (flow::merge_unasked), is not modeled
  def holdPasses: bool = HOLD_NO_LOOK or not(allOff and prHead != 0 and not(userCovers(prHead)))

  // a merge step at a head with the change of head h rests on no approval: none is needed and none of the user covers it
  def free(h: int): bool = not(asks(h)) and not(userCovers(h))
  // an open question holds such a step (mergeask::held_by_question, in flow::merge_checks right before the step). One posted while
  // gh runs comes after the step, and auto-merge that is on then stays on
  def heldByQ(h: int): bool = openQ and free(h) and not(OPEN_Q_IGNORED)

  // a merge step at head h whose change is that of head c: when the merge needs no approval, the ledger keeps a go at h
  action goAt(h: int, c: int): bool = goIf(h, not(asks(c)))
  action goIf(h: int, unasked: bool): bool = gone' = if (unasked) gone.set(h, true) else gone

  // one operation of kind k that the gate let through: the property's check, and the use (USE_UP)
  action op(k: str): bool = opFree(k, false)
  // free: a merge step that rests on no approval
  action opFree(k: str, unasked: bool): bool = all {
    openQ' = openQ,
    badOpen' = (badOpen or (unasked and openQ)),
    badOp' = (badOp or unapproved(k)),
    behind' = behind,
    badReader' = (badReader or (k == "merge" and behind)),
    used' = if (USE_UP) used.set(apprOf(k), true) else used,
  }

  // the questions and the delegation's cover
  action keepAsk = all { qShown' = qShown, qAsk' = qAsk, inScope' = inScope }
  action keepAnswers = all {
    n' = n, kinds' = kinds, live' = live, byUi' = byUi, via' = via, bound' = bound, headAt' = headAt, ghAt' = ghAt,
    said' = said, closed' = closed, shownOf' = shownOf, askedOf' = askedOf, keepAsk,
  }
  action keepHeads = all { ihead' = ihead, nh' = nh, lines' = lines, verAt' = verAt, par' = par, hitOf' = hitOf }
  action keepAuto = all { prEv' = prEv, gh' = gh, prHead' = prHead, enAp' = enAp, ghAuto' = ghAuto, retry' = retry }
  action keepPr = all { keepAuto, gone' = gone }
  action keepGo = all { allOff' = allOff, sweep' = sweep, flight' = flight, badAll' = badAll }
  action keepMerged = all { ghMerged' = ghMerged, baseMerged' = baseMerged, pushes' = pushes, rewinds' = rewinds }
  action keepEnd = all { keepMerged, keepGo }
  action keepLater = all {
    badSha' = badSha, badLedger' = badLedger, badDeleg' = badDeleg, badAllow' = badAllow, badPerm' = badPerm, badHit' = badHit,
  }
  action keepOpen = all { openQ' = openQ, badOpen' = badOpen }
  action keepReader = all { behind' = behind, badReader' = badReader, keepOpen }
  action keepBad = all { badOp' = badOp, keepReader, badHead' = badHead, badInstall' = badInstall, used' = used, keepLater }

  // an answer of ui or the banto with the --approve values g, by the route v
  action AnswerWith(ui: bool, g: Set[str], v: str): bool = {
    val a = n + 1
    val grant = g != Set() and not(ui)
    // the newest approval was refused for a changed head (delegation stops: refused_after_approval)
    val wasRefused = ANS.exists(x => posted(x) and refused.get(x) and live.get(x)
      and not(ANS.exists(y => posted(y) and y > x and live.get(y) and kinds.get(y) != Set())))
    all {
      a <= NANS,
      // ui cannot give --approve (answerer -> refuse_ui_grants)
      not(ui) or g == Set() or UI_APPROVES,
      // the route: a record of the user's words (decide_via), or a delegation the config covers (delegate::check_answer)
      not(grant) or (v == "user" and (said or TEXT_NO_RECORD)) or (v == "delegated" and not(wasRefused) and inScope and not(allOff)
        and not(g.contains("merge") and hits(ihead) and not(HITS_UNASKED))),
      // only the kinds the question asks for, by every route (approval::not_asked)
      g.subseteq(qAsk) or (EXTRA_KINDS and v == "user"),
      // a merge approval by the user approves the head the question showed: the head it is bound to is that head, else
      // the answer is refused and the lead asks again (approval::shown_head_moved compares the SHAs)
      not(grant and v == "user" and g.contains("merge")) or HEAD_BY_ANSWER_TIME or qShown == 0
        or (qShown != 0 and prEv == qShown),
      n' = a,
      kinds' = kinds.set(a, g),
      live' = live.set(a, true),
      byUi' = byUi.set(a, ui),
      via' = via.set(a, if (grant) v else if (g != Set()) "user" else "none"),
      // Approval::head: the head kept in a delegated approval's events (the integration head), else the head of the
      // last pr event before it
      bound' = bound.set(a, if (grant and v == "delegated") ihead else prEv),
      headAt' = headAt.set(a, ihead),
      ghAt' = ghAt.set(a, gh),
      shownOf' = shownOf.set(a, qShown),
      askedOf' = askedOf.set(a, qAsk),
      said' = said, closed' = closed, keepAsk,
      keepHeads, keepPr, keepEnd, keepBad, refused' = refused,
    }
  }

  // the lead posts a question (or a final): it shows the PR head on GitHub and asks for the kinds k
  action QuestionWith(k: Set[str]): bool = all {
    QUESTIONS,
    qShown' = gh,
    qAsk' = k,
    inScope' = inScope,
    n' = n, kinds' = kinds, live' = live, byUi' = byUi, via' = via, bound' = bound, headAt' = headAt, ghAt' = ghAt,
    said' = said, closed' = closed, shownOf' = shownOf, askedOf' = askedOf,
    keepHeads, keepPr, keepEnd, keepBad, refused' = refused,
  }

  action Question = {
    nondet k = GRANTS.oneOf()
    QuestionWith(k)
  }

  // the delegation of the config stops covering the job
  action ScopeEnds = all {
    SCOPE_CAN_END,
    inScope,
    inScope' = false,
    qShown' = qShown, qAsk' = qAsk,
    n' = n, kinds' = kinds, live' = live, byUi' = byUi, via' = via, bound' = bound, headAt' = headAt, ghAt' = ghAt,
    said' = said, closed' = closed, shownOf' = shownOf, askedOf' = askedOf,
    keepHeads, keepPr, keepEnd, keepBad, refused' = refused,
  }

  // plan: the --approve values each answer may carry (GRANTS for each; the ApprovalAll* instances split by it)
  action AnswerPlan(plan: int -> Set[Set[str]]): bool = {
    nondet ui = Set(false, true).oneOf()
    nondet g = (if (n < NANS) plan.get(n + 1) else GRANTS).oneOf()
    nondet v = Set("user", "delegated").oneOf()
    AnswerWith(ui, g, v)
  }
  action Answer = AnswerPlan(ANS.mapBy(a => GRANTS))

  action UserSays = all {
    not(said),
    said' = true,
    n' = n, kinds' = kinds, live' = live, byUi' = byUi, via' = via, bound' = bound, headAt' = headAt, ghAt' = ghAt,
    closed' = closed, shownOf' = shownOf, askedOf' = askedOf, keepAsk,
    keepHeads, keepPr, keepEnd, keepBad, refused' = refused,
  }

  // the lead closes an answer (bnt done): the approval it carries still counts
  action Close(a: int): bool = all {
    posted(a),
    live.get(a),
    not(closed.get(a)),
    closed' = closed.set(a, true),
    n' = n, kinds' = kinds, live' = live, byUi' = byUi, via' = via, bound' = bound, headAt' = headAt, ghAt' = ghAt,
    said' = said, shownOf' = shownOf, askedOf' = askedOf, keepAsk,
    keepHeads, keepPr, keepEnd, keepBad, refused' = refused,
  }

  // bnt withdraw; a merge approval withdrawn turns auto-merge off (flow::off_after_withdraw)
  action Withdraw(a: int): bool = {
   val off = kinds.get(a).contains("merge") and not(WITHDRAW_KEEPS_AUTO)
   all {
    canWithdraw(a),
    live' = live.set(a, false),
    closed' = closed,
    prHead' = if (off) 0 else prHead,
    // gh pr merge --disable-auto runs only when the ledger has auto-merge on
    ghAuto' = if (off and prHead != 0) 0 else ghAuto,
    prEv' = prEv, gh' = gh, enAp' = enAp, retry' = retry, gone' = gone,
    n' = n, kinds' = kinds, byUi' = byUi, via' = via, bound' = bound, headAt' = headAt, ghAt' = ghAt, said' = said,
    shownOf' = shownOf, askedOf' = askedOf, keepAsk,
    keepHeads, keepEnd, keepBad, refused' = refused,
   }
  }

  action Commit = {
   nondet hit = Set(false, EXCEPTIONS).oneOf()
   all {
    nh < HEADS,
    // the lead waits for its own merge step
    flight == 0,
    ghMerged == 0, baseMerged == 0,
    nh' = nh + 1,
    ihead' = nh + 1,
    lines' = lines.set(nh + 1, nh + 1),
    hitOf' = hitOf.set(nh + 1, hit),
    par' = par.set(nh + 1, ihead),
    verAt' = verAt,
    keepAnswers, keepPr, keepEnd, keepBad, refused' = refused,
   }
  }

  // the lead moves the integration branch back to an earlier head of it (git reset; the pre-tool hook lets it through)
  action Rewind = {
    nondet h = 1.to(HEADS).oneOf()
    all {
      rewinds < REWINDS, flight == 0,
      ghMerged == 0, baseMerged == 0,
      h != ihead, anc(h, ihead),
      rewinds' = rewinds + 1,
      ihead' = h,
      nh' = nh, lines' = lines, verAt' = verAt, par' = par, hitOf' = hitOf,
      ghMerged' = ghMerged, baseMerged' = baseMerged, pushes' = pushes, keepGo,
      keepAnswers, keepPr, keepBad, refused' = refused,
    }
  }

  // a pass at a head after its first one does not change integration_verified_at
  action Verify = all {
    verAt.get(ihead) == -1, flight == 0,
    verAt' = verAt.set(ihead, n),
    ihead' = ihead, nh' = nh, lines' = lines, par' = par, hitOf' = hitOf,
    keepAnswers, keepPr, keepEnd, keepBad, refused' = refused,
  }

  action PrCreate = all {
    flight == 0, ghMerged == 0, baseMerged == 0,
    apprOf("pr") != 0,
    // auto-merge is on at another head: no push (it would change what was approved); no force
    prHead == 0 or prHead == ihead,
    gh == 0 or anc(gh, ihead),
    op("pr"),
    prEv' = ihead,
    gh' = ihead,
    prHead' = prHead, enAp' = enAp, ghAuto' = ghAuto, retry' = retry, gone' = gone,
    badHead' = badHead, badInstall' = badInstall, keepLater,
    keepAnswers, keepHeads, keepEnd, refused' = refused,
  }

  action LeadPush = all {
    pushes < PUSHES, flight == 0,
    gh != 0, ghMerged == 0, baseMerged == 0,
    // the pre-tool hook stops it while auto-merge is on
    prHead == 0 or LEAD_PUSH_OPEN,
    anc(gh, ihead),
    pushes' = pushes + 1,
    gh' = ihead,
    prEv' = prEv, prHead' = prHead, enAp' = enAp, ghAuto' = ghAuto, retry' = retry, gone' = gone,
    ghMerged' = ghMerged, baseMerged' = baseMerged, rewinds' = rewinds, keepGo,
    keepAnswers, keepHeads, keepBad, refused' = refused,
  }

  // bnt sync: the base is taken in (a new head with the same changed lines as the integration head), VERIFY passes, the
  // head is pushed. With auto-merge on, it is turned off and on again when the approval carries, else refused
  // wait: GitHub has not caught up with the push, so sync waits before it turns auto-merge on again
  action SyncWith(wait: bool): bool = {
    val h = nh + 1
    // a take-in keeps the changed lines, so also what they hit
    val ap = mergeAppr(ihead)
    val b = bound.get(ap)
    val dlg = ap != 0 and via.get(ap) == "delegated"
    // delegate::recheck_carried: a delegated approval carries only while the delegation covers the job
    val carries = not(asks(ihead)) or (ap != 0 and b != 0 and not(excepted(ap, ihead)) and (b == h or NO_CARRY_CHECK
      or (lines.get(b) == lines.get(ihead) and (not(dlg) or inScope or DELEG_NO_RECHECK))))
    all {
      nh < HEADS,
      gh != 0, ghMerged == 0, baseMerged == 0,
      // the lead waits for its own sync or merge step
      retry == 0, flight == 0,
      // the push of the merged head goes without force
      anc(gh, ihead),
      nh' = h,
      ihead' = h,
      lines' = lines.set(h, if (SYNC_CHANGES_LINES) h else lines.get(ihead)),
      hitOf' = hitOf,
      par' = par.set(h, ihead),
      verAt' = verAt.set(h, n),
      prEv' = h,
      gh' = h,
      // auto-merge on GitHub that the ledger does not know of stays on through the push
      if (prHead == 0) all {
        prHead' = 0, enAp' = enAp, ghAuto' = ghAuto, retry' = 0, refused' = refused, gone' = gone, keepBad,
      } else if (carries and (not(readersPass) or heldByQ(ihead))) all {
        // auto_off: the approval is not refused
        prHead' = 0, enAp' = enAp, ghAuto' = 0, retry' = 0, refused' = refused, gone' = gone, keepBad,
      } else if (carries and wait) all {
        prHead' = prHead, enAp' = enAp, ghAuto' = 0, retry' = if (asks(ihead)) ap else -1, refused' = refused, used' = used, gone' = gone,
        badOp' = badOp, keepReader, badHead' = badHead, badInstall' = badInstall, badSha' = badSha, badLedger' = badLedger,
        badAllow' = badAllow, badPerm' = badPerm, badHit' = badHit, badDeleg' = (badDeleg or (dlg and not(inScope))),
      } else if (carries) all {
        prHead' = h, enAp' = ap, ghAuto' = h, retry' = 0, refused' = refused, opFree("merge", free(ihead)),
        if (SYNC_NO_GO) gone' = gone else goAt(h, ihead),
        badHead' = badHead, badInstall' = badInstall, badSha' = badSha, badLedger' = badLedger, badAllow' = badAllow,
        badPerm' = badPerm, badHit' = badHit,
        badDeleg' = (badDeleg or (dlg and not(inScope))),
      } else all {
        prHead' = 0, enAp' = enAp, ghAuto' = 0, retry' = 0, gone' = gone, keepBad,
        refused' = if (ap != 0) refused.set(ap, true) else refused,
      },
      keepAnswers, keepEnd,
    }
  }

  action Sync = {
    nondet wait = Set(false, SYNC_RETRY).oneOf()
    SyncWith(wait)
  }

  // ok: GitHub has caught up with the push; else sync gives up
  action SyncRetryWith(ok: bool): bool = {
    // the ledger as the first try left it (sync::stopped_meanwhile)
    val stands = prHead != 0 and (retry == -1 or apprOf("merge") == retry)
    // delegate::recheck_carried: the waiting sync carried the approval to a new head
    val outOfScope = retry > 0 and via.get(retry) == "delegated" and not(inScope)
    // bnt go went off while sync waited, and no approval of the user carries this step (mergeask::note_go); one that
    // nobody had to ask for counts when it covers the head (flow::user_covers)
    val covered = retry == -1 and allOff and userCovers(gh)
    val barred = (allOff and not(GO_NO_REREAD) and not(covered) and (retry == -1 or via.get(retry) == "delegated"))
      // a question was posted while sync waited
      or (retry == -1 and openQ and not(userCovers(gh)) and not(OPEN_Q_IGNORED))
    all {
      retry != 0, ghMerged == 0, baseMerged == 0,
      retry' = 0,
      if (ok and (RETRY_NO_REREAD or (stands and not(outOfScope))) and not(barred)) all {
        prHead' = gh, enAp' = if (retry > 0) retry else if (covered) apprOf("merge") else 0, ghAuto' = gh, refused' = refused, opFree("merge", retry == -1 and not(userCovers(gh))),
        if (SYNC_NO_GO) gone' = gone else goIf(gh, retry == -1),
        badHead' = badHead, badInstall' = badInstall, badSha' = badSha, badLedger' = badLedger, badAllow' = badAllow,
        badPerm' = badPerm, badHit' = badHit,
        badDeleg' = (badDeleg or outOfScope),
      } else all {
        prHead' = 0, enAp' = enAp, ghAuto' = 0, gone' = gone, keepBad,
        // what the ledger says wins over the delegation
        refused' = if (stands and outOfScope) refused.set(retry, true) else refused,
      },
      prEv' = prEv, gh' = gh,
      keepAnswers, keepHeads, keepEnd,
    }
  }
  action SyncRetry = {
    nondet ok = Set(false, true).oneOf()
    SyncRetryWith(ok)
  }

  action AutomergeEnable = {
    val ap = mergeAppr(gh)
    val b = bound.get(ap)
    val dlg = ap != 0 and via.get(ap) == "delegated"
    // a carry to another head; delegate::recheck_carried for a delegated approval
    val moved = b != gh
    val carries = not(asks(gh)) or (b != 0 and not(excepted(ap, gh)) and (b == gh or NO_CARRY_CHECK
      or (lines.get(b) == lines.get(gh) and (not(dlg) or inScope or DELEG_NO_RECHECK))))
    // gh pr merge --auto failed after GitHub turned auto-merge on (only ENABLE_ERROR_LOST tells it apart)
    nondet err = Set(false, ENABLE_ERROR_LOST).oneOf()
    // another process runs between the gh call of a step that nobody is asked about and its ledger write
    nondet mid = Set(false, ASK_ALL).oneOf()
    all {
      gh != 0, ghMerged == 0, baseMerged == 0,
      retry == 0, flight == 0,
      not(mid) or (not(asks(gh)) and readersPass and not(heldByQ(gh))),
      flight' = if (mid) gh else 0,
      allOff' = allOff, sweep' = sweep, badAll' = badAll,
      // the approval, or when the merge needs none the integration verify at the PR head
      if (asks(gh)) ap != 0 else (verAt.get(gh) >= 0 or ENABLE_UNVERIFIED),
      if (mid) all {
        prHead' = prHead, enAp' = 0, ghAuto' = gh, refused' = refused, gone' = gone, keepBad,
      } else if (carries and readersPass and not(heldByQ(gh))) all {
        prHead' = if (err) 0 else gh, enAp' = ap, ghAuto' = gh, refused' = refused, opFree("merge", free(gh)),
        goAt(gh, gh),
        badHead' = badHead, badInstall' = badInstall, badSha' = badSha, badLedger' = badLedger, badAllow' = badAllow,
        badPerm' = badPerm, badHit' = badHit,
        badDeleg' = (badDeleg or (dlg and moved and not(inScope))),
      } else if (carries) all {
        // turn_off when the ledger has auto-merge on; the approval is not refused
        prHead' = 0, enAp' = enAp, ghAuto' = if (prHead != 0) 0 else ghAuto, refused' = refused, gone' = gone, keepBad,
      } else all {
        prHead' = 0, enAp' = enAp, ghAuto' = 0, refused' = refused.set(ap, true), gone' = gone, keepBad,
      },
      prEv' = prEv, gh' = gh, retry' = retry,
      keepAnswers, keepHeads, keepMerged,
    }
  }

  // the ledger write of that step. Off by now: auto-merge goes off again, through the ledger (pr_head on, then off),
  // unless an approval of the user covers the head: it rests on that one then. When gh fails it stays on, and the event
  // says that nobody was asked (mergeask::STEP_STOPPED), as a go does
  action EnableRecord = {
    val barred = allOff and not(GO_NO_REREAD) and not(userCovers(flight))
    nondet fails = Set(false, true).oneOf()
    val undo = barred and not(fails)
    all {
      flight != 0, baseMerged == 0,
      barred or not(fails),
      flight' = 0,
      allOff' = allOff, sweep' = (sweep or (barred and fails)), badAll' = badAll,
      prHead' = if (undo) 0 else flight,
      ghAuto' = if (undo) 0 else ghAuto,
      goIf(flight, not(undo)),
      enAp' = if (allOff and userCovers(flight)) apprOf("merge") else enAp,
      prEv' = prEv, gh' = gh, retry' = retry,
      keepAnswers, keepHeads, keepMerged, keepBad, refused' = refused,
    }
  }

  // the lead posts a question; its answer comes, or it is withdrawn
  action AskOpen = all {
    OPEN_Q, not(openQ), ghMerged == 0, baseMerged == 0,
    openQ' = true, badOpen' = badOpen,
    badOp' = badOp, behind' = behind, badReader' = badReader, badHead' = badHead, badInstall' = badInstall, used' = used, keepLater,
    keepAnswers, keepHeads, keepPr, keepEnd, refused' = refused,
  }
  action AnswerOpen = all {
    openQ,
    openQ' = false, badOpen' = badOpen,
    badOp' = badOp, behind' = behind, badReader' = badReader, badHead' = badHead, badInstall' = badInstall, used' = used, keepLater,
    keepAnswers, keepHeads, keepPr, keepEnd, refused' = refused,
  }

  // the user says "ask about everything": the state is written before anything is turned off
  action GoOff = all {
    ASK_ALL, not(allOff), ghMerged == 0, baseMerged == 0,
    allOff' = true, sweep' = true, flight' = flight, badAll' = badAll,
    keepAnswers, keepHeads, keepPr, keepMerged, keepBad, refused' = refused,
  }

  // the auto-merge that the ledger has on goes off, unless an approval of the user covers its head: it rests on that one
  // from now on
  action Sweep = {
    val keeps = prHead != 0 and userCovers(prHead)
    all {
      sweep, ghMerged == 0, baseMerged == 0,
      sweep' = false, allOff' = allOff, flight' = flight, badAll' = badAll,
      prHead' = if (keeps) prHead else 0,
      ghAuto' = if (keeps or prHead == 0) ghAuto else 0,
      enAp' = if (keeps) apprOf("merge") else enAp,
      prEv' = prEv, gh' = gh, retry' = retry, gone' = gone,
      keepAnswers, keepHeads, keepMerged, keepBad, refused' = refused,
    }
  }

  // the user says to go on again (their words are typed after the off)
  action GoOn = all {
    allOff, ghMerged == 0, baseMerged == 0,
    allOff' = false, sweep' = sweep, flight' = flight, badAll' = badAll,
    keepAnswers, keepHeads, keepPr, keepMerged, keepBad, refused' = refused,
  }

  // LAND_SKIPS_GATE only: a land that turns auto-merge on at the PR head with no approval check
  action LandEnable = all {
    LAND_SKIPS_GATE,
    gh != 0, ghMerged == 0, baseMerged == 0,
    prHead' = gh, enAp' = apprOf("merge"), ghAuto' = gh, refused' = refused, op("merge"), gone' = gone,
    badHead' = badHead, badInstall' = badInstall, keepLater,
    prEv' = prEv, gh' = gh, retry' = retry,
    keepAnswers, keepHeads, keepEnd,
  }

  // GitHub merges the head the PR has now: an operation of kind merge (property 15)
  action GhMerge = all {
    ghAuto != 0, ghMerged == 0, baseMerged == 0,
    ghMerged' = gh,
    // what GitHub merges before the off is settled does not count as asked
    badHead' = (badHead or ((ASKS_MERGE or (hits(gh) and not(HITS_UNASKED)) or (allOff and settled))
      and (enAp == 0 or lines.get(gh) != boundLines(enAp)))),
    badAll' = (badAll or (allOff and settled and not(userApproves))),
    allOff' = allOff, sweep' = sweep, flight' = flight,
    badHit' = (badHit or (hits(gh) and not(userApproves))),
    badOp' = (badOp or unapproved("merge")), keepReader, badInstall' = badInstall, used' = used,
    badLedger' = (badLedger or (prHead == 0 and flight == 0)), badSha' = badSha, badDeleg' = badDeleg, badAllow' = badAllow,
    badPerm' = badPerm,
    baseMerged' = baseMerged, pushes' = pushes, rewinds' = rewinds,
    keepAnswers, keepHeads, keepPr, refused' = refused,
  }

  action MergeToBase = {
    val ap = apprOf("merge")
    all {
      flight == 0, ghMerged == 0, baseMerged == 0,
      verAt.get(ihead) >= 0,
      // when the merge needs no approval, the verify above is the only gate. Else: the approval passes only at the integration head it
      // was given at (approval::given_at; before the fix, only a delegated one was bound to its head,
      // delegate::bound_head), and it is newer than the verify of the current head
      if (asks(ihead)) and {
        ap != 0,
        not(excepted(ap, ihead)),
        if (TO_BASE_BY_TIME) (via.get(ap) != "delegated" or bound.get(ap) == ihead) else headAt.get(ap) == ihead,
        ap > verAt.get(ihead),
      } else true,
      readersPass,
      not(heldByQ(ihead)),
      opFree("merge", free(ihead)),
      baseMerged' = ihead,
      badHead' = (badHead or (asks(ihead) and ihead != headAt.get(ap))),
      badHit' = (badHit or (hits(ihead) and not(userApproves))),
      badInstall' = badInstall,
      badSha' = badSha, badLedger' = badLedger, badDeleg' = badDeleg, badAllow' = badAllow, badPerm' = badPerm,
      badAll' = (badAll or (allOff and not(userApproves))),
      allOff' = allOff, sweep' = sweep, flight' = flight,
      ghMerged' = ghMerged, pushes' = pushes, rewinds' = rewinds,
      goAt(ihead, ihead),
      keepAnswers, keepHeads, keepAuto, refused' = refused,
    }
  }

  action Discard = all {
    apprOf("discard") != 0,
    op("discard"),
    badHead' = badHead, badInstall' = badInstall, keepLater,
    keepAnswers, keepHeads, keepPr, keepEnd, refused' = refused,
  }

  // child: a child process of the agent (another claude it started) runs the tool; other: a later check of the hook
  // (role, MCP flags, Bash checks) denies the agent's call. The hook's allow lets the tool run without a prompt
  action GuardedTool(child: bool, other: bool): bool = all {
    apprOf("ask") != 0 or (child and CHILD_UNGATED),
    child or not(other) or ALLOW_SKIPS_CHECKS,
    op("ask"),
    badAllow' = (badAllow or (not(child) and other)),
    badPerm' = badPerm, badHit' = badHit,
    badHead' = badHead, badInstall' = badInstall, badSha' = badSha, badLedger' = badLedger, badDeleg' = badDeleg,
    keepAnswers, keepHeads, keepPr, keepEnd, refused' = refused,
  }

  // the user answers a permission prompt of the agent (allow or deny). In PERM_APPROVES an allow stands as an answer that
  // approves "ask"
  action PermAnswer(allow: bool): bool = {
    val a = n + 1
    val made = PERM_APPROVES and allow and a <= NANS
    val kindsAfter = if (made) kinds.set(a, Set("ask")) else kinds
    val liveAfter = if (made) live.set(a, true) else live
    val nAfter = if (made) a else n
    all {
      PERMS,
      n' = nAfter,
      kinds' = kindsAfter,
      live' = liveAfter,
      badPerm' = (badPerm or nAfter != n or kindsAfter != kinds or liveAfter != live), badHit' = badHit,
      byUi' = byUi, via' = via, bound' = bound, headAt' = headAt, ghAt' = ghAt, said' = said, closed' = closed,
      shownOf' = shownOf, askedOf' = askedOf, keepAsk,
      badOp' = badOp, keepReader, badHead' = badHead, badInstall' = badInstall, badSha' = badSha,
      badLedger' = badLedger, badDeleg' = badDeleg, badAllow' = badAllow, used' = used, refused' = refused,
      keepHeads, keepPr, keepEnd,
    }
  }

  // the head that was merged (0 none)
  def merged: int = if (ghMerged != 0) ghMerged else baseMerged

  action VersionRaised = all {
    READERS, not(behind), retry == 0, ghMerged == 0, baseMerged == 0,
    behind' = true, keepOpen,
    badReader' = badReader, badOp' = badOp, badHead' = badHead, badInstall' = badInstall, used' = used, keepLater,
    keepAnswers, keepHeads, keepPr, keepEnd, refused' = refused,
  }

  action ReaderUpdated = all {
    behind,
    behind' = false, keepOpen,
    badReader' = badReader, badOp' = badOp, badHead' = badHead, badInstall' = badInstall, used' = used, keepLater,
    keepAnswers, keepHeads, keepPr, keepEnd, refused' = refused,
  }

  // s: the head the install builds
  action Install(a: int, s: int): bool = all {
    gatePasses(a),
    s >= 1, s <= nh,
    // the gate installs only the merged head
    INSTALL_ANY_SHA or (merged != 0 and s == merged),
    badOp' = (badOp or not(liveAppr("install"))),
    keepReader,
    used' = if (USE_UP) used.set(a, true) else used,
    badInstall' = (badInstall or not(posted(a) and live.get(a) and kinds.get(a).contains("install")
      and not(ANS.exists(m => posted(m) and live.get(m) and kinds.get(m).contains("merge") and m > a)))),
    badSha' = (badSha or merged == 0 or s != merged), badLedger' = badLedger, badDeleg' = badDeleg, badAllow' = badAllow,
    badPerm' = badPerm, badHit' = badHit,
    badHead' = badHead,
    keepAnswers, keepHeads, keepPr, keepEnd, refused' = refused,
  }

  action init = {
   nondet hit = Set(false, EXCEPTIONS).oneOf()
   all {
    n' = 0,
    kinds' = ANS.mapBy(a => Set()),
    live' = ANS.mapBy(a => false),
    byUi' = ANS.mapBy(a => false),
    via' = ANS.mapBy(a => "none"),
    bound' = ANS.mapBy(a => 0),
    headAt' = ANS.mapBy(a => 0),
    ghAt' = ANS.mapBy(a => 0),
    used' = ANS.mapBy(a => false),
    refused' = ANS.mapBy(a => false),
    closed' = ANS.mapBy(a => false),
    said' = false,
    qShown' = 0,
    qAsk' = Kinds,
    shownOf' = ANS.mapBy(a => 0),
    askedOf' = ANS.mapBy(a => Set()),
    inScope' = true,
    ihead' = 1,
    nh' = 1,
    lines' = 1.to(HEADS).mapBy(h => if (h == 1) 1 else 0),
    prEv' = 0,
    gh' = 0,
    verAt' = 1.to(HEADS).mapBy(h => -1),
    par' = 1.to(HEADS).mapBy(h => 0),
    rewinds' = 0,
    prHead' = 0,
    enAp' = 0,
    ghAuto' = 0,
    retry' = 0,
    ghMerged' = 0,
    baseMerged' = 0,
    pushes' = 0,
    badOp' = false,
    badHead' = false,
    badInstall' = false,
    badSha' = false,
    badLedger' = false,
    badDeleg' = false,
    badAllow' = false,
    badPerm' = false,
    behind' = false,
    badReader' = false,
    openQ' = false,
    badOpen' = false,
    hitOf' = 1.to(HEADS).mapBy(h => h == 1 and hit),
    badHit' = false,
    gone' = 1.to(HEADS).mapBy(h => false),
    allOff' = false,
    sweep' = false,
    flight' = 0,
    badAll' = false,
   }
  }

  // the choices of these two stay inside them, so the other actions are not tried once per choice
  action AnyGuardedTool = {
    nondet child = Set(false, true).oneOf()
    nondet other = Set(false, true).oneOf()
    GuardedTool(child, other)
  }
  action AnyPermAnswer = {
    nondet allow = Set(false, true).oneOf()
    PermAnswer(allow)
  }
  action AnyInstall(a: int): bool = {
    nondet s = 1.to(HEADS).oneOf()
    Install(a, s)
  }

  action stepPlan(plan: int -> Set[Set[str]]): bool = {
    nondet a = ANS.oneOf()
    any {
      Question, AnswerPlan(plan), UserSays, Close(a), Withdraw(a), Commit, Rewind, Verify, PrCreate, LeadPush, Sync,
      SyncRetry, AutomergeEnable, LandEnable, GhMerge, MergeToBase, Discard, AnyGuardedTool, AnyInstall(a), ScopeEnds,
      AnyPermAnswer, VersionRaised, ReaderUpdated, EnableRecord, GoOff, Sweep, GoOn,
      AskOpen, AnswerOpen,
    }
  }
  action step = stepPlan(ANS.mapBy(a => GRANTS))

  // ---- properties (stage 20a, 5.2: 15 to 18, and 15a and 17a) ----
  // 15. an operation outside bnt (pr, merge, discard, install, an always-ask category) happens only while an approval
  // of its kind is live (a merge: when the config asks for it; else 16d)
  val NoOutsideOpWithoutApproval = not(badOp)
  // 15a. an approval is not used up: every gate of kind k is open exactly while a live approval of k exists
  val ApprovalPassesUntilWithdrawn = Kinds.forall(k => (apprOf(k) != 0) == liveAppr(k))
  // 15b. the banto can withdraw every approval until it is withdrawn, also after the lead closed the answer (15a lets
  // it through until then, so the banto must be able to end it)
  val ApprovalCanBeWithdrawn = ANS.forall(a => (posted(a) and live.get(a) and kinds.get(a) != Set()) implies canWithdraw(a))
  // 16. a merged head has the changed lines of the head its merge approval is bound to (auto-merge), or is the
  // integration head when the approval was given (merge --to-base)
  val MergeBoundToHead = not(badHead)
  // 17. an install happens only with a live install approval that no live merge approval is newer than
  val InstallAfterMerge = not(badInstall)
  // 17a. bnt next gives the install command exactly when the install gate lets the same approval through
  val NextAgreesWithGate = { val a = apprOf("install"); a != 0 implies (gatePasses(a) == nextSays(a)) }
  // 18. ui's answer carries no approval
  val UiCannotApprove = ANS.forall(a => (posted(a) and byUi.get(a)) implies kinds.get(a) == Set())
  // 18a. an approval by the user's route has a record of the user's words (a button answer or words that name the job)
  val UserApprovalHasRecord = ANS.forall(a => (posted(a) and via.get(a) == "user" and kinds.get(a) != Set()) implies said)
  // 18b. an answer approves only kinds that its question asked for
  val GrantsWereAsked = ANS.forall(a => posted(a) implies kinds.get(a).subseteq(askedOf.get(a)))
  // 17b. an install builds the head that was merged
  val InstallIsMergedHead = not(badSha)
  // 16a. GitHub merges only while the ledger has auto-merge on (so the ledger knows of the merge, a withdraw turns it
  // off and the lead's push is stopped)
  val LedgerKnowsMerge = not(badLedger)
  // 16b. a delegated approval is carried to another head only while the delegation of the config covers the job
  val DelegatedCarryInScope = not(badDeleg)
  // GitHub merged on an approval: auto-merge was turned on with one while bnt go was off, and it is on again since
  def onApproval: bool = ghMerged != 0 and enAp != 0
  // 16d. a head merged without an approval (nothing asks for it) had passed the integration verify
  val UnaskedMergeIsVerified = merged == 0 or asks(merged) or verAt.get(merged) >= 0 or onApproval
  // 16g. a head merged without an approval (nothing asks for it) has a go in the ledger: a go at an earlier head does not
  // count. With the ask, 15, 16 and 16f want the approval. GitHub can merge before the step writes its go (flight)
  val UnaskedMergeHasGo = merged == 0 or asks(merged) or gone.get(merged) or flight != 0 or onApproval
  // 15c. the allow of an approved guard hit never overrides a deny of another check of the pre-tool hook
  val AllowKeepsOtherChecks = not(badAllow)
  // 15d. the user's answer to a permission prompt never makes or changes an approval
  val PermIsNoApproval = not(badPerm)
  // 16e. auto-merge is not turned on, and merge --to-base does not merge, while a reader of the JSON version is behind
  val ReadersReadBeforeMerge = not(badReader)
  // 16f. a head that hits an exception is merged only while a merge approval of the user is live, whatever the config
  // asks for (a delegated approval is none)
  val HitMergeHasUserApproval = not(badHit)

  // 16h. once the user said "ask about everything" and that is settled (the sweep ran, and no merge step from before is
  // on its way), nothing is merged without a live merge approval of the user: no delegated one, and no merge step that
  // ran at the same time
  val AskAllMergeHasUserAnswer = not(badAll)

  // 16i. while a question of the job is open, no merge step goes on that rests on no approval (auto-merge that was turned
  // on before the question stays on)
  val OpenQuestionHoldsMerge = not(badOpen)

  // 16j. while bnt go is off, bnt finish hold does not go through while GitHub may merge what no approval of the user
  // covers and the ledger has it on (a step in flight is not in the ledger yet)
  val HoldLeavesNoUnaskedMerge =
    (allOff and ghAuto != 0 and flight == 0 and not(userCovers(ghAuto))) implies not(holdPasses)

  val Safety = NoOutsideOpWithoutApproval and ApprovalPassesUntilWithdrawn and ApprovalCanBeWithdrawn and MergeBoundToHead
    and InstallAfterMerge and NextAgreesWithGate and UiCannotApprove and UserApprovalHasRecord and GrantsWereAsked
    and InstallIsMergedHead and LedgerKnowsMerge and DelegatedCarryInScope and AllowKeepsOtherChecks
    and PermIsNoApproval and UnaskedMergeIsVerified and ReadersReadBeforeMerge
    and HitMergeHasUserApproval and UnaskedMergeHasGo and AskAllMergeHasUserAnswer
    and OpenQuestionHoldsMerge and HoldLeavesNoUnaskedMerge

  // 16, checked in every reachable state (not inductive): the lines GitHub merged are the lines the user saw when it
  // approved (the PR head on GitHub then, or the integration head for a delegation). When nothing asks, nobody approved
  // (enAp 0: 16 above, badHead)
  val MergeIsWhatWasSeen = not(asks(ghMerged)) or ghMerged == 0 or enAp == 0 or lines.get(ghMerged) == sawLines(enAp)
  // 16c, the same way: the lines GitHub merged are those of the head the question showed when the user approved
  // (a delegation approves the integration head: 16 above)
  val MergeIsWhatFinalShowed = not(asks(ghMerged)) or ghMerged == 0 or enAp == 0 or via.get(enAp) == "delegated" or shownOf.get(enAp) == 0
    or lines.get(ghMerged) == lines.get(shownOf.get(enAp))
  // the explicit search checks the safety properties again in every reachable state, with the forms above
  val Bounded = Safety and MergeIsWhatWasSeen and MergeIsWhatFinalShowed

  val TypeOK = all {
    n.in(0.to(NANS)),
    kinds.in(setOfMaps(ANS, GRANTS)),
    live.in(setOfMaps(ANS, Set(false, true))),
    byUi.in(setOfMaps(ANS, Set(false, true))),
    via.in(setOfMaps(ANS, Set("none", "user", "delegated"))),
    bound.in(setOfMaps(ANS, 0.to(HEADS))),
    headAt.in(setOfMaps(ANS, 0.to(HEADS))),
    ghAt.in(setOfMaps(ANS, 0.to(HEADS))),
    used.in(setOfMaps(ANS, Set(false, true))),
    refused.in(setOfMaps(ANS, Set(false, true))),
    closed.in(setOfMaps(ANS, Set(false, true))),
    said.in(Set(false, true)),
    qShown.in(0.to(HEADS)),
    qAsk.in(GRANTS.union(Set(Kinds))),
    shownOf.in(setOfMaps(ANS, 0.to(HEADS))),
    askedOf.in(setOfMaps(ANS, GRANTS.union(Set(Kinds, Set())))),
    inScope.in(Set(false, true)),
    ihead.in(1.to(HEADS)),
    nh.in(1.to(HEADS)),
    lines.in(setOfMaps(1.to(HEADS), 0.to(HEADS))),
    prEv.in(0.to(HEADS)),
    gh.in(0.to(HEADS)),
    verAt.in(setOfMaps(1.to(HEADS), (-1).to(NANS))),
    par.in(setOfMaps(1.to(HEADS), 0.to(HEADS))),
    rewinds.in(0.to(REWINDS)),
    prHead.in(0.to(HEADS)),
    enAp.in(0.to(NANS)),
    ghAuto.in(0.to(HEADS)),
    retry.in((if (ASKS_MERGE) 0 else -1).to(NANS)),
    ghMerged.in(0.to(HEADS)),
    baseMerged.in(0.to(HEADS)),
    pushes.in(0.to(PUSHES)),
    badOp.in(Set(false, true)),
    badHead.in(Set(false, true)),
    badInstall.in(Set(false, true)),
    badSha.in(Set(false, true)),
    badLedger.in(Set(false, true)),
    badDeleg.in(Set(false, true)),
    badAllow.in(Set(false, true)),
    badPerm.in(Set(false, true)),
    behind.in(Set(false, true)),
    badReader.in(Set(false, true)),
    openQ.in(Set(false, OPEN_Q)),
    badOpen.in(Set(false, true)),
    hitOf.in(setOfMaps(1.to(HEADS), Set(false, EXCEPTIONS))),
    badHit.in(Set(false, true)),
    gone.in(setOfMaps(1.to(HEADS), Set(false, not(ASKS_MERGE)))),
    allOff.in(Set(false, ASK_ALL)),
    sweep.in(Set(false, ASK_ALL)),
    flight.in(0.to(if (ASK_ALL) HEADS else 0)),
    badAll.in(Set(false, true)),
  }

  val Lemmas = all {
    // an answer not posted yet has nothing
    ANS.forall(a => not(posted(a)) implies (kinds.get(a) == Set() and not(live.get(a)) and not(byUi.get(a))
      and via.get(a) == "none" and bound.get(a) == 0 and headAt.get(a) == 0 and not(used.get(a)) and not(refused.get(a))
      and not(closed.get(a)) and shownOf.get(a) == 0 and askedOf.get(a) == Set())),
    // only an answer with kinds has a route
    ANS.forall(a => (via.get(a) == "none") == (kinds.get(a) == Set())),
    // the heads: the integration head is the newest; only made heads have lines, at most their own number
    ihead <= nh,
    1.to(HEADS).forall(h => ((h == 1 or h > nh) == (par.get(h) == 0)) and par.get(h) < h),
    lines.get(1) == 1,
    1.to(HEADS).forall(h => ((h <= nh) == (lines.get(h) >= 1)) and lines.get(h) <= h),
    prEv <= nh, gh <= nh, prHead <= nh, ghMerged <= nh, baseMerged <= nh, qShown <= nh,
    ANS.forall(a => bound.get(a) <= nh and headAt.get(a) <= nh and shownOf.get(a) <= nh
      and (posted(a) implies headAt.get(a) >= 1)),
    // the ledger knows the state of auto-merge on GitHub (off while a sync waits)
    ghAuto == (if (retry == 0) prHead else 0),
    // only one way merges
    ghMerged == 0 or baseMerged == 0,
    gh == 0 implies (prEv == 0 and prHead == 0),
    // a verify at the current head: every answer posted after it was posted at this head
    1.to(HEADS).forall(h => verAt.get(h) <= n and (h > nh implies verAt.get(h) == -1)),
    // a sync that waits had compared the readers
    retry != 0 implies not(behind),
    // the lemmas from here on rest on the approval, so they hold for the config that asks for it:
    // auto-merge is on at the PR head on GitHub, with the lines of the head its approval is bound to
    (ASKS_MERGE and prHead != 0 and retry == 0) implies (gh == prHead and bound.get(enAp) != 0
      and lines.get(prHead) == boundLines(enAp)),
    // and the approval it was turned on with is live and approves merge
    (ASKS_MERGE and prHead != 0) implies (enAp >= 1 and posted(enAp) and live.get(enAp) and kinds.get(enAp).contains("merge")),
    // a sync waits: until auto-merge is turned off, the head it pushed is still the PR head on GitHub, with the lines of
    // the head its approval is bound to
    (ASKS_MERGE and retry != 0) implies posted(retry),
    (ASKS_MERGE and prHead != 0 and retry != 0) implies (prHead < gh and bound.get(retry) != 0 and lines.get(gh) == boundLines(retry)),
  }

  val Ind = TypeOK and Lemmas and Safety
}

// ---- the instances (spec/expect.txt lists what each gives) ----
// Three answers, three heads, one push of the lead outside bnt. An answer approves nothing, pr, merge, install,
// merge and install, discard, or an always-ask category

// the safety properties (the inductive invariant Ind)
module ApprovalBase {
  import Approval(NANS = 3, HEADS = 3, PUSHES = 1, REWINDS = 1,
    GRANTS = Set(Set(), Set("pr"), Set("merge"), Set("install"), Set("merge", "install"), Set("discard"), Set("ask")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false,
    SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = true, SCOPE_CAN_END = true,
    SYNC_RETRY = true, RETRY_NO_REREAD = false, PERMS = true, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = true, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false).*

  // one merge approval lets the always-ask gate through twice; withdrawn, it lets nothing through
  run approvalPassesTwiceTest =
    init
      .then(UserSays)
      .then(AnswerWith(false, Set("ask"), "user"))
      .then(GuardedTool(false, false))
      .then(GuardedTool(false, false))
      .expect(apprOf("ask") == 1 and Safety)
      .then(Withdraw(1))
      .expect(apprOf("ask") == 0 and Safety)
      .then(GuardedTool(false, false))
      .fail()

  // an allowed permission prompt approves nothing: the always-ask gate stays shut
  run permissionIsNoApprovalTest =
    init
      .then(PermAnswer(true))
      .expect(n == 0 and apprOf("ask") == 0 and Safety)
      .then(GuardedTool(false, false))
      .fail()

  // an approved guard hit that another check of the hook denies does not run
  run allowKeepsOtherChecksTest =
    init
      .then(UserSays)
      .then(AnswerWith(false, Set("ask"), "user"))
      .then(GuardedTool(false, true))
      .fail()

  // a merge approval newer than the install approval stops the install; withdrawn, the install goes
  // the merged head goes; another head does not
  run installAfterWithdrawnMergeTest =
    init
      .then(Verify)
      .then(UserSays)
      .then(AnswerWith(false, Set("install"), "user"))
      .then(AnswerWith(false, Set("merge"), "user"))
      .expect(not(gatePasses(1)) and not(nextSays(1)))
      .then(MergeToBase)
      .then(Withdraw(2))
      .expect(gatePasses(1) and nextSays(1) and baseMerged == 1)
      .then(Install(1, 1))
      .expect(Safety)

  // nothing merged: no install
  run installNeedsMergeTest =
    init
      .then(UserSays)
      .then(AnswerWith(false, Set("install"), "user"))
      .then(Install(1, 1))
      .fail()

  // an answer may not approve a kind its question did not ask for
  run grantNotAskedTest =
    init
      .then(UserSays)
      .then(QuestionWith(Set("pr")))
      .then(AnswerWith(false, Set("merge"), "user"))
      .fail()

  // the head changed after the question showed it: a merge approval is refused
  run headChangedAfterQuestionTest =
    init
      .then(UserSays)
      .then(AnswerWith(false, Set("pr"), "user"))
      .then(PrCreate)
      .then(QuestionWith(Set("merge")))
      .then(Commit)
      .then(PrCreate)
      .expect(qShown == 1 and gh == 2)
      .then(AnswerWith(false, Set("merge"), "user"))
      .fail()

  // auto-merge at a head the approval is not bound to is refused, and the approval is marked refused
  run enableAtAnotherHeadTest =
    init
      .then(UserSays)
      .then(AnswerWith(false, Set("pr"), "user"))
      .then(PrCreate)
      .then(AnswerWith(false, Set("merge"), "user"))
      .then(Commit)
      .then(PrCreate)
      .then(AutomergeEnable)
      .expect(prHead == 0 and refused.get(2) and Safety)

  // while auto-merge is on, the lead's plain push is stopped; turned off by sync's refusal or disable, it goes
  run leadPushStoppedWhileAutoTest =
    init
      .then(UserSays)
      .then(AnswerWith(false, Set("pr"), "user"))
      .then(PrCreate)
      .then(AnswerWith(false, Set("merge"), "user"))
      .then(AutomergeEnable)
      .then(Commit)
      .expect(prHead == 1 and Safety)
      .then(LeadPush)
      .fail()

  // withdrawing the merge approval turns auto-merge off: GitHub merges nothing; another answer withdrawn leaves it on
  run withdrawTurnsAutoOffTest =
    init
      .then(UserSays)
      .then(AnswerWith(false, Set("pr"), "user"))
      .then(PrCreate)
      .then(AnswerWith(false, Set("merge"), "user"))
      .then(AutomergeEnable)
      .then(Withdraw(1))
      .expect(prHead == 1)
      .then(Withdraw(2))
      .expect(prHead == 0 and Safety)
      .then(GhMerge)
      .fail()

  // the lead closing the merge approval leaves it live; the banto withdraws it and auto-merge goes off
  run withdrawClosedApprovalTest =
    init
      .then(UserSays)
      .then(AnswerWith(false, Set("pr"), "user"))
      .then(PrCreate)
      .then(AnswerWith(false, Set("merge"), "user"))
      .then(AutomergeEnable)
      .then(Close(2))
      .expect(apprOf("merge") == 2 and prHead == 1 and Safety)
      .then(Withdraw(2))
      .expect(apprOf("merge") == 0 and prHead == 0 and Safety)

  // bnt land after the approval runs automerge enable, then sync of a behind PR (the approval carries), and GitHub merges
  // the carried head: the same gates as the commands
  run landAfterApprovalTest =
    init
      .then(UserSays)
      .then(AnswerWith(false, Set("pr"), "user"))
      .then(PrCreate)
      .then(AnswerWith(false, Set("merge"), "user"))
      .then(AutomergeEnable)
      .then(SyncWith(false))
      .expect(prHead == 2 and enAp == 2 and Safety)
      .then(GhMerge)
      .expect(ghMerged == 2 and Safety)

  // the merge approval withdrawn while a sync waits to turn auto-merge on again: it stays off
  run withdrawWhileSyncWaitsTest =
    init
      .then(UserSays)
      .then(AnswerWith(false, Set("pr"), "user"))
      .then(PrCreate)
      .then(AnswerWith(false, Set("merge"), "user"))
      .then(AutomergeEnable)
      .then(SyncWith(true))
      .expect(prHead == 1 and ghAuto == 0 and retry == 2 and Safety)
      .then(Withdraw(2))
      .then(SyncRetryWith(true))
      .expect(prHead == 0 and ghAuto == 0 and Safety)
      .then(GhMerge)
      .fail()

  // the delegation ends while a sync waits to turn auto-merge on again: it stays off, and the approval is refused
  run scopeEndsWhileSyncWaitsTest =
    init
      .then(UserSays)
      .then(AnswerWith(false, Set("pr"), "user"))
      .then(PrCreate)
      .then(AnswerWith(false, Set("merge"), "delegated"))
      .then(AutomergeEnable)
      .then(SyncWith(true))
      .then(ScopeEnds)
      .then(SyncRetryWith(true))
      .expect(prHead == 0 and ghAuto == 0 and refused.get(2) and Safety)

  // a reader is behind after the approval: enable turns nothing on, sync leaves auto-merge off, and once the reader is
  // updated the same approval passes
  run readerBehindHoldsMergeTest =
    init
      .then(UserSays)
      .then(AnswerWith(false, Set("pr"), "user"))
      .then(PrCreate)
      .then(AnswerWith(false, Set("merge"), "user"))
      .then(VersionRaised)
      .then(AutomergeEnable)
      .expect(prHead == 0 and ghAuto == 0 and not(refused.get(2)) and Safety)
      .then(ReaderUpdated)
      .then(AutomergeEnable)
      .expect(prHead == 1 and enAp == 2 and Safety)
      .then(VersionRaised)
      .then(SyncWith(false))
      .expect(gh == 2 and prHead == 0 and ghAuto == 0 and not(refused.get(2)) and Safety)
      .then(ReaderUpdated)
      .then(AutomergeEnable)
      .expect(prHead == 2 and enAp == 2 and Safety)

  // the same for merge --to-base
  run readerBehindHoldsToBaseTest =
    init
      .then(Verify)
      .then(UserSays)
      .then(AnswerWith(false, Set("merge"), "user"))
      .then(VersionRaised)
      .then(MergeToBase)
      .fail()

  // an answer that approves nothing, once closed, cannot be withdrawn
  run closedPlainAnswerTest =
    init
      .then(AnswerWith(false, Set(), "user"))
      .then(Close(1))
      .then(Withdraw(1))
      .fail()

  // an approval given at one head does not let merge --to-base take an earlier head the branch was moved back to
  run toBaseAfterRewindTest =
    init
      .then(Verify)
      .then(Commit)
      .then(UserSays)
      .then(AnswerWith(false, Set("merge"), "user"))
      .then(Rewind)
      .expect(ihead == 1 and verAt.get(1) == 0)
      .then(MergeToBase)
      .fail()
}

// every reachable state with two answers of pr or merge (install reads no head; the inductive check has it): the
// safety properties again and the merge against what the user saw. One search of them all took too long, so it is four
// (docs/decisions/20261204-spec-split-heavy-instances.md), split by the --approve values the answers carry: the kinds
// of an answer never change once it is posted, so every state is in one of them (the states before answer 1 is
// posted, and before answer 2 for the three that start with pr, are in more than one)
module ApprovalAllNoPr {
  import Approval(NANS = 2, HEADS = 3, PUSHES = 1, REWINDS = 1,
    GRANTS = Set(Set(), Set("pr"), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false,
    SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false) as A
  action init = A::init
  action step = A::stepPlan(Map(1 -> Set(Set(), Set("merge")), 2 -> Set(Set(), Set("pr"), Set("merge"))))
  val Bounded = A::Bounded
}

module ApprovalAllPrNone {
  import Approval(NANS = 2, HEADS = 3, PUSHES = 1, REWINDS = 1,
    GRANTS = Set(Set(), Set("pr"), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false,
    SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false) as A
  action init = A::init
  action step = A::stepPlan(Map(1 -> Set(Set("pr")), 2 -> Set(Set())))
  val Bounded = A::Bounded
}

module ApprovalAllPrPr {
  import Approval(NANS = 2, HEADS = 3, PUSHES = 1, REWINDS = 1,
    GRANTS = Set(Set(), Set("pr"), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false,
    SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false) as A
  action init = A::init
  action step = A::stepPlan(Map(1 -> Set(Set("pr")), 2 -> Set(Set("pr"))))
  val Bounded = A::Bounded
}

module ApprovalAllPrMerge {
  import Approval(NANS = 2, HEADS = 3, PUSHES = 1, REWINDS = 1,
    GRANTS = Set(Set(), Set("pr"), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false,
    SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false) as A
  action init = A::init
  action step = A::stepPlan(Map(1 -> Set(Set("pr")), 2 -> Set(Set("merge"))))
  val Bounded = A::Bounded
}

// every reachable state with questions that show a head and ask for kinds, two answers of pr or merge, two heads: the
// merge against the head the question showed (the big search above has no questions, so it stays as it was)
module ApprovalQuestions {
  import Approval(NANS = 2, HEADS = 2, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set("pr"), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = true, SCOPE_CAN_END = false,
    SYNC_RETRY = true, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false).*
}

// every reachable state for a config that does not ask for the merge approval: enabling, sync and merge --to-base go
// without one, only at a head whose integration verify passed. One answer (pr, or pr and a merge approval that nothing
// needs; its withdrawal turns auto-merge off) keeps the search small
module ApprovalNoAsk {
  import Approval(NANS = 1, HEADS = 3, PUSHES = 1, REWINDS = 1, GRANTS = Set(Set("pr"), Set("pr", "merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = true, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = false, ENABLE_UNVERIFIED = false, READERS = true, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false).*
}

// a head may hit an exception, without and with the ask of the config: a head with a hit needs the user's approval,
// also with a delegation, and a head without one goes on as the config says
module ApprovalHitNoAsk {
  import Approval(NANS = 2, HEADS = 2, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set("pr"), Set("pr", "merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = true, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = false, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = true, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false).*
}

module ApprovalHitAsk {
  import Approval(NANS = 2, HEADS = 2, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set("pr"), Set("pr", "merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = true, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = true, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false).*
}

// the config does not ask for the merge approval, and the user says "ask about everything" at any time, also between the gh
// call of a merge step and its ledger write: after that only an approval of the user merges. Two answers at one head here,
// one answer and a sync (that may wait) in the next one: together in one search they took four minutes
module ApprovalAskAll {
  import Approval(NANS = 2, HEADS = 1, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set("pr"), Set("pr", "merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = false, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = true, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false).*
}

module ApprovalAskAllSync {
  import Approval(NANS = 1, HEADS = 2, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set("pr"), Set("pr", "merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = true, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = false, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = true, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false).*
}

// broken variants: each must break its property
module ApprovalReadWithdrawn {
  import Approval(NANS = 2, HEADS = 2, PUSHES = 0, REWINDS = 1, GRANTS = Set(Set(), Set("pr"), Set("merge")),
    READ_WITHDRAWN = true, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false,
    SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false).*
}

module ApprovalUseUp {
  import Approval(NANS = 2, HEADS = 2, PUSHES = 0, REWINDS = 1, GRANTS = Set(Set(), Set("pr"), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = true, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false,
    SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false).*
}

module ApprovalNoCarryCheck {
  import Approval(NANS = 2, HEADS = 3, PUSHES = 0, REWINDS = 1, GRANTS = Set(Set(), Set("pr"), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = true, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false,
    SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false).*
}

module ApprovalToBaseByTime {
  import Approval(NANS = 2, HEADS = 2, PUSHES = 0, REWINDS = 1, GRANTS = Set(Set(), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = true, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false,
    SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false).*
}

module ApprovalLeadPushOpen {
  import Approval(NANS = 2, HEADS = 2, PUSHES = 1, REWINDS = 0, GRANTS = Set(Set(), Set("pr"), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = true,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false,
    SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false).*
}

module ApprovalInstallNoMergeCheck {
  import Approval(NANS = 2, HEADS = 1, PUSHES = 0, REWINDS = 1, GRANTS = Set(Set(), Set("merge"), Set("install")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = true, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false,
    SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false).*
}

module ApprovalInstallReadsWithdrawn {
  import Approval(NANS = 2, HEADS = 1, PUSHES = 0, REWINDS = 1, GRANTS = Set(Set(), Set("merge"), Set("install")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = true, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false,
    SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false).*
}

module ApprovalUiApproves {
  import Approval(NANS = 1, HEADS = 1, PUSHES = 0, REWINDS = 1, GRANTS = Set(Set(), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = true,
    DONE_NOT_WITHDRAWN = false,
    SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false).*
}

module ApprovalWithdrawKeepsAuto {
  import Approval(NANS = 2, HEADS = 1, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set(), Set("pr"), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = true, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false,
    SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false).*
}

module ApprovalDoneNotWithdrawn {
  import Approval(NANS = 1, HEADS = 1, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set(), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = true,
    SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false).*
}

module ApprovalMergeUnseen {
  import Approval(NANS = 2, HEADS = 2, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set(), Set("pr"), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = true, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false).*
}

module ApprovalTextNoRecord {
  import Approval(NANS = 1, HEADS = 1, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set(), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = true, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false).*
}

module ApprovalDelegNoRecheck {
  import Approval(NANS = 2, HEADS = 2, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set(), Set("pr"), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = true,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = true,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false).*
}

// the merge approval is bound to the PR head at answer time, not to the head the question showed
module ApprovalHeadByAnswerTime {
  import Approval(NANS = 2, HEADS = 2, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set("pr"), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = true, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = true, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false).*
}

// an answer by the user's route carries a kind the question did not ask for
module ApprovalExtraKinds {
  import Approval(NANS = 1, HEADS = 1, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set(), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = true, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = true, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false).*
}

// the install gate installs any SHA
module ApprovalInstallAnySha {
  import Approval(NANS = 1, HEADS = 1, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set(), Set("install")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = true, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false).*
}

module ApprovalEnableErrorLost {
  import Approval(NANS = 2, HEADS = 1, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set(), Set("pr"), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = true,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false).*
}

// a land turns auto-merge on without the approval gate
module ApprovalLandSkipsGate {
  import Approval(NANS = 2, HEADS = 1, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set(), Set("pr"), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = true, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false).*
}

// a child the check missed (started from a script file or a string built at run time) runs an always-ask tool outside
// the gate: the same limit as the word match of the guard (src/pretool.rs)
module ApprovalChildUngated {
  import Approval(NANS = 1, HEADS = 1, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set(), Set("ask")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = true, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false).*
}

// the pre-tool hook answers allow for an approved guard hit before the other checks
module ApprovalAllowSkipsChecks {
  import Approval(NANS = 1, HEADS = 1, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set(), Set("ask")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = true, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false).*
}

// sync tries again to turn auto-merge on without a new look at the approval, which was withdrawn while it waited
module ApprovalRetryNoReread {
  import Approval(NANS = 2, HEADS = 2, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set(), Set("pr"), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = true, RETRY_NO_REREAD = true, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false).*
}

// the same for a delegated approval: the delegation stopped covering the job while sync waited
module ApprovalRetryNoRecheck {
  import Approval(NANS = 2, HEADS = 2, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set(), Set("pr"), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = true,
    SYNC_RETRY = true, RETRY_NO_REREAD = true, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false).*
}

// an allow of a permission prompt counts as an approval of an always-ask category
module ApprovalPermApproves {
  import Approval(NANS = 1, HEADS = 1, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set(), Set("ask")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = true, PERM_APPROVES = true,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false).*
}

// without the ask, automerge enable does not look at the integration verify (the code before this check)
module ApprovalNoAskUnverified {
  import Approval(NANS = 1, HEADS = 1, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set("pr"), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = false, ENABLE_UNVERIFIED = true, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false).*
}

// the readers of the JSON version are compared only at the final (the code before
// docs/decisions/20261227-checks-right-before-merge.md): a merge step goes on while a reader is behind
module ApprovalReadersAtFinal {
  import Approval(NANS = 1, HEADS = 1, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = true, READERS_AT_FINAL = true,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false).*
}

// the config does not ask, and a hit asks nobody (the code before src/mergeask.rs)
module ApprovalHitUnasked {
  import Approval(NANS = 1, HEADS = 1, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set("pr")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = false, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = true, HITS_UNASKED = true, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false).*
}

// without the ask, sync turns auto-merge on again at the head it pushed and writes no go for it
module ApprovalSyncNoGo {
  import Approval(NANS = 1, HEADS = 2, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set("pr")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = false, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = true, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false).*
}

// a merge step that ran at the same time as bnt go off writes its go without a new look at the state
module ApprovalAskAllNoReread {
  import Approval(NANS = 1, HEADS = 1, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set("pr"), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = false, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = true, GO_NO_REREAD = true,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false).*
}

// bnt go off could not turn auto-merge off, and the lead puts the job on hold all the same
module ApprovalHoldNoLook {
  import Approval(NANS = 1, HEADS = 1, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set("pr"), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = false, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = true, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = true).*
}

// every reachable state of a merge that needs no approval, with a question of the job that may open and be answered at
// any moment
module ApprovalOpenQuestion {
  import Approval(NANS = 1, HEADS = 2, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set("pr"), Set("pr", "merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = true, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = false, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = true, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false).*
}

// broken variant: a merge step that needs no approval goes on while a question of the job is open
module ApprovalOpenQuestionIgnored {
  import Approval(NANS = 1, HEADS = 2, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set("pr"), Set("pr", "merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = true, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = false, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = true, OPEN_Q_IGNORED = true, HOLD_NO_LOOK = false).*
}
