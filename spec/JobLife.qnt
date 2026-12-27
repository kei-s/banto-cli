// -*- mode: Bluespec; -*-
// JobLife: the state of a job, from bnt start to done.
//
// Every change of jobs.state is decided by the one pure function jobstate::next (src/jobstate.rs) and written by
// message::transition_note. The commands read the guards (the lead's unread messages, wait_ok, whether the lead's
// terminal is live) and ask next. This module writes next once (next below), and each command as one action that
// calls it. The table the property TransitionsAreTheTable checks is written apart from next, from the rules T1 to T14
// and T4' (T1 to T13 and T4' from the decision record of stage 20b2). This module is the code after stage 20b (fc6fe3d).
//
// Actions and the Rust functions they stand for (docs/decisions/20261126-quint-spec.md):
//
// | action | Rust (each asks jobstate::next with the event in brackets) |
// |---|---|
// | Start(j) | lifecycle::start (JobEvent::Start, T1); bnt start --wait-ok writes wait_ok with the row |
// | FirstCall(j) | lifecycle.rs, the bound lead's first call (FirstCall, T2) |
// | PostToLead(j) | message::post_to_lead and post_answer (require_open refuses a held or done job) |
// | PostFinal(j) | message::post_as_lead of a final (PostFinal, T3) |
// | WithdrawFinal(j) | message::withdraw of the lead's live final (bnt withdraw; WithdrawFinal, T14) |
// | LeadRead(j, k) | message::inbox_mark -> lead_read_effects (Read(Request / AnswerToFinal / Answer / Other); T4, T4', T6, T12), and wait_ok from --wait-ok |
// | FinishWait(j) | lifecycle::finish_wait (FinishWait, T5) |
// | Work(j) | the work of the job opens or ends (flow::unfinished: a task that is not merged, not discarded and not checked and cleaned up, or an integration branch whose commits are not in the base) |
// | FinishBegin(j) | lifecycle::finish_begin, step (1) of bnt finish (FinishBegin, T7); with done and success, flow::unfinished is read first, and unfinished work with no answered final refuses it (Refusal::Unfinished) |
// | FinishAgain(j) | the same step run again while closing (finish-again): the result may be another one, so the same check is made |
// | FinishStop(j) | step (2) of bnt finish: the workers stop (cli/finish.rs; no state change) |
// | FinishClose(j, e) | lifecycle::finish_close, step (3) (FinishClose with the unread counted again, T8) |
// | Reopen(j) | lifecycle::reopen (Reopen { live }, T9, T10, T11) |
// | Close(j) | lifecycle::close (Close, T13) |
// | TermDie(j) | the lead's terminal ends, or its agent quits and only the shell is left (hc::presence; reopen stops that terminal) |
//
// What the model assumes: the lead may take its steps in any order and read instead of finishing, but a lead with a
// live terminal keeps taking steps (the steps CanStep says are owed); ClosingLeaves rests on it.
module JobLife {
  const J: Set[int]
  // the most unread messages a lead may have at once, and how many posts to leads in one run
  const UNREAD_MAX: int
  const POSTS: int
  const DEATHS: int
  // the bound of ClosingLeaves (steps); -1 turns the clock off
  const K_CLOSE: int
  // the bound of AwaitingFinalLeaves (steps); -1 turns the clock off
  const K_FINAL: int

  // Broken variants
  // reopen also opens a done job again
  const REOPEN_DONE: bool
  // step (3) of finish uses the unread count of step (1) instead of counting again
  const CLOSE_NO_RECOUNT: bool
  // T5 does not use up wait_ok
  const KEEP_WAIT_OK: bool
  // step (3) of finish is refused once more before it closes
  const SLOW_CLOSE: bool

  // the lead withdraws its final and the job stays awaiting_final: no new final (Already) and no wait (NoRule) until a
  // request comes or the lead finishes (message.rs withdraw writes no jobstate event)
  const WITHDRAW_KEEPS_AWAITING: bool
  // finish done with success does not look at the work of the job (the code before a finished job could close without a
  // final: only the answer to the final kept unfinished work from closing as a success)
  const CLOSE_UNFINISHED: bool

  pure val States = Set("none", "starting", "active", "awaiting_final", "waiting", "closing", "held", "done")

  // jobs.state ("none" before bnt start)
  var job: int -> str
  var waitOk: int -> bool
  // the lead's unread messages, and whether one of them is an answer to the lead's open final
  var unread: int -> int
  var ansFinal: int -> bool
  // the lead's final that is not done or withdrawn
  var finalOpen: int -> bool
  // the lead's agent runs in its terminal (a terminal with only the shell left is not live)
  var live: int -> bool
  // the step of bnt finish while closing: 0 (none), 1 (closing written), 2 (workers stopped); the unread at step 1;
  // the refusals of SLOW_CLOSE
  var fin: int -> int
  var finUnread: int -> int
  var slow: int -> int
  var posts: int
  var deaths: int
  // history: the last transition (from, to, rule); a close with unread messages; a wait without permission
  var last: (str, str, str)
  var badClose: bool
  var badWait: bool
  // the job has work that is not finished; the banto answered a final of the job; the finish that runs closes with done
  // and success
  var open: int -> bool
  var answered: int -> bool
  var succ: int -> bool
  // history: a job closed with done and success while it had unfinished work and no final was answered
  var badSuccess: bool
  // steps a job has been closing with its lead alive
  var age: int -> int
  // steps a job has been awaiting_final with its final withdrawn and its lead alive
  var ageFinal: int -> int

  // ---- jobstate::next, transcribed: the state after, the rule, and the columns ("keep", "useUpWaitOk", "close",
  // "reopen"), or a refusal ("!NoRule", "!Already", "!Unread", "!NoWaitOk", "!Closed", "!Live", "!LiveUnknown",
  // "!NoJob", "!Unfinished"). ev: "Start", "FirstCall", "PostFinal", "ReadRequest", "ReadAnswerToFinal", "ReadAnswer", "ReadOther",
  // "FinishWait", "FinishBegin", "FinishBeginUnfinished" (done with success, unfinished work and no answered final; also a hold that flow::hold_left_on or flow::merge_unasked refuses, which this model does not tell apart), "FinishCloseDone", "FinishCloseHold", "ReopenDown", "ReopenLive", "ReopenUnknown",
  // "Close", "WithdrawFinal". The guards: unread (u), wait_ok (w)
  pure def nextOf(s: str, ev: str, u: bool, w: bool): (str, str, str) =
    if (s == "none") (if (ev == "Start") ("starting", "T1", "keep") else ("", "!NoJob", ""))
    else if (ev == "Start") ("", "!NoJob", "")
    else if (ev == "FirstCall") (if (s == "starting") ("active", "T2", "keep") else ("", "!NoRule", ""))
    else if (ev == "PostFinal") (
      if (s == "active" and u) ("", "!Unread", "")
      else if (s == "active") ("awaiting_final", "T3", "keep")
      else if (s == "awaiting_final") ("", "!Already", "")
      else ("", "!NoRule", ""))
    else if (ev == "WithdrawFinal") (if (s == "awaiting_final") ("active", "T14", "keep") else ("", "!NoRule", ""))
    else if (ev == "ReadAnswerToFinal" and s == "awaiting_final") ("active", "T4", "keep")
    else if (ev == "ReadRequest" and s == "awaiting_final") ("active", "T4'", "keep")
    else if (Set("ReadRequest", "ReadAnswerToFinal", "ReadAnswer").contains(ev) and s == "waiting") ("active", "T6", "keep")
    else if (ev == "ReadRequest" and s == "closing") ("active", "T12", "keep")
    else if (Set("ReadRequest", "ReadAnswerToFinal", "ReadAnswer", "ReadOther").contains(ev)) ("", "!NoRule", "")
    else if (ev == "FinishWait") (
      if (s == "active" and not(w)) ("", "!NoWaitOk", "")
      else if (s == "active" and u) ("", "!Unread", "")
      else if (s == "active") ("waiting", "T5", "useUpWaitOk")
      else if (s == "waiting") ("", "!Already", "")
      else ("", "!NoRule", ""))
    else if (ev == "FinishBegin" or ev == "FinishBeginUnfinished") (
      if (Set("active", "awaiting_final", "waiting").contains(s) and u) ("", "!Unread", "")
      else if (ev == "FinishBeginUnfinished" and Set("active", "awaiting_final", "waiting", "closing").contains(s)) ("", "!Unfinished", "")
      else if (Set("active", "awaiting_final", "waiting").contains(s)) ("closing", "T7", "keep")
      else if (Set("closing", "held", "done").contains(s)) ("", "!Already", "")
      else ("", "!NoRule", ""))
    else if (ev == "FinishCloseDone" or ev == "FinishCloseHold") (
      if (s == "closing" and u) ("", "!Unread", "")
      else if (s == "closing") (if (ev == "FinishCloseDone") "done" else "held", "T8", "close")
      else ("", "!NoRule", ""))
    else if (ev == "ReopenDown" or ev == "ReopenLive" or ev == "ReopenUnknown") (
      if (s == "done" and not(REOPEN_DONE)) ("", "!Closed", "")
      else if (ev == "ReopenLive") ("", "!Live", "")
      else if (ev == "ReopenUnknown") ("", "!LiveUnknown", "")
      else if (s == "held" or s == "done") ("active", "T9", "reopen")
      else if (s == "closing") ("closing", "T11", "keep")
      else ("active", "T10", "reopen"))
    else if (ev == "Close") (
      if (s == "held") ("done", "T13", "close")
      else if (s == "done") ("", "!Already", "")
      else ("", "!NoRule", ""))
    else ("", "!NoRule", "")

  // the table of the rules (the decision record of stage 20b2 and the doc of jobstate::Rule)
  pure val Table: Set[(str, str, str)] = Set(
    ("none", "starting", "T1"),
    ("starting", "active", "T2"),
    ("active", "awaiting_final", "T3"),
    ("awaiting_final", "active", "T4"),
    ("awaiting_final", "active", "T4'"),
    ("active", "waiting", "T5"),
    ("waiting", "active", "T6"),
    ("active", "closing", "T7"), ("awaiting_final", "closing", "T7"), ("waiting", "closing", "T7"),
    ("closing", "done", "T8"), ("closing", "held", "T8"),
    ("held", "active", "T9"),
    ("starting", "active", "T10"), ("active", "active", "T10"), ("awaiting_final", "active", "T10"), ("waiting", "active", "T10"),
    ("closing", "closing", "T11"),
    ("closing", "active", "T12"),
    ("held", "done", "T13"),
    // the lead withdraws its live final
    ("awaiting_final", "active", "T14"),
  )

  def isRefusal(t: (str, str, str)): bool = t._1 == ""

  action keepRest = all { posts' = posts, deaths' = deaths, keepWork }
  action keepMsgs = all { unread' = unread, ansFinal' = ansFinal, finalOpen' = finalOpen }
  action keepFin = all { fin' = fin, finUnread' = finUnread, slow' = slow, succ' = succ }
  action keepWork = all { open' = open, answered' = answered, badSuccess' = badSuccess }
  // the event of step (1) for a finish that closes with success (ok) or not
  def beginEv(j: int, ok: bool): str =
    if (ok and open.get(j) and not(answered.get(j)) and not(CLOSE_UNFINISHED)) "FinishBeginUnfinished" else "FinishBegin"

  // write one transition (message::transition_note) with its columns
  action write(j: int, t: (str, str, str), w2: bool): bool = {
    val wAfter = if (t._3 == "useUpWaitOk" and not(KEEP_WAIT_OK)) false else w2
    all {
      not(isRefusal(t)),
      job' = job.set(j, t._1),
      waitOk' = waitOk.set(j, wAfter),
      last' = (job.get(j), t._1, t._2),
      badClose' = (badClose or (Set("done", "held", "waiting").contains(t._1) and unread.get(j) > 0)),
      badWait' = (badWait or (t._1 == "waiting" and (not(waitOk.get(j)) or wAfter))),
    }
  }

  action Start(j: int): bool = {
    nondet w = Set(false, true).oneOf()
    all {
      write(j, nextOf(job.get(j), "Start", false, false), w),
      live' = live.set(j, true),
      keepMsgs, keepFin, keepRest,
    }
  }

  action FirstCall(j: int): bool = all {
    live.get(j),
    write(j, nextOf(job.get(j), "FirstCall", false, false), waitOk.get(j)),
    live' = live, keepMsgs, keepFin, keepRest,
  }

  // a message to the lead (posts to a held or done job are refused); an answer to the open final is one kind
  action PostToLead(j: int): bool = {
    nondet toFinal = Set(false, true).oneOf()
    all {
    Set("starting", "active", "awaiting_final", "waiting", "closing").contains(job.get(j)),
    unread.get(j) < UNREAD_MAX,
    posts < POSTS,
    posts' = posts + 1,
    unread' = unread.set(j, unread.get(j) + 1),
    ansFinal' = if (toFinal and finalOpen.get(j)) ansFinal.set(j, true) else ansFinal,
    finalOpen' = finalOpen, deaths' = deaths,
    open' = open, badSuccess' = badSuccess,
    answered' = if (toFinal and finalOpen.get(j)) answered.set(j, true) else answered,
    job' = job, waitOk' = waitOk, live' = live, keepFin,
    last' = last, badClose' = badClose, badWait' = badWait,
    }
  }

  action PostFinal(j: int): bool = all {
    live.get(j),
    write(j, nextOf(job.get(j), "PostFinal", unread.get(j) > 0, false), waitOk.get(j)),
    finalOpen' = finalOpen.set(j, true),
    unread' = unread, ansFinal' = ansFinal,
    live' = live, keepFin, keepRest,
  }

  // the lead withdraws its live final (bnt withdraw) while the job awaits it: the job goes back to active (T14). (A
  // withdrawal in another state, or of another message, changes no state and is left out.)
  action WithdrawFinal(j: int): bool = {
    val t = nextOf(job.get(j), "WithdrawFinal", false, false)
    all {
      live.get(j),
      job.get(j) == "awaiting_final",
      finalOpen.get(j),
      finalOpen' = finalOpen.set(j, false),
      if (WITHDRAW_KEEPS_AWAITING) all {
        job' = job, waitOk' = waitOk, last' = last, badClose' = badClose, badWait' = badWait,
      } else write(j, t, waitOk.get(j)),
      unread' = unread, ansFinal' = ansFinal,
      live' = live, keepFin, keepRest,
    }
  }

  // the lead reads one message. A read that moves nothing (NoRule) still marks it read; --wait-ok of a request or an
  // answer sets wait_ok in any state
  action LeadRead(j: int): bool = all {
    live.get(j),
    unread.get(j) > 0,
    nondet k = Set("ReadRequest", "ReadAnswerToFinal", "ReadAnswer", "ReadOther")
      .filter(k => (k != "ReadAnswerToFinal" or ansFinal.get(j))
        and (k == "ReadAnswerToFinal" or not(ansFinal.get(j)) or unread.get(j) > 1)).oneOf()
    nondet ok = Set(false, true).oneOf()
    val t = nextOf(job.get(j), k, false, false)
    val w2 = waitOk.get(j) or (ok and (k != "ReadOther"))
    all {
      k != "ReadAnswerToFinal" or ansFinal.get(j),
      if (isRefusal(t)) all {
        job' = job, waitOk' = waitOk.set(j, w2), last' = last, badClose' = badClose, badWait' = badWait,
      } else write(j, t, w2),
      unread' = unread.set(j, unread.get(j) - 1),
      ansFinal' = if (k == "ReadAnswerToFinal") ansFinal.set(j, false) else ansFinal,
      // T4 and T4' leave the final done or withdrawn
      finalOpen' = if (t._2 == "T4" or t._2 == "T4'") finalOpen.set(j, false) else finalOpen,
      fin' = if (t._2 == "T12") fin.set(j, 0) else fin,
      finUnread' = finUnread, slow' = slow, succ' = succ,
    },
    live' = live, keepRest,
  }

  action FinishWait(j: int): bool = all {
    live.get(j),
    write(j, nextOf(job.get(j), "FinishWait", unread.get(j) > 0, waitOk.get(j)), waitOk.get(j)),
    live' = live, keepMsgs, keepFin, keepRest,
  }

  // the work of the job opens (a task starts, a merge waits for the base) or ends, while its lead runs it
  action Work(j: int): bool = all {
    live.get(j),
    job.get(j) == "active",
    open' = open.set(j, not(open.get(j))),
    answered' = answered, badSuccess' = badSuccess,
    job' = job, waitOk' = waitOk, last' = last, badClose' = badClose, badWait' = badWait,
    posts' = posts, deaths' = deaths,
    live' = live, keepMsgs, keepFin,
  }

  // ok: the finish is done with success (else hold, or done with failure or abort)
  action FinishBegin(j: int): bool = {
    nondet ok = Set(false, true).oneOf()
    FinishBeginWith(j, ok)
  }
  action FinishBeginWith(j: int, ok: bool): bool = all {
    live.get(j),
    write(j, nextOf(job.get(j), beginEv(j, ok), unread.get(j) > 0, false), waitOk.get(j)),
    fin' = fin.set(j, 1),
    finUnread' = finUnread.set(j, unread.get(j)),
    slow' = slow,
    succ' = succ.set(j, ok),
    live' = live, keepMsgs, keepRest,
  }

  // finish run again after it stopped before step (2), now with success: step (1) refuses it as the first time, else
  // (Already) it goes on through step (2)
  action FinishAgain(j: int): bool = all {
    live.get(j),
    job.get(j) == "closing",
    fin.get(j) == 1,
    not(succ.get(j)),
    nextOf(job.get(j), beginEv(j, true), unread.get(j) > 0, false)._2 == "!Already",
    fin' = fin.set(j, 2),
    succ' = succ.set(j, true),
    finUnread' = finUnread, slow' = slow,
    job' = job, waitOk' = waitOk, last' = last, badClose' = badClose, badWait' = badWait,
    live' = live, keepMsgs, keepRest,
  }

  action FinishStop(j: int): bool = all {
    live.get(j),
    job.get(j) == "closing",
    fin.get(j) == 1,
    fin' = fin.set(j, 2),
    finUnread' = finUnread, slow' = slow, succ' = succ,
    job' = job, waitOk' = waitOk, last' = last, badClose' = badClose, badWait' = badWait,
    live' = live, keepMsgs, keepRest,
  }

  action FinishClose(j: int): bool = all {
    live.get(j),
    job.get(j) == "closing",
    fin.get(j) == 2,
    if (SLOW_CLOSE and slow.get(j) < 1) all {
      slow' = slow.set(j, slow.get(j) + 1),
      job' = job, waitOk' = waitOk, last' = last, badClose' = badClose, badWait' = badWait, fin' = fin,
      badSuccess' = badSuccess,
    } else all {
      // a finish with success is done here (hold with success closes nothing); any other is done or hold
      nondet ev = (if (succ.get(j)) Set("FinishCloseDone") else Set("FinishCloseDone", "FinishCloseHold")).oneOf()
      val u = if (CLOSE_NO_RECOUNT) finUnread.get(j) > 0 else unread.get(j) > 0
      write(j, nextOf(job.get(j), ev, u, false), waitOk.get(j)),
      fin' = fin.set(j, 0),
      slow' = slow,
      badSuccess' = (badSuccess or (succ.get(j) and open.get(j) and not(answered.get(j)))),
    },
    finUnread' = finUnread, succ' = succ,
    open' = open, answered' = answered, posts' = posts, deaths' = deaths,
    live' = live, keepMsgs,
  }

  // reopen of a lead whose terminal is down: a new lead (live again). With the terminal live (or hc silent) it is
  // refused and nothing changes, so the model takes only the down case
  action Reopen(j: int): bool = all {
    not(live.get(j)),
    write(j, nextOf(job.get(j), "ReopenDown", false, false), waitOk.get(j)),
    live' = live.set(j, true),
    keepMsgs, keepFin, keepRest,
  }

  action Close(j: int): bool = all {
    write(j, nextOf(job.get(j), "Close", false, false), waitOk.get(j)),
    live' = live, keepMsgs, keepFin, keepRest,
  }

  action TermDie(j: int): bool = all {
    live.get(j),
    job.get(j) != "none",
    deaths < DEATHS,
    deaths' = deaths + 1, keepWork,
    live' = live.set(j, false),
    posts' = posts,
    job' = job, waitOk' = waitOk, last' = last, badClose' = badClose, badWait' = badWait,
    keepMsgs, keepFin,
  }

  // every job ended (done or held with no lead left to act) or its lead's terminal is down
  val Finished = J.forall(j => job.get(j) == "done" or not(live.get(j)))
  action Quiet: bool = all {
    Finished,
    job' = job, waitOk' = waitOk, last' = last, badClose' = badClose, badWait' = badWait,
    live' = live, keepMsgs, keepFin, keepRest,
  }

  // The steps the system owes a job, in one predicate: the lead's (its first call, its reads, the steps of finish) and
  // the banto's close of a held job (the steps of the environment, such as bnt start, a post to the lead, a terminal
  // that ends or a reopen, may happen but are not owed). Stuck: none of them can happen, and the run is not finished
  // (the explicit search runs with deadlock checking off, so the bounded property names it)
  val CanStep = Finished or J.exists(j => {
    val s = job.get(j)
    val l = live.get(j)
    val u = unread.get(j)
    (l and s == "starting")
    or (l and u > 0)
    or (l and Set("active", "awaiting_final", "waiting").contains(s) and u == 0)
    or (l and s == "closing" and fin.get(j) == 1)
    or (l and s == "closing" and fin.get(j) == 2 and ((SLOW_CLOSE and slow.get(j) < 1)
      or (if (CLOSE_NO_RECOUNT) finUnread.get(j) == 0 else u == 0)))
    or s == "held"
  })
  val Stuck = not(CanStep)

  action init = all {
    job' = J.mapBy(j => "none"),
    waitOk' = J.mapBy(j => false),
    unread' = J.mapBy(j => 0),
    ansFinal' = J.mapBy(j => false),
    finalOpen' = J.mapBy(j => false),
    live' = J.mapBy(j => false),
    fin' = J.mapBy(j => 0),
    finUnread' = J.mapBy(j => 0),
    slow' = J.mapBy(j => 0),
    posts' = 0,
    deaths' = 0,
    open' = J.mapBy(j => false),
    answered' = J.mapBy(j => false),
    succ' = J.mapBy(j => false),
    badSuccess' = false,
    last' = ("none", "none", ""),
    badClose' = false,
    badWait' = false,
    age' = J.mapBy(j => 0),
    ageFinal' = J.mapBy(j => 0),
  }

  pure def min(a: int, b: int): int = if (a < b) a else b

  // the clock of job j, counted in the steps of that job (another job's steps run beside them and add no wait): it
  // ages while the job is closing with its lead alive, and starts again from 0 when the job is not closing
  def withdrawnWait(j: int): bool = job.get(j) == "awaiting_final" and not(finalOpen.get(j))
  action tick(j: int): bool = all {
    age' = J.mapBy(i =>
      if (i != j) age.get(i)
      else if (K_CLOSE >= 0 and job.get(i) == "closing" and live.get(i)) min(age.get(i) + 1, K_CLOSE + 1)
      else if (job.get(i) == "closing") age.get(i)
      else 0),
    ageFinal' = J.mapBy(i =>
      if (i != j) ageFinal.get(i)
      else if (not(withdrawnWait(i))) 0
      else if (K_FINAL >= 0 and live.get(i)) min(ageFinal.get(i) + 1, K_FINAL + 1)
      else ageFinal.get(i)),
  }

  action system(j: int): bool = {
    any {
      Start(j), FirstCall(j), PostToLead(j), PostFinal(j), WithdrawFinal(j), LeadRead(j),
      Work(j), FinishWait(j), FinishBegin(j), FinishAgain(j), FinishStop(j), FinishClose(j),
      Reopen(j), Close(j), TermDie(j),
      Quiet,
    }
  }

  // one step of job j that takes action a (the tests use it to pick the action)
  action by(j: int, a: bool): bool = all { a, tick(j) }

  action step = {
    nondet j = J.oneOf()
    all { system(j), tick(j) }
  }

  // ---- properties (stage 20a, 5.2: 11 to 14) ----
  // 11. every change of state is a row of the table
  val TransitionsAreTheTable = last == ("none", "none", "") or Table.contains(last)
  // 12. a job enters done, held or waiting only with no unread message to its lead
  val NoCloseWithUnread = not(badClose)
  // 13. a job enters waiting only with wait_ok, and wait_ok is used up by it
  val WaitNeedsPermission = not(badWait)
  // 13a. a job with unfinished work closes with success only when a final was answered: the finish of the lead alone does
  // not call unfinished work done
  val NoSuccessWithOpenWork = not(badSuccess)
  // 14. a closing job with a live lead leaves closing within K_CLOSE steps (and the run does not stop before)
  val ClosingLeaves = K_CLOSE < 0 or J.forall(j => age.get(j) <= K_CLOSE and not(job.get(j) == "closing" and live.get(j) and Stuck))

  val Safety = TransitionsAreTheTable and NoCloseWithUnread and WaitNeedsPermission and NoSuccessWithOpenWork
  // a job awaiting_final whose final the lead withdrew leaves awaiting_final within K_FINAL steps (and the run
  // does not stop before): the lead can go on without the answer
  val AwaitingFinalLeaves = K_FINAL < 0 or J.forall(j => ageFinal.get(j) <= K_FINAL
    and not(withdrawnWait(j) and live.get(j) and Stuck))

  val Bounded = ClosingLeaves and AwaitingFinalLeaves

  val TypeOK = all {
    job.in(setOfMaps(J, States)),
    waitOk.in(setOfMaps(J, Set(false, true))),
    unread.in(setOfMaps(J, 0.to(UNREAD_MAX))),
    ansFinal.in(setOfMaps(J, Set(false, true))),
    finalOpen.in(setOfMaps(J, Set(false, true))),
    live.in(setOfMaps(J, Set(false, true))),
    fin.in(setOfMaps(J, 0.to(2))),
    finUnread.in(setOfMaps(J, 0.to(UNREAD_MAX))),
    slow.in(setOfMaps(J, 0.to(1))),
    posts.in(0.to(POSTS)),
    deaths.in(0.to(DEATHS)),
    last.in(tuples(States, States, Set("", "T1", "T2", "T3", "T4", "T4'", "T5", "T6", "T7", "T8", "T9", "T10", "T11", "T12", "T13", "T14"))),
    badClose.in(Set(false, true)),
    badWait.in(Set(false, true)),
    open.in(setOfMaps(J, Set(false, true))),
    answered.in(setOfMaps(J, Set(false, true))),
    succ.in(setOfMaps(J, Set(false, true))),
    badSuccess.in(Set(false, true)),
    age.in(setOfMaps(J, 0.to(if (K_CLOSE < 0) 0 else K_CLOSE + 1))),
    ageFinal.in(setOfMaps(J, 0.to(if (K_FINAL < 0) 0 else K_FINAL + 1))),
  }

  val Lemmas = all {
    // posts are refused to a held or done job, which was entered with nothing unread
    J.forall(j => Set("held", "done", "none").contains(job.get(j)) implies unread.get(j) == 0),
    // an answer to the final is among the unread
    J.forall(j => ansFinal.get(j) implies unread.get(j) > 0),
    // the step of finish is set only while closing
    J.forall(j => job.get(j) != "closing" implies fin.get(j) == 0),
    // a finish with success that runs passed the check of step (1), and no work opens while closing
    J.forall(j => (fin.get(j) != 0 and succ.get(j) and open.get(j)) implies answered.get(j)),
  }

  val Ind = TypeOK and Lemmas and Safety
}

// ---- the instances (spec/expect.txt lists what each gives) ----
// Two jobs, two unread messages at most, three posts to leads, one terminal that ends. The clock counts the steps of
// one job, so the bounded property is checked with one job (JobLifeOne); with K = -1 the clock is off

// the safety properties with two jobs (the inductive invariant Ind)
module JobLifeBase {
  import JobLife(J = 1.to(2), UNREAD_MAX = 2, POSTS = 3, DEATHS = 1, K_CLOSE = -1, K_FINAL = -1,
    REOPEN_DONE = false, CLOSE_NO_RECOUNT = false, KEEP_WAIT_OK = false, SLOW_CLOSE = false, WITHDRAW_KEEPS_AWAITING = false,
    CLOSE_UNFINISHED = false).*

  // bnt finish counts the unread messages again at step (3): one that came after step (1) keeps the job closing
  run closeCountsAgainTest =
    init
      .then(by(1, Start(1)))
      .then(by(1, FirstCall(1)))
      .then(by(1, FinishBegin(1)))
      .then(by(1, FinishStop(1)))
      .then(by(1, PostToLead(1)))
      .then(by(1, FinishClose(1)))
      .fail()

  // a job whose work is finished closes with success without a final; with unfinished work it does not
  run closeWithoutFinalTest =
    init
      .then(by(1, Start(1)))
      .then(by(1, FirstCall(1)))
      .then(by(1, Work(1)))
      .then(by(1, Work(1)))
      .then(by(1, FinishBeginWith(1, true)))
      .then(by(1, FinishStop(1)))
      .then(by(1, FinishClose(1)))
      .expect(job.get(1) == "done" and Safety)
  run unfinishedWorkHoldsSuccessTest =
    init
      .then(by(1, Start(1)))
      .then(by(1, FirstCall(1)))
      .then(by(1, Work(1)))
      .then(by(1, FinishBeginWith(1, true)))
      .fail()

  // a request read while closing opens the job again (T12)
  run requestWhileClosingTest =
    init
      .then(by(1, Start(1)))
      .then(by(1, FirstCall(1)))
      .then(by(1, FinishBegin(1)))
      .then(by(1, PostToLead(1)))
      .then(by(1, LeadRead(1)))
      .expect(Safety and (job.get(1) == "active" implies last == ("closing", "active", "T12")))
}

// every state with one job, the bounded property included
module JobLifeOne {
  import JobLife(J = Set(1), UNREAD_MAX = 2, POSTS = 3, DEATHS = 1, K_CLOSE = 9, K_FINAL = 1,
    REOPEN_DONE = false, CLOSE_NO_RECOUNT = false, KEEP_WAIT_OK = false, SLOW_CLOSE = false, WITHDRAW_KEEPS_AWAITING = false,
    CLOSE_UNFINISHED = false).*
}

// broken variants: each must break its property
module JobLifeReopenDone {
  import JobLife(J = 1.to(2), UNREAD_MAX = 2, POSTS = 3, DEATHS = 1, K_CLOSE = -1, K_FINAL = -1,
    REOPEN_DONE = true, CLOSE_NO_RECOUNT = false, KEEP_WAIT_OK = false, SLOW_CLOSE = false, WITHDRAW_KEEPS_AWAITING = false,
    CLOSE_UNFINISHED = false).*
}

module JobLifeCloseNoRecount {
  import JobLife(J = 1.to(2), UNREAD_MAX = 2, POSTS = 3, DEATHS = 1, K_CLOSE = -1, K_FINAL = -1,
    REOPEN_DONE = false, CLOSE_NO_RECOUNT = true, KEEP_WAIT_OK = false, SLOW_CLOSE = false, WITHDRAW_KEEPS_AWAITING = false,
    CLOSE_UNFINISHED = false).*
}

module JobLifeKeepWaitOk {
  import JobLife(J = 1.to(2), UNREAD_MAX = 2, POSTS = 3, DEATHS = 1, K_CLOSE = -1, K_FINAL = -1,
    REOPEN_DONE = false, CLOSE_NO_RECOUNT = false, KEEP_WAIT_OK = true, SLOW_CLOSE = false, WITHDRAW_KEEPS_AWAITING = false,
    CLOSE_UNFINISHED = false).*
}

module JobLifeSlowClose {
  import JobLife(J = Set(1), UNREAD_MAX = 2, POSTS = 3, DEATHS = 1, K_CLOSE = 9, K_FINAL = 1,
    REOPEN_DONE = false, CLOSE_NO_RECOUNT = false, KEEP_WAIT_OK = false, SLOW_CLOSE = true, WITHDRAW_KEEPS_AWAITING = false,
    CLOSE_UNFINISHED = false).*
}

// the withdrawal of the final keeps the job awaiting it
module JobLifeWithdrawKeepsAwaiting {
  import JobLife(J = Set(1), UNREAD_MAX = 2, POSTS = 3, DEATHS = 1, K_CLOSE = -1, K_FINAL = 1,
    REOPEN_DONE = false, CLOSE_NO_RECOUNT = false, KEEP_WAIT_OK = false, SLOW_CLOSE = false, WITHDRAW_KEEPS_AWAITING = true,
    CLOSE_UNFINISHED = false).*
}

// finish done with success does not look at the work of the job
module JobLifeCloseUnfinished {
  import JobLife(J = Set(1), UNREAD_MAX = 1, POSTS = 1, DEATHS = 0, K_CLOSE = -1, K_FINAL = -1,
    REOPEN_DONE = false, CLOSE_NO_RECOUNT = false, KEEP_WAIT_OK = false, SLOW_CLOSE = false, WITHDRAW_KEEPS_AWAITING = false,
    CLOSE_UNFINISHED = true).*
}

// the table of nextOf over every input, for the differential test tests/spec_joblife.rs: one run of one step writes
// it to spec/joblife-table.itf.json (scripts/joblife-table). REOPEN_DONE = false, as jobstate::next does today
module JobLifeTable {
  import JobLife(J = Set(1), UNREAD_MAX = 2, POSTS = 3, DEATHS = 1, K_CLOSE = -1, K_FINAL = -1,
    REOPEN_DONE = false, CLOSE_NO_RECOUNT = false, KEEP_WAIT_OK = false, SLOW_CLOSE = false, WITHDRAW_KEEPS_AWAITING = false,
    CLOSE_UNFINISHED = false) as L

  pure val States = Set("none", "starting", "active", "awaiting_final", "waiting", "closing", "held", "done")
  pure val Events = Set("Start", "FirstCall", "PostFinal", "ReadRequest", "ReadAnswerToFinal", "ReadAnswer", "ReadOther",
    "FinishWait", "FinishBegin", "FinishBeginUnfinished", "FinishCloseDone", "FinishCloseHold", "ReopenDown", "ReopenLive", "ReopenUnknown",
    "Close", "WithdrawFinal")
  pure val Inputs = tuples(States, Events, Set(false, true), Set(false, true))

  var table: (str, str, bool, bool) -> (str, str, str)

  action init = table' = Inputs.mapBy(i => L::nextOf(i._1, i._2, i._3, i._4))
  action step = table' = table
}
