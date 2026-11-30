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
// | Answer | message::post_answer: message::answerer (ui cannot give --approve: Ctx::refuse_ui_grants), decide_via (a record of the user's words, apprledger::since and answered_asks) or delegate::check_answer (refused_after_approval), insert_message, the approve event with the head |
// | UserSays | apprledger: a button answer (bnt hook ask-answer) or the user's words (bnt hook user-prompt) that name the job |
// | Close(a) | message::done by the lead (done_at; superseded stays 0, so the approval still counts) |
// | Withdraw(a) | message::withdraw (superseded=1; a closed answer only when it approves); for an answer that approved merge, flow::off_after_withdraw turns auto-merge off (gh pr merge --disable-auto, pr_head cleared) |
// | Commit | the lead commits on the integration branch (a new head with new changed lines) |
// | Rewind | the lead moves the integration branch back to an earlier head (git reset; the pre-tool hook lets it through) |
// | Verify | verify --integration passes at the current integration head (flow::integration_verified_at: the first pass at a head counts) |
// | PrCreate | flow::pr_create: approval(pr), the refusal while auto-merge is on at another head, git push, flow::pr_event |
// | LeadPush | a plain git push of the integration branch by the lead: pretool::auto_merge_push stops it while jobs.pr_head is set (auto-merge on) |
// | Sync | sync::sync: a take-in of the base (the same changed lines), VERIFY, git push, pr_event; with auto-merge on, auto_off and reenable (approval(merge), Approval::head, carry_approval) |
// | AutomergeEnable | flow::automerge_enable: approval(merge), Approval::head, carry_approval, gh pr merge --auto --match-head-commit, or the refusal (put_pr_head with op refuse, Approval::refused) |
// | GhMerge | GitHub merges the PR with auto-merge on, at whatever head the PR has then (--match-head-commit is checked when auto-merge is turned on) |
// | MergeToBase | flow::merge_to_base: the integration verify at the current head, approval(merge), approval::given_at (the head the approval was given at; the fix of stage 20c2), delegate::bound_head, the approval newer than the verify |
// | Discard | flow::cleanup --discard: approval(discard) |
// | Install(a) | cli/selfinstall.rs gate_check on answer a: an answer, not withdrawn, kind install, approval::merge_after |
// | GuardedTool | pretool.rs approved(): an always-ask category of the config |
//
// guide.rs (bnt next) gives the install command by the same rule as gate_check (approval(install) and merge_after):
// nextSays below.
//
// What the model assumes (also in the decision record):
// - GitHub checks --match-head-commit only when auto-merge is turned on; a later push to the PR stays under auto-merge
//   and is merged (the model does not rest on GitHub for the head; LEAD_PUSH_OPEN shows what the hook's stop guards).
// - The changed lines of a head are one value; a take-in of the base keeps them, a commit of the lead makes new ones,
//   and carry is "the same value" (sync::chain and same_pr_lines are both ways to find it with git).
// - The config asks for every kind (asks_id); a kind it does not ask for has no gate.
// - refused_after_approval is "the newest approval was refused for a changed head".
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
  // jobs.pr_head (auto-merge on at that head; 0 off), and the approval it was enabled with
  var prHead: int
  var enAp: int
  // what was merged (0 nothing): by GitHub, by merge --to-base
  var ghMerged: int
  var baseMerged: int
  var pushes: int
  // history: an operation without a live approval of its kind; a merged head that is not the approved one; an install
  // without a live install approval as new as the merge approval
  var badOp: bool
  var badHead: bool
  var badInstall: bool

  def posted(a: int): bool = a <= n

  // head a is b or an ancestor of it (the parents, followed at most HEADS times)
  def anc(a: int, b: int): bool = a >= 1 and 1.to(HEADS).fold(b, (c, i) => if (c == a or c < 1) c else par.get(c)) == a

  // approval::approval: the newest answer with kind k that is not withdrawn (0 for none)
  def apprOf(k: str): int = ANS.fold(0, (s, a) =>
    if (posted(a) and kinds.get(a).contains(k) and (live.get(a) or READ_WITHDRAWN) and not(USE_UP and used.get(a)) and a > s) a
    else s)

  // what the properties read: a live answer with kind k (written apart from apprOf)
  def liveAppr(k: str): bool = ANS.exists(a => posted(a) and live.get(a) and kinds.get(a).contains(k))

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

  // one operation of kind k that the gate let through: the property's check, and the use (USE_UP)
  action op(k: str): bool = all {
    badOp' = (badOp or not(liveAppr(k))),
    used' = if (USE_UP) used.set(apprOf(k), true) else used,
  }

  action keepAnswers = all {
    n' = n, kinds' = kinds, live' = live, byUi' = byUi, via' = via, bound' = bound, headAt' = headAt, ghAt' = ghAt,
    said' = said, closed' = closed,
  }
  action keepHeads = all { ihead' = ihead, nh' = nh, lines' = lines, verAt' = verAt, par' = par }
  action keepPr = all { prEv' = prEv, gh' = gh, prHead' = prHead, enAp' = enAp }
  action keepEnd = all { ghMerged' = ghMerged, baseMerged' = baseMerged, pushes' = pushes, rewinds' = rewinds }
  action keepBad = all { badOp' = badOp, badHead' = badHead, badInstall' = badInstall, used' = used }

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
      // the route: a record of the user's words (decide_via), or a delegation (delegate::check_answer)
      not(grant) or (v == "user" and said) or (v == "delegated" and not(wasRefused)),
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
      said' = said, closed' = closed,
      keepHeads, keepPr, keepEnd, keepBad, refused' = refused,
    }
  }

  action Answer = {
    nondet ui = Set(false, true).oneOf()
    nondet g = GRANTS.oneOf()
    nondet v = Set("user", "delegated").oneOf()
    AnswerWith(ui, g, v)
  }

  action UserSays = all {
    not(said),
    said' = true,
    n' = n, kinds' = kinds, live' = live, byUi' = byUi, via' = via, bound' = bound, headAt' = headAt, ghAt' = ghAt,
    closed' = closed, keepHeads, keepPr, keepEnd, keepBad, refused' = refused,
  }

  // the lead closes an answer (bnt done): the approval it carries still counts
  action Close(a: int): bool = all {
    posted(a),
    live.get(a),
    not(closed.get(a)),
    closed' = closed.set(a, true),
    n' = n, kinds' = kinds, live' = live, byUi' = byUi, via' = via, bound' = bound, headAt' = headAt, ghAt' = ghAt,
    said' = said, keepHeads, keepPr, keepEnd, keepBad, refused' = refused,
  }

  // bnt withdraw; a merge approval withdrawn turns auto-merge off (flow::off_after_withdraw)
  action Withdraw(a: int): bool = all {
    canWithdraw(a),
    live' = live.set(a, false),
    closed' = closed,
    prHead' = if (kinds.get(a).contains("merge") and not(WITHDRAW_KEEPS_AUTO)) 0 else prHead,
    prEv' = prEv, gh' = gh, enAp' = enAp,
    n' = n, kinds' = kinds, byUi' = byUi, via' = via, bound' = bound, headAt' = headAt, ghAt' = ghAt, said' = said,
    keepHeads, keepEnd, keepBad, refused' = refused,
  }

  action Commit = all {
    nh < HEADS,
    ghMerged == 0, baseMerged == 0,
    nh' = nh + 1,
    ihead' = nh + 1,
    lines' = lines.set(nh + 1, nh + 1),
    par' = par.set(nh + 1, ihead),
    verAt' = verAt,
    keepAnswers, keepPr, keepEnd, keepBad, refused' = refused,
  }

  // the lead moves the integration branch back to an earlier head of it (git reset; the pre-tool hook lets it through)
  action Rewind = {
    nondet h = 1.to(HEADS).oneOf()
    all {
      rewinds < REWINDS,
      ghMerged == 0, baseMerged == 0,
      h != ihead, anc(h, ihead),
      rewinds' = rewinds + 1,
      ihead' = h,
      nh' = nh, lines' = lines, verAt' = verAt, par' = par,
      ghMerged' = ghMerged, baseMerged' = baseMerged, pushes' = pushes,
      keepAnswers, keepPr, keepBad, refused' = refused,
    }
  }

  // a pass at a head after its first one does not change integration_verified_at
  action Verify = all {
    verAt.get(ihead) == -1,
    verAt' = verAt.set(ihead, n),
    ihead' = ihead, nh' = nh, lines' = lines, par' = par,
    keepAnswers, keepPr, keepEnd, keepBad, refused' = refused,
  }

  action PrCreate = all {
    ghMerged == 0, baseMerged == 0,
    apprOf("pr") != 0,
    // auto-merge is on at another head: no push (it would change what was approved); no force
    prHead == 0 or prHead == ihead,
    gh == 0 or anc(gh, ihead),
    op("pr"),
    prEv' = ihead,
    gh' = ihead,
    prHead' = prHead, enAp' = enAp,
    badHead' = badHead, badInstall' = badInstall,
    keepAnswers, keepHeads, keepEnd, refused' = refused,
  }

  action LeadPush = all {
    pushes < PUSHES,
    gh != 0, ghMerged == 0, baseMerged == 0,
    // the pre-tool hook stops it while auto-merge is on
    prHead == 0 or LEAD_PUSH_OPEN,
    anc(gh, ihead),
    pushes' = pushes + 1,
    gh' = ihead,
    prEv' = prEv, prHead' = prHead, enAp' = enAp,
    ghMerged' = ghMerged, baseMerged' = baseMerged, rewinds' = rewinds,
    keepAnswers, keepHeads, keepBad, refused' = refused,
  }

  // bnt sync: the base is taken in (a new head with the same changed lines as the integration head), VERIFY passes, the
  // head is pushed. With auto-merge on, it is turned off and on again when the approval carries, else refused
  action Sync = {
    val h = nh + 1
    val ap = apprOf("merge")
    val b = bound.get(ap)
    val carries = ap != 0 and b != 0 and (b == h or lines.get(b) == lines.get(ihead) or NO_CARRY_CHECK)
    all {
      nh < HEADS,
      gh != 0, ghMerged == 0, baseMerged == 0,
      // the push of the merged head goes without force
      anc(gh, ihead),
      nh' = h,
      ihead' = h,
      lines' = lines.set(h, lines.get(ihead)),
      par' = par.set(h, ihead),
      verAt' = verAt.set(h, n),
      prEv' = h,
      gh' = h,
      if (prHead == 0) all {
        prHead' = 0, enAp' = enAp, refused' = refused, keepBad,
      } else if (carries) all {
        prHead' = h, enAp' = ap, refused' = refused, op("merge"),
        badHead' = badHead, badInstall' = badInstall,
      } else all {
        prHead' = 0, enAp' = enAp, refused' = if (ap != 0) refused.set(ap, true) else refused, keepBad,
      },
      keepAnswers, keepEnd,
    }
  }

  action AutomergeEnable = {
    val ap = apprOf("merge")
    val b = bound.get(ap)
    val carries = b != 0 and (b == gh or lines.get(b) == lines.get(gh) or NO_CARRY_CHECK)
    all {
      gh != 0, ghMerged == 0, baseMerged == 0,
      ap != 0,
      if (carries) all {
        prHead' = gh, enAp' = ap, refused' = refused, op("merge"),
        badHead' = badHead, badInstall' = badInstall,
      } else all {
        prHead' = 0, enAp' = enAp, refused' = refused.set(ap, true), keepBad,
      },
      prEv' = prEv, gh' = gh,
      keepAnswers, keepHeads, keepEnd,
    }
  }

  // GitHub merges the head the PR has now: an operation of kind merge (property 15)
  action GhMerge = all {
    prHead != 0, ghMerged == 0, baseMerged == 0,
    ghMerged' = gh,
    badHead' = (badHead or lines.get(gh) != boundLines(enAp)),
    badOp' = (badOp or not(liveAppr("merge"))), badInstall' = badInstall, used' = used,
    baseMerged' = baseMerged, pushes' = pushes, rewinds' = rewinds,
    keepAnswers, keepHeads, keepPr, refused' = refused,
  }

  action MergeToBase = {
    val ap = apprOf("merge")
    all {
      ghMerged == 0, baseMerged == 0,
      verAt.get(ihead) >= 0,
      ap != 0,
      // the approval passes only at the integration head it was given at (approval::given_at); before the fix, only
      // a delegated one was bound to its head (delegate::bound_head)
      if (TO_BASE_BY_TIME) (via.get(ap) != "delegated" or bound.get(ap) == ihead) else headAt.get(ap) == ihead,
      // the approval is newer than the verify of the current head
      ap > verAt.get(ihead),
      op("merge"),
      baseMerged' = ihead,
      badHead' = (badHead or ihead != headAt.get(ap)),
      badInstall' = badInstall,
      ghMerged' = ghMerged, pushes' = pushes, rewinds' = rewinds,
      keepAnswers, keepHeads, keepPr, refused' = refused,
    }
  }

  action Discard = all {
    apprOf("discard") != 0,
    op("discard"),
    badHead' = badHead, badInstall' = badInstall,
    keepAnswers, keepHeads, keepPr, keepEnd, refused' = refused,
  }

  action GuardedTool = all {
    apprOf("ask") != 0,
    op("ask"),
    badHead' = badHead, badInstall' = badInstall,
    keepAnswers, keepHeads, keepPr, keepEnd, refused' = refused,
  }

  action Install(a: int): bool = all {
    gatePasses(a),
    badOp' = (badOp or not(liveAppr("install"))),
    used' = if (USE_UP) used.set(a, true) else used,
    badInstall' = (badInstall or not(posted(a) and live.get(a) and kinds.get(a).contains("install")
      and not(ANS.exists(m => posted(m) and live.get(m) and kinds.get(m).contains("merge") and m > a)))),
    badHead' = badHead,
    keepAnswers, keepHeads, keepPr, keepEnd, refused' = refused,
  }

  action init = all {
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
    ghMerged' = 0,
    baseMerged' = 0,
    pushes' = 0,
    badOp' = false,
    badHead' = false,
    badInstall' = false,
  }

  action step = {
    nondet a = ANS.oneOf()
    any {
      Answer, UserSays, Close(a), Withdraw(a), Commit, Rewind, Verify, PrCreate, LeadPush, Sync, AutomergeEnable, GhMerge,
      MergeToBase, Discard, GuardedTool, Install(a),
    }
  }

  // ---- properties (stage 20a, 5.2: 15 to 18, and 15a and 17a) ----
  // 15. an operation outside bnt (pr, merge, discard, install, an always-ask category) happens only while an approval
  // of its kind is live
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

  val Safety = NoOutsideOpWithoutApproval and ApprovalPassesUntilWithdrawn and ApprovalCanBeWithdrawn and MergeBoundToHead
    and InstallAfterMerge and NextAgreesWithGate and UiCannotApprove

  // 16, checked in every reachable state (not inductive): the lines GitHub merged are the lines the user saw when it
  // approved (the PR head on GitHub then, or the integration head for a delegation)
  val MergeIsWhatWasSeen = ghMerged == 0 or lines.get(ghMerged) == sawLines(enAp)
  // the explicit search checks the safety properties again in every reachable state, with the form above
  val Bounded = Safety and MergeIsWhatWasSeen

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
    ghMerged.in(0.to(HEADS)),
    baseMerged.in(0.to(HEADS)),
    pushes.in(0.to(PUSHES)),
    badOp.in(Set(false, true)),
    badHead.in(Set(false, true)),
    badInstall.in(Set(false, true)),
  }

  val Lemmas = all {
    // an answer not posted yet has nothing
    ANS.forall(a => not(posted(a)) implies (kinds.get(a) == Set() and not(live.get(a)) and not(byUi.get(a))
      and via.get(a) == "none" and bound.get(a) == 0 and headAt.get(a) == 0 and not(used.get(a)) and not(refused.get(a))
      and not(closed.get(a)))),
    // only an answer with kinds has a route
    ANS.forall(a => (via.get(a) == "none") == (kinds.get(a) == Set())),
    // the heads: the integration head is the newest; only made heads have lines, at most their own number
    ihead <= nh,
    1.to(HEADS).forall(h => ((h == 1 or h > nh) == (par.get(h) == 0)) and par.get(h) < h),
    lines.get(1) == 1,
    1.to(HEADS).forall(h => ((h <= nh) == (lines.get(h) >= 1)) and lines.get(h) <= h),
    prEv <= nh, gh <= nh, prHead <= nh, ghMerged <= nh, baseMerged <= nh,
    ANS.forall(a => bound.get(a) <= nh and headAt.get(a) <= nh and (posted(a) implies headAt.get(a) >= 1)),
    gh == 0 implies (prEv == 0 and prHead == 0),
    // a verify at the current head: every answer posted after it was posted at this head
    1.to(HEADS).forall(h => verAt.get(h) <= n and (h > nh implies verAt.get(h) == -1)),
    // auto-merge is on at the PR head on GitHub, with the lines of the head its approval is bound to
    prHead != 0 implies (gh == prHead and enAp >= 1 and posted(enAp) and bound.get(enAp) != 0
      and lines.get(prHead) == boundLines(enAp)),
    // and the approval it was turned on with is live and approves merge
    prHead != 0 implies (live.get(enAp) and kinds.get(enAp).contains("merge")),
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
    DONE_NOT_WITHDRAWN = false).*

  // one merge approval lets the always-ask gate through twice; withdrawn, it lets nothing through
  run approvalPassesTwiceTest =
    init
      .then(UserSays)
      .then(AnswerWith(false, Set("ask"), "user"))
      .then(GuardedTool)
      .then(GuardedTool)
      .expect(apprOf("ask") == 1 and Safety)
      .then(Withdraw(1))
      .expect(apprOf("ask") == 0 and Safety)
      .then(GuardedTool)
      .fail()

  // a merge approval newer than the install approval stops the install; withdrawn, the install goes
  run installAfterWithdrawnMergeTest =
    init
      .then(UserSays)
      .then(AnswerWith(false, Set("install"), "user"))
      .then(AnswerWith(false, Set("merge"), "user"))
      .expect(not(gatePasses(1)) and not(nextSays(1)))
      .then(Withdraw(2))
      .expect(gatePasses(1) and nextSays(1))
      .then(Install(1))
      .expect(Safety)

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
// safety properties again and the merge against what the user saw
module ApprovalAll {
  import Approval(NANS = 2, HEADS = 3, PUSHES = 1, REWINDS = 1,
    GRANTS = Set(Set(), Set("pr"), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false).*
}

// broken variants: each must break its property
module ApprovalReadWithdrawn {
  import Approval(NANS = 2, HEADS = 2, PUSHES = 0, REWINDS = 1, GRANTS = Set(Set(), Set("pr"), Set("merge")),
    READ_WITHDRAWN = true, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false).*
}

module ApprovalUseUp {
  import Approval(NANS = 2, HEADS = 2, PUSHES = 0, REWINDS = 1, GRANTS = Set(Set(), Set("pr"), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = true, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false).*
}

module ApprovalNoCarryCheck {
  import Approval(NANS = 2, HEADS = 3, PUSHES = 0, REWINDS = 1, GRANTS = Set(Set(), Set("pr"), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = true, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false).*
}

module ApprovalToBaseByTime {
  import Approval(NANS = 2, HEADS = 2, PUSHES = 0, REWINDS = 1, GRANTS = Set(Set(), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = true, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false).*
}

module ApprovalLeadPushOpen {
  import Approval(NANS = 2, HEADS = 2, PUSHES = 1, REWINDS = 0, GRANTS = Set(Set(), Set("pr"), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = true,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false).*
}

module ApprovalInstallNoMergeCheck {
  import Approval(NANS = 2, HEADS = 1, PUSHES = 0, REWINDS = 1, GRANTS = Set(Set(), Set("merge"), Set("install")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = true, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false).*
}

module ApprovalInstallReadsWithdrawn {
  import Approval(NANS = 2, HEADS = 1, PUSHES = 0, REWINDS = 1, GRANTS = Set(Set(), Set("merge"), Set("install")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = true, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false).*
}

module ApprovalUiApproves {
  import Approval(NANS = 1, HEADS = 1, PUSHES = 0, REWINDS = 1, GRANTS = Set(Set(), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = true,
    DONE_NOT_WITHDRAWN = false).*
}

module ApprovalWithdrawKeepsAuto {
  import Approval(NANS = 2, HEADS = 1, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set(), Set("pr"), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = true, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false).*
}

module ApprovalDoneNotWithdrawn {
  import Approval(NANS = 1, HEADS = 1, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set(), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = true).*
}
